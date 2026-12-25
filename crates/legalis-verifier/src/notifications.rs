//! Delivering verification notifications: signed webhooks, e-mail and
//! in-process callbacks.
//!
//! [`NotificationDispatcher::dispatch`] sends a [`NotificationMessage`] to
//! every channel of a [`NotificationConfig`] whose trigger matches, and
//! reports each channel's outcome separately ([`NotificationReport`]). A
//! channel counts as delivered only after its acknowledgement: the 2xx
//! answer of the webhook receiver, the SMTP server's acceptance of every
//! recipient, the callback's `Ok`.
//!
//! * **Webhooks** (feature `notifications`): an HTTP `POST` of the message
//!   as JSON, signed with the legalis-net webhook scheme (`Legalis-Event-Id`,
//!   `Legalis-Signature: t=..,v1=<HMAC-SHA256>`; see
//!   `legalis_net::webhook`) through the dispatcher's
//!   `legalis_net::http::HttpClient`, redirects not followed, with the
//!   channel's extra headers. A dispatcher without a webhook secret refuses
//!   webhook channels ([`VerifierError::NotConfigured`]): nothing is ever
//!   sent unsigned.
//! * **E-mail** (feature `notifications`): one message to all recipients of
//!   the channel through the dispatcher's `legalis_net::smtp::SmtpClient`
//!   (TLS required unless the client was built otherwise), from the
//!   configured sender. Without a client and sender the channel is
//!   [`VerifierError::NotConfigured`].
//! * **Callbacks**: functions registered under a name with
//!   [`NotificationDispatcher::register_callback`]; a channel naming an
//!   unregistered callback is [`VerifierError::NotConfigured`].
//!
//! Without the feature `notifications` webhook and e-mail channels are
//! [`VerifierError::Unsupported`]. A failure whose outcome is unknown (the
//! connection broke after the request, the receiver answered 5xx and the
//! retries ran out, or the message may have been received) is a
//! [`VerifierError::Network`] with `outcome_unknown` set; it is never
//! reported as delivered. The dispatcher itself never sends a message
//! twice; the HTTP client may retry a request according to its own retry
//! policy, always with the same event id and idempotency key, so the
//! receiver can drop the duplicates (build the client without retries to
//! avoid them).

use crate::error::VerifierError;
use crate::{NotificationChannel, NotificationConfig, NotificationMessage};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// A registered callback: called with the message, `Ok` when it handled
/// it.
pub type NotificationCallback =
    Arc<dyn Fn(&NotificationMessage) -> Result<(), String> + Send + Sync>;

/// Headers a webhook channel may not set: they belong to the signature
/// scheme or to the HTTP framing.
pub const RESERVED_WEBHOOK_HEADERS: &[&str] = &[
    "legalis-signature",
    "legalis-event-id",
    "idempotency-key",
    "content-type",
    "content-length",
    "host",
    "transfer-encoding",
];

/// The outcome of one channel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeliveryStatus {
    /// The channel acknowledged the message.
    Delivered {
        /// What acknowledged it (status code, accepted recipients, ...).
        detail: String,
    },
    /// The message was not delivered, or it is unknown whether it was
    /// (see [`VerifierError::Network`]).
    Failed {
        /// Why.
        error: VerifierError,
    },
}

/// One channel's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelOutcome {
    /// The position of the channel in [`NotificationConfig::channels`].
    pub index: usize,
    /// A short description of the channel (URL, recipients, callback name).
    pub channel: String,
    /// What happened.
    pub status: DeliveryStatus,
}

/// The outcome of one dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NotificationReport {
    /// Whether the message type is one of the configured triggers (when it
    /// is not, nothing was sent).
    pub triggered: bool,
    /// The outcome of each channel, in configuration order.
    pub outcomes: Vec<ChannelOutcome>,
}

impl NotificationReport {
    /// Whether the message was triggered, there was at least one channel,
    /// and every channel acknowledged it.
    #[must_use]
    pub fn all_delivered(&self) -> bool {
        self.triggered
            && !self.outcomes.is_empty()
            && self
                .outcomes
                .iter()
                .all(|o| matches!(o.status, DeliveryStatus::Delivered { .. }))
    }

