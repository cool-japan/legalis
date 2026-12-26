//! Carrying out the actions of a [`CiCdTrigger`].

use super::{
    CiCdTrigger, HostedItem, HostingClient, TriggerAction, WebhookClient, WebhookPayload, command,
};
use crate::StatuteDiff;
use crate::endpoint::excerpt;
use crate::runtime::{NetClock, block_on_scoped};
use crate::service_error::{ServiceError, ServiceResult};
use crate::vcs_integration::StatuteGitRepository;
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use legalis_net::http::Request;
use legalis_net::smtp::{Mailbox, Message, SmtpClient};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Time that a command may take unless another one is set.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(600);

/// The change that a trigger is run for.
#[derive(Debug, Clone, Copy)]
pub struct TriggerInput<'a> {
    diff: &'a StatuteDiff,
    statute: Option<&'a Statute>,
}

impl<'a> TriggerInput<'a> {
    /// The change as a diff.
    #[must_use]
    pub fn new(diff: &'a StatuteDiff) -> Self {
        Self {
            diff,
            statute: None,
        }
    }

    /// Adds the new version of the statute, which
    /// [`TriggerAction::CreateCommit`] needs: a diff alone does not contain
    /// it.
    #[must_use]
    pub fn with_statute(mut self, statute: &'a Statute) -> Self {
        self.statute = Some(statute);
        self
    }
}

/// What an action has done.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActionOutcome {
    /// The command ended with success.
    CommandSucceeded {
        /// The beginning of its standard output, at most 64 KiB.
        output: String,
        /// Whether there was more.
        truncated: bool,
    },
    /// The receiver has accepted the notification.
    WebhookDelivered {
        /// The id by which the receiver recognises a repeated delivery.
        event_id: String,
    },
    /// The statute was committed.
    Committed {
        /// The id of the commit.
        id: String,
    },
    /// The pull request was opened.
    PullRequestOpened(HostedItem),
    /// The mail server has accepted the message for every recipient. That is
    /// not yet its arrival.
    MailAccepted {
        /// The `Message-ID`.
        message_id: String,
    },
    /// The action was to fail the build.
    BuildFailed {
        /// Why.
        reason: String,
    },
}

/// How an action ended.
#[derive(Debug)]
#[non_exhaustive]
pub enum ActionResult {
    /// It was carried out.
    Done(ActionOutcome),
    /// It did not succeed. That does not mean that nothing happened: a
    /// command that ended with an error has run, a mail may have been accepted
    /// for some of its recipients (the error names the others), and with
    /// [`ServiceError::is_outcome_unknown`] the action may even have been
    /// carried out.
    Failed(ServiceError),
    /// It was not tried, because an action before it failed.
    Skipped,
}

/// An action and how it ended.
#[derive(Debug)]
#[non_exhaustive]
pub struct ActionReport {
    /// The action.
    pub action: TriggerAction,
    /// How it ended.
    pub result: ActionResult,
}

/// What [`TriggerExecutor::run`] did. [`Self::check`] is the verdict for the
/// build.
#[derive(Debug)]
#[non_exhaustive]
#[must_use = "a failed action is only in the report"]
pub struct TriggerReport {
    /// The name of the trigger.
    pub trigger: String,
    /// Whether the trigger is enabled and its condition holds. If not, no
    /// action was tried and `actions` is empty.
    pub fired: bool,
    /// Every action of the trigger, in its order.
    pub actions: Vec<ActionReport>,
}

/// The build has to fail: a trigger demands it, or an action could not be
/// carried out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("trigger {trigger:?}: {}", reasons.join("; "))]
#[non_exhaustive]
pub struct BuildFailure {
    /// The name of the trigger.
    pub trigger: String,
    /// The reasons, in the order of the actions.
    pub reasons: Vec<String>,
}

