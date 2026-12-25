//! Outbound responses: how automated compliance actions reach people.
//!
//! [`incident_response`](crate::incident_response), the
//! [autonomous engine](crate::autonomous) and the
//! [watchdog](crate::watchdog) never claim that somebody was told unless a
//! channel confirmed it. The seams are [`Notifier`] (a message to people) and
//! [`TicketClient`] (a ticket in a tracker). [`ChannelNotifier`] sends to
//! Slack or Teams through [`NotificationSender`]; with feature `net`,
//! [`crate::jira::JiraExporter`] is a [`TicketClient`].

use crate::AuditResult;
use crate::notifications::{AnomalyNotification, NotificationConfig, NotificationSender, Severity};
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::{Mutex, PoisonError};

/// What happened to a message handed to a [`Notifier`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Delivery {
    /// The channel accepted the message.
    Sent,
    /// The message was deliberately not sent (for example below the channel's
    /// minimum severity).
    Skipped(String),
}

/// Sends a message to people.
pub trait Notifier: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// A name of the channel for logs (never a secret).
    fn channel(&self) -> String;

    /// Sends one message.
    ///
    /// # Errors
    ///
    /// The channel's error; an outcome-unknown error
    /// ([`crate::AuditError::is_outcome_unknown`]) when the message may or may
    /// not have arrived.
    fn notify(&self, severity: Severity, title: &str, message: &str) -> AuditResult<Delivery>;
}

/// Creates tickets in a tracker.
pub trait TicketClient: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// Opens one ticket and returns its identifier in the tracker.
    ///
    /// # Errors
    ///
    /// The tracker's error, as for [`Notifier::notify`].
    fn open_ticket(&self, summary: &str, description: &str) -> AuditResult<String>;
}

/// A [`Notifier`] for a Slack or Teams destination.
pub struct ChannelNotifier {
    // The HTTP client settings are not unwind-safe themselves.
    sender: Mutex<NotificationSender>,
    config: NotificationConfig,
}

impl std::fmt::Debug for ChannelNotifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelNotifier")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl ChannelNotifier {
    /// Sends to the destination of `config`.
    pub fn new(config: NotificationConfig) -> Self {
        Self::with_sender(NotificationSender::new(), config)
    }

    /// Like [`ChannelNotifier::new`] with a configured sender (trust roots,
    /// proxies, timeouts).
    pub fn with_sender(sender: NotificationSender, config: NotificationConfig) -> Self {
        Self {
            sender: Mutex::new(sender),
            config,
        }
    }
}

impl Notifier for ChannelNotifier {
    fn channel(&self) -> String {
        match &self.config.destination {
            crate::notifications::NotificationDestination::Slack { .. } => "slack".to_string(),
            crate::notifications::NotificationDestination::Teams { .. } => "teams".to_string(),
        }
    }

    fn notify(&self, severity: Severity, title: &str, message: &str) -> AuditResult<Delivery> {
        let notification = AnomalyNotification::new(
            title.to_string(),
            message.to_string(),
            severity,
            "compliance-response".to_string(),
        );
        let result = self
            .sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(&notification, &self.config)?;
        Ok(if result.skipped {
            Delivery::Skipped(result.reason.unwrap_or_else(|| "skipped".to_string()))
        } else {
            Delivery::Sent
        })
    }
}

#[cfg(feature = "net")]
impl TicketClient for crate::jira::JiraExporter {
    fn open_ticket(&self, summary: &str, description: &str) -> AuditResult<String> {
        self.create_ticket(summary, description)
    }
}

/// Scripted channels for the tests of the modules that respond.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::AuditError;

    /// Records what it was asked to send; fails when `fail` is set.
    #[derive(Debug, Default)]
    pub(crate) struct ScriptedNotifier {
        pub(crate) sent: std::sync::Arc<Mutex<Vec<String>>>,
        pub(crate) fail: bool,
    }

    impl Notifier for ScriptedNotifier {
        fn channel(&self) -> String {
            "scripted".to_string()
        }

        fn notify(&self, _: Severity, title: &str, _: &str) -> AuditResult<Delivery> {
            if self.fail {
                return Err(AuditError::ExportError("channel refused".to_string()));
            }
            self.sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(title.to_string());
            Ok(Delivery::Sent)
        }
    }

    impl TicketClient for ScriptedNotifier {
        fn open_ticket(&self, summary: &str, _: &str) -> AuditResult<String> {
            self.notify(Severity::High, summary, "")?;
            Ok("T-1".to_string())
        }
    }
}

#[cfg(all(test, feature = "net"))]
mod tests {
    use super::*;
    use crate::notifications::NotificationDestination;

    #[test]
    fn an_unconfigured_channel_is_not_configured() {
        let notifier =
            ChannelNotifier::new(NotificationConfig::new(NotificationDestination::Teams {
                webhook_url: String::new(),
            }));
        let err = notifier
            .notify(Severity::Critical, "t", "m")
            .expect_err("no URL");
        assert!(err.is_not_configured(), "{err}");
    }

    #[test]
    fn below_the_minimum_severity_is_reported_as_skipped() {
        let config = NotificationConfig::new(NotificationDestination::Teams {
            webhook_url: String::new(),
        })
        .with_min_severity(Severity::Critical);
        let delivery = ChannelNotifier::new(config)
            .notify(Severity::Low, "t", "m")
            .expect("skipped, not sent");
        assert!(matches!(delivery, Delivery::Skipped(_)));
    }
}