    /// The channels that did not acknowledge the message.
    pub fn failures(&self) -> impl Iterator<Item = &ChannelOutcome> {
        self.outcomes
            .iter()
            .filter(|o| matches!(o.status, DeliveryStatus::Failed { .. }))
    }
}

/// Sends notifications over the channels it has been given the means for.
#[derive(Clone, Default)]
pub struct NotificationDispatcher {
    #[cfg(feature = "notifications")]
    webhook: Option<transport::Webhooks>,
    #[cfg(feature = "notifications")]
    mail: Option<transport::Mail>,
    callbacks: HashMap<String, NotificationCallback>,
}

impl fmt::Debug for NotificationDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<&String> = self.callbacks.keys().collect();
        names.sort();
        let mut d = f.debug_struct("NotificationDispatcher");
        #[cfg(feature = "notifications")]
        {
            d.field("webhooks", &self.webhook.is_some());
            d.field("mail", &self.mail.is_some());
        }
        d.field("callbacks", &names).finish_non_exhaustive()
    }
}

/// The JSON payload of a message: the message itself, without the
/// verification results when the configuration excludes details.
fn payload(config: &NotificationConfig, message: &NotificationMessage) -> NotificationMessage {
    let mut message = message.clone();
    if !config.include_details {
        message.results = None;
    }
    message
}