impl TriggerReport {
    /// Whether the build may go on.
    ///
    /// # Errors
    ///
    /// [`BuildFailure`] with the reason of every [`TriggerAction::FailBuild`]
    /// and every action that failed.
    pub fn check(&self) -> Result<(), BuildFailure> {
        let reasons: Vec<String> = self
            .actions
            .iter()
            .filter_map(|report| match &report.result {
                ActionResult::Done(ActionOutcome::BuildFailed { reason }) => Some(reason.clone()),
                ActionResult::Failed(err) => Some(err.to_string()),
                _ => None,
            })
            .collect();
        if reasons.is_empty() {
            return Ok(());
        }
        Err(BuildFailure {
            trigger: self.trigger.clone(),
            reasons,
        })
    }
}

struct Hosting {
    client: HostingClient,
    repository: String,
    head: String,
}

struct Mail {
    client: SmtpClient,
    from: Mailbox,
}

/// Carries out the actions of [`CiCdTrigger`]s.
///
/// A trigger is data and may come from a file that others can change. What it
/// can reach is therefore configured here, by the operator, and nothing is by
/// default. An action whose counterpart is missing fails with
/// [`ServiceError::NotConfigured`]:
///
/// | action | needs |
/// |---|---|
/// | [`RunCommand`](TriggerAction::RunCommand) | the same line in [`Self::allow_command`] |
/// | [`SendWebhook`](TriggerAction::SendWebhook) | the receiver in [`Self::with_webhook`] |
/// | [`CreateCommit`](TriggerAction::CreateCommit) | [`Self::with_repository`] and [`TriggerInput::with_statute`] |
/// | [`CreatePullRequest`](TriggerAction::CreatePullRequest) | [`Self::with_hosting`] |
/// | [`SendEmail`](TriggerAction::SendEmail) | [`Self::with_mail`] |
/// | [`FailBuild`](TriggerAction::FailBuild) | nothing |
///
/// Actions run one after another. When one fails, the rest is skipped, except
/// that a `FailBuild` always counts.
///
/// # Examples
///
/// ```
/// use legalis_core::{Effect, EffectType, Statute};
/// use legalis_diff::diff;
/// use legalis_diff::integration::{
///     CiCdTrigger, TriggerAction, TriggerCondition, TriggerExecutor, TriggerInput,
/// };
///
/// let old = Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.effect = Effect::new(EffectType::Revoke, "Benefit ends");
/// let change = diff(&old, &new)?;
///
/// let gate = CiCdTrigger::new("review", TriggerCondition::Custom("diff.impact.affects_outcome".into()))
///     .add_action(TriggerAction::FailBuild { reason: "the outcome changes".into() });
/// let report = TriggerExecutor::new().run(&gate, TriggerInput::new(&change))?;
/// assert!(report.check().is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct TriggerExecutor {
    commands: Vec<(String, Vec<String>)>,
    directory: Option<PathBuf>,
    timeout: Duration,
    webhooks: Vec<WebhookClient>,
    repository: Option<(StatuteGitRepository, String)>,
    hosting: Option<Hosting>,
    mail: Option<Mail>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for TriggerExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TriggerExecutor")
            .field("commands", &self.commands.len())
            .field("webhooks", &self.webhooks)
            .field("repository", &self.repository.is_some())
            .field("hosting", &self.hosting.as_ref().map(|h| &h.client))
            .field("mail", &self.mail.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for TriggerExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl TriggerExecutor {
    /// An executor that can only fail the build.
    #[must_use]
    pub fn new() -> Self {
        Self {
            commands: Vec::new(),
            directory: None,
            timeout: COMMAND_TIMEOUT,
            webhooks: Vec::new(),
            repository: None,
            hosting: None,
            mail: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// Allows one command line, exactly as it is written here.
    ///
    /// It is no shell command: the first word is the program, the others are
    /// its arguments, and quotes keep blanks together. The program gets the
    /// diff as JSON on its standard input and the environment of this
    /// process, secrets in it included.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a line without a program, with an
    /// open quote, or with something that only a shell understands.
    pub fn allow_command(mut self, line: &str) -> ServiceResult<Self> {
        self.commands
            .push((line.to_string(), command::split(line)?));
        Ok(self)
    }

    /// The directory in which commands run; that of this process by default.
    #[must_use]
    pub fn with_command_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.directory = Some(directory.into());
        self
    }

    /// The time a command may take, 10 minutes by default. After it the
    /// command is stopped, on Unix together with everything it started.
    #[must_use]
    pub fn with_command_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Adds a receiver of webhooks. A trigger names it by its address.
    #[must_use]
    pub fn with_webhook(mut self, client: WebhookClient) -> Self {
        self.webhooks.push(client);
        self
    }

    /// The repository that commits go to, on its current branch, and their
    /// author (`Name` or `Name <address>`).
    #[must_use]
    pub fn with_repository(
        mut self,
        repository: StatuteGitRepository,
        author: impl Into<String>,
    ) -> Self {
        self.repository = Some((repository, author.into()));
        self
    }

    /// Where pull requests are opened: the repository and the branch with the
    /// change. The branch has to be there already, because nothing is pushed.
    #[must_use]
    pub fn with_hosting(
        mut self,
        client: HostingClient,
        repository: impl Into<String>,
        head_branch: impl Into<String>,
    ) -> Self {
        self.hosting = Some(Hosting {
            client,
            repository: repository.into(),
            head: head_branch.into(),
        });
        self
    }

    /// The mail server and the sender of messages. Their text is
    /// [`crate::summarize`].
    #[must_use]
    pub fn with_mail(mut self, client: SmtpClient, from: Mailbox) -> Self {
        self.mail = Some(Mail { client, from });
        self
    }

    /// The clock for the time in notifications, commits and messages.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The repository given to [`Self::with_repository`].
    #[must_use]
    pub fn repository(&self) -> Option<&StatuteGitRepository> {
        self.repository.as_ref().map(|(repository, _)| repository)
    }

    /// Runs the actions of a trigger if its condition holds.
    ///
    /// # Errors
    ///
    /// The errors of [`CiCdTrigger::try_should_trigger`]: nothing was done
    /// then. The failure of an action is in the report instead, because
    /// actions before it have taken effect.
    pub fn run(
        &mut self,
        trigger: &CiCdTrigger,
        input: TriggerInput<'_>,
    ) -> ServiceResult<TriggerReport> {
        block_on_scoped(self.run_async(trigger, input))?
    }

    /// [`Self::run`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::run`].
    pub async fn run_async(
        &mut self,
        trigger: &CiCdTrigger,
        input: TriggerInput<'_>,
    ) -> ServiceResult<TriggerReport> {
        let mut report = TriggerReport {
            trigger: trigger.name.clone(),
            fired: trigger.try_should_trigger(input.diff)?,
            actions: Vec::new(),
        };
        if !report.fired {
            return Ok(report);
        }
        let mut stopped = false;
        for action in &trigger.actions {
            let result = if stopped && !matches!(action, TriggerAction::FailBuild { .. }) {
                ActionResult::Skipped
            } else {
                match self.carry_out(&trigger.name, action, input).await {
                    Ok(outcome) => ActionResult::Done(outcome),
                    Err(err) => {
                        stopped = true;
                        ActionResult::Failed(err)
                    }
                }
            };
            report.actions.push(ActionReport {
                action: action.clone(),
                result,
            });
        }
        Ok(report)
    }

    async fn carry_out(
        &mut self,
        trigger: &str,
        action: &TriggerAction,
        input: TriggerInput<'_>,
    ) -> ServiceResult<ActionOutcome> {
        match action {
            TriggerAction::RunCommand(line) => self.run_command(line, input.diff).await,
            TriggerAction::SendWebhook { url, event } => {
                let normalized = Request::post(url)?.url().to_string();
                let client = self
                    .webhooks
                    .iter()
                    .find(|client| client.url() == normalized)
                    .ok_or_else(|| {
                        ServiceError::not_configured(format!(
                            "webhook receiver {}",
                            legalis_net::redact::redact_url(url)
                        ))
                    })?;
                let payload =
                    WebhookPayload::new_at(*event, input.diff.clone(), self.clock.as_ref())
                        .add_metadata("trigger", trigger);
                let delivery = client.deliver_async(&payload).await?;
                Ok(ActionOutcome::WebhookDelivered {
                    event_id: delivery.event_id().to_string(),
                })
            }
            TriggerAction::CreateCommit { message } => self.commit(message, input),
            TriggerAction::CreatePullRequest {
                title,
                description,
                target_branch,
            } => {
                let hosting = self.hosting.as_ref().ok_or_else(|| {
                    ServiceError::not_configured("hosting platform for pull requests")
                })?;
                hosting
                    .client
                    .open_pull_request_async(
                        &hosting.repository,
                        title,
                        description,
                        &hosting.head,
                        target_branch,
                    )
                    .await
                    .map(ActionOutcome::PullRequestOpened)
            }
            TriggerAction::SendEmail { to, subject } => self.mail(to, subject, input.diff).await,
            TriggerAction::FailBuild { reason } => Ok(ActionOutcome::BuildFailed {
                reason: reason.clone(),
            }),
        }
    }

    async fn run_command(&self, line: &str, diff: &StatuteDiff) -> ServiceResult<ActionOutcome> {
        let (_, words) = self
            .commands
            .iter()
            .find(|(allowed, _)| allowed == line)
            .ok_or_else(|| {
                ServiceError::not_configured(format!("permission to run {}", excerpt(line)))
            })?;
        let input = serde_json::to_vec(diff)
            .map_err(|err| crate::DiffError::SerializationError(err.to_string()))?;
        let (output, truncated) =
            command::run(words, self.directory.as_deref(), &input, self.timeout).await?;
        Ok(ActionOutcome::CommandSucceeded { output, truncated })
    }

    fn commit(&mut self, message: &str, input: TriggerInput<'_>) -> ServiceResult<ActionOutcome> {
        let (repository, author) = self
            .repository
            .as_mut()
            .ok_or_else(|| ServiceError::not_configured("repository for commits"))?;
        let statute = input.statute.ok_or_else(|| {
            ServiceError::not_configured("new version of the statute (TriggerInput::with_statute)")
        })?;
        if statute.id != input.diff.statute_id {
            return Err(ServiceError::invalid(format!(
                "the statute {:?} given with a diff of {:?}",
                statute.id, input.diff.statute_id
            )));
        }
        let id = repository.try_commit_at(statute.clone(), message, author, self.clock.as_ref())?;
        Ok(ActionOutcome::Committed { id })
    }

    async fn mail(
        &self,
        to: &[String],
        subject: &str,
        diff: &StatuteDiff,
    ) -> ServiceResult<ActionOutcome> {
        let mail = self
            .mail
            .as_ref()
            .ok_or_else(|| ServiceError::not_configured("mail server"))?;
        let mut message = Message::builder()
            .from(mail.from.clone())
            .subject(subject)
            .text(crate::summarize(diff))
            .clock(Arc::new(NetClock(Arc::clone(&self.clock))));
        for address in to {
            message = message.to(Mailbox::new(address)?);
        }
        let message = message.build()?;
        let sent = mail.client.send(&message).await?;
        if !sent.rejected().is_empty() {
            let refused: Vec<String> = sent
                .rejected()
                .iter()
                .map(|one| format!("{} ({})", one.address(), excerpt(&one.reply().text())))
                .collect();
            return Err(ServiceError::Refused(format!(
                "the mail server took the message for {} recipients, but not for {}",
                sent.accepted().len(),
                refused.join(", ")
            )));
        }
        Ok(ActionOutcome::MailAccepted {
            message_id: message.message_id().to_string(),
        })
    }
}

#[cfg(test)]
mod tests;