/// A URL as shown in a report: without user information, query and
/// fragment (they can carry tokens), control characters replaced.
fn shown_url(url: &str) -> String {
    let cut = url.find(['?', '#']).unwrap_or(url.len());
    let url = &url[..cut];
    let shown = match url.find("://") {
        Some(start) => {
            let rest = &url[start + 3..];
            let authority_end = rest.find('/').unwrap_or(rest.len());
            match rest[..authority_end].rfind('@') {
                Some(at) => format!("{}{}", &url[..start + 3], &rest[at + 1..]),
                None => url.to_string(),
            }
        }
        None => url.to_string(),
    };
    shown
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn describe(channel: &NotificationChannel) -> String {
    match channel {
        NotificationChannel::Webhook { url, .. } => {
            format!("webhook {}", shown_url(url))
        }
        NotificationChannel::Email { to, .. } => format!("e-mail to {}", to.join(", ")),
        NotificationChannel::Callback { name } => format!("callback {name:?}"),
    }
}

impl NotificationDispatcher {
    /// A dispatcher with no transport and no callback: every channel is
    /// refused as not configured.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `callback` under `name` (replacing an earlier one).
    #[must_use]
    pub fn register_callback(
        mut self,
        name: impl Into<String>,
        callback: NotificationCallback,
    ) -> Self {
        self.callbacks.insert(name.into(), callback);
        self
    }

    /// Sends `message` to every channel of `config` when its type is one of
    /// the configured triggers. Channels are served one after another; one
    /// channel's failure does not stop the others.
    pub async fn dispatch(
        &self,
        config: &NotificationConfig,
        message: &NotificationMessage,
    ) -> NotificationReport {
        if !config.trigger_on.contains(&message.notification_type) {
            return NotificationReport {
                triggered: false,
                outcomes: Vec::new(),
            };
        }
        let body = payload(config, message);
        let mut outcomes = Vec::with_capacity(config.channels.len());
        for (index, channel) in config.channels.iter().enumerate() {
            let status = match self.deliver(channel, config, &body).await {
                Ok(detail) => DeliveryStatus::Delivered { detail },
                Err(error) => DeliveryStatus::Failed { error },
            };
            outcomes.push(ChannelOutcome {
                index,
                channel: describe(channel),
                status,
            });
        }
        NotificationReport {
            triggered: true,
            outcomes,
        }
    }

    async fn deliver(
        &self,
        channel: &NotificationChannel,
        config: &NotificationConfig,
        message: &NotificationMessage,
    ) -> Result<String, VerifierError> {
        match channel {
            NotificationChannel::Callback { name } => {
                let callback = self.callbacks.get(name).ok_or_else(|| {
                    VerifierError::not_configured(format!("no callback is registered as {name:?}"))
                })?;
                callback(message).map_err(|reason| VerifierError::Network {
                    message: format!("callback {name:?} failed: {reason}"),
                    outcome_unknown: false,
                })?;
                Ok(format!("callback {name:?} returned Ok"))
            }
            NotificationChannel::Webhook { url, headers } => {
                self.deliver_webhook(url, headers, message).await
            }
            NotificationChannel::Email { to, subject } => {
                self.deliver_mail(to, subject, config, message).await
            }
        }
    }

    #[cfg(not(feature = "notifications"))]
    async fn deliver_webhook(
        &self,
        _url: &str,
        _headers: &HashMap<String, String>,
        _message: &NotificationMessage,
    ) -> Result<String, VerifierError> {
        Err(VerifierError::unsupported(
            "webhook notifications need the cargo feature `notifications`",
        ))
    }

    #[cfg(not(feature = "notifications"))]
    async fn deliver_mail(
        &self,
        _to: &[String],
        _subject: &str,
        _config: &NotificationConfig,
        _message: &NotificationMessage,
    ) -> Result<String, VerifierError> {
        Err(VerifierError::unsupported(
            "e-mail notifications need the cargo feature `notifications`",
        ))
    }
}

#[cfg(feature = "notifications")]
mod transport {
    use super::{NotificationDispatcher, RESERVED_WEBHOOK_HEADERS};
    use crate::error::VerifierError;
    use crate::{NotificationConfig, NotificationMessage};
    use legalis_net::NetError;
    use legalis_net::http::{HttpClient, Request};
    use legalis_net::smtp::{Mailbox, Message, SmtpClient, SmtpError};
    use legalis_net::webhook::{EVENT_ID_HEADER, WebhookSecret, WebhookSigner, generate_event_id};
    use std::collections::HashMap;
    use std::sync::Arc;

    #[derive(Clone)]
    pub(super) struct Webhooks {
        client: HttpClient,
        signer: Arc<WebhookSigner>,
    }

    #[derive(Clone)]
    pub(super) struct Mail {
        client: SmtpClient,
        from: Mailbox,
    }

    /// A webhook failure: a refusal by the receiver (a status other than
    /// 500, 502 and 504) or a bad request is known not to be delivered;
    /// everything after the request may have left (a transport error, a
    /// timeout, exhausted retries) has an unknown outcome.
    fn http_error(err: NetError) -> VerifierError {
        let outcome_unknown = err.is_outcome_unknown()
            || !matches!(
                err,
                NetError::Status { .. }
                    | NetError::InvalidUrl { .. }
                    | NetError::InvalidHeader { .. }
                    | NetError::InvalidRequest { .. }
                    | NetError::NotConfigured { .. }
                    | NetError::Crypto { .. }
            );
        if err.is_not_configured() {
            return VerifierError::not_configured(err.to_string());
        }
        VerifierError::Network {
            message: err.to_string(),
            outcome_unknown,
        }
    }

    /// An SMTP failure: a refusal by the server is known; a broken
    /// connection or a timeout may have happened after the server took
    /// the message.
    fn smtp_error(err: NetError) -> VerifierError {
        let outcome_unknown = match &err {
            NetError::Smtp(inner) => !matches!(
                **inner,
                SmtpError::Rejected { .. }
                    | SmtpError::AllRecipientsRejected { .. }
                    | SmtpError::MessageTooLarge { .. }
                    | SmtpError::StartTlsUnavailable { .. }
                    | SmtpError::AuthenticationFailed { .. }
                    | SmtpError::AuthRequiresTls
                    | SmtpError::AuthUnavailable { .. }
                    | SmtpError::Utf8Unsupported
                    | SmtpError::EightBitUnsupported
            ),
            NetError::InvalidRequest { .. } | NetError::NotConfigured { .. } => false,
            _ => true,
        };
        VerifierError::Network {
            message: err.to_string(),
            outcome_unknown,
        }
    }

    impl NotificationDispatcher {
        /// Delivers webhook channels through `client` (redirects are never
        /// followed), signed with `secret`.
        ///
        /// # Errors
        ///
        /// [`VerifierError::Network`] when the client cannot be rebuilt
        /// without redirects.
        pub fn with_webhooks(
            mut self,
            client: &HttpClient,
            secret: WebhookSecret,
        ) -> Result<Self, VerifierError> {
            let client = client.without_redirects().map_err(http_error)?;
            self.webhook = Some(Webhooks {
                client,
                signer: Arc::new(WebhookSigner::new(secret)),
            });
            Ok(self)
        }

        /// Delivers e-mail channels through `client`, from `from`.
        #[must_use]
        pub fn with_mail(mut self, client: SmtpClient, from: Mailbox) -> Self {
            self.mail = Some(Mail { client, from });
            self
        }

        pub(super) async fn deliver_webhook(
            &self,
            url: &str,
            headers: &HashMap<String, String>,
            message: &NotificationMessage,
        ) -> Result<String, VerifierError> {
            let hooks = self.webhook.as_ref().ok_or_else(|| {
                VerifierError::not_configured(
                    "webhook notifications need an HTTP client and a webhook secret \
                     (NotificationDispatcher::with_webhooks)",
                )
            })?;
            let body = serde_json::to_vec(message).map_err(|e| {
                VerifierError::invalid_input(format!("the message cannot be serialised: {e}"))
            })?;
            let event_id = generate_event_id().map_err(http_error)?;
            let mut request = Request::post(url)
                .and_then(|r| r.body(body, "application/json"))
                .and_then(|r| r.header(EVENT_ID_HEADER, &event_id))
                .and_then(|r| r.idempotency_key(&event_id))
                .map_err(http_error)?;
            let mut names: Vec<&String> = headers.keys().collect();
            names.sort();
            for name in names {
                if RESERVED_WEBHOOK_HEADERS
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(name))
                {
                    return Err(VerifierError::invalid_input(format!(
                        "the webhook header {name:?} is reserved"
                    )));
                }
                let value = headers.get(name).map(String::as_str).unwrap_or_default();
                request = request.header(name, value).map_err(http_error)?;
            }
            let response = hooks
                .client
                .send(request.signer(hooks.signer.clone()))
                .await
                .map_err(http_error)?;
            Ok(format!(
                "HTTP {} for event {event_id} after {} attempt(s)",
                response.status(),
                response.attempts()
            ))
        }

        pub(super) async fn deliver_mail(
            &self,
            to: &[String],
            subject: &str,
            config: &NotificationConfig,
            message: &NotificationMessage,
        ) -> Result<String, VerifierError> {
            let mail = self.mail.as_ref().ok_or_else(|| {
                VerifierError::not_configured(
                    "e-mail notifications need an SMTP client and a sender \
                     (NotificationDispatcher::with_mail)",
                )
            })?;
            if to.is_empty() {
                return Err(VerifierError::invalid_input(
                    "an e-mail channel without recipients",
                ));
            }
            let mut text = format!(
                "{}\n\n{}\n\nType: {:?}\nTime: {}\n",
                message.title, message.message, message.notification_type, message.timestamp
            );
            if config.include_details
                && let Some(results) = &message.results
            {
                let details = serde_json::to_string_pretty(results).map_err(|e| {
                    VerifierError::invalid_input(format!("the results cannot be serialised: {e}"))
                })?;
                text.push_str("\nResults:\n");
                text.push_str(&details);
                text.push('\n');
            }
            let mut builder = Message::builder()
                .from(mail.from.clone())
                .subject(subject)
                .text(text);
            for address in to {
                builder = builder.to(Mailbox::new(address.as_str()).map_err(smtp_error)?);
            }
            let built = builder.build().map_err(smtp_error)?;
            let report = mail.client.send(&built).await.map_err(smtp_error)?;
            if !report.rejected().is_empty() {
                let rejected: Vec<&str> = report.rejected().iter().map(|r| r.address()).collect();
                let accepted: Vec<&str> = report.accepted().iter().map(|r| r.address()).collect();
                return Err(VerifierError::Network {
                    message: format!(
                        "the SMTP server rejected {} and accepted {}",
                        rejected.join(", "),
                        accepted.join(", ")
                    ),
                    outcome_unknown: false,
                });
            }
            Ok(format!(
                "SMTP {} for {} recipient(s)",
                report.reply().code(),
                report.accepted().len()
            ))
        }
    }
}
