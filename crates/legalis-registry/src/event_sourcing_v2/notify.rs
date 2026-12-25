//! Delivery of event notifications.
//!
//! A [`NotificationDispatcher`] delivers one event on one
//! [`NotificationChannel`]:
//!
//! * `Webhook(url)` - a signed POST through legalis-net's
//!   [`WebhookSender`] (HMAC signature header, event id and idempotency
//!   key). Plain `http://` URLs are refused unless
//!   [`NotificationDispatcher::allow_plaintext_webhooks`] is set. Delivered
//!   when the receiver answered 2xx;
//! * `Email(address)` - one message through an [`SmtpClient`] (STARTTLS or
//!   implicit TLS as the client was built). Delivered when the server
//!   accepted the recipient;
//! * `Sms(number)` - a POST to an [`SmsGateway`] (a small JSON contract,
//!   see there). Delivered when the gateway answered 2xx with a message id;
//! * `InApp(user)` - appended to the dispatcher's bounded in-app inbox
//!   ([`NotificationDispatcher::inbox`]). Always available.
//!
//! A channel whose transport was not configured is reported as
//! [`DeliveryStatus::NotConfigured`] and nothing is sent. A failure after
//! the request may have reached the receiver (a timeout, a broken
//! connection) is [`DeliveryStatus::OutcomeUnknown`]: deliver again with
//! the same event id ([`notification_event_id`]) and the receiver can
//! de-duplicate. Only [`DeliveryStatus::Delivered`] counts as sent.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};

use legalis_core::clock::{Clock, SystemClock};
use legalis_net::NetError;
use legalis_net::http::{Clock as NetClock, HttpClient, Request};
use legalis_net::smtp::{Mailbox, Message, SmtpClient};
use legalis_net::webhook::{WebhookEvent, WebhookSender};
use serde::{Deserialize, Serialize};

use super::{
    DateTime, NotificationChannel, RegistryEvent, Utc, Uuid, event_statute_id, event_type_name,
};
use crate::error::{ServiceError, ServiceResult};

/// The most notifications kept per in-app recipient (older ones are
/// dropped first).
pub const MAX_INBOX_PER_RECIPIENT: usize = 1000;
/// The most bytes read from an SMS gateway answer.
const MAX_GATEWAY_ANSWER: u64 = 64 * 1024;

/// What happened on one channel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeliveryStatus {
    /// The receiver acknowledged the notification.
    Delivered {
        /// What acknowledged it (status code, accepted recipient, message
        /// id).
        detail: String,
    },
    /// The channel's transport is not configured on the dispatcher.
    NotConfigured {
        /// What is missing.
        what: String,
    },
    /// Refused or failed before or without reaching the receiver.
    Failed {
        /// Why.
        error: String,
    },
    /// The receiver may have the notification: deliver it again with the
    /// same event id.
    OutcomeUnknown {
        /// Why.
        error: String,
    },
}

impl DeliveryStatus {
    /// Whether the notification was acknowledged.
    pub fn is_delivered(&self) -> bool {
        matches!(self, Self::Delivered { .. })
    }

    pub(crate) fn from_error(err: ServiceError) -> Self {
        match err {
            ServiceError::NotConfigured { what } => Self::NotConfigured { what },
            ServiceError::OutcomeUnknown(error) => Self::OutcomeUnknown { error },
            other => Self::Failed {
                error: other.to_string(),
            },
        }
    }
}

/// One delivery attempt of [`super::NotificationManager::process_event_with_report`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelDelivery {
    /// The rule that matched.
    pub rule_id: Uuid,
    /// The channel used.
    pub channel: NotificationChannel,
    /// The event id sent (the same for every retry of this rule, channel
    /// and event).
    pub event_id: String,
    /// What happened.
    pub status: DeliveryStatus,
}

/// The deliveries made for one event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NotificationReport {
    /// One entry per (matching rule, channel).
    pub deliveries: Vec<ChannelDelivery>,
}

impl NotificationReport {
    /// The number of acknowledged deliveries.
    pub fn delivered(&self) -> usize {
        self.deliveries
            .iter()
            .filter(|d| d.status.is_delivered())
            .count()
    }
}

/// An in-app notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct InAppNotification {
    /// The event id.
    pub event_id: String,
    /// The rule that produced it.
    pub rule_name: String,
    /// The event.
    pub event: RegistryEvent,
    /// When it was stored.
    pub delivered_at: DateTime<Utc>,
}

/// An SMS gateway reached over HTTPS.
///
/// The contract (legalis-net has no SMS client): `POST <endpoint>` with
/// `Authorization: Bearer <token>`, an `Idempotency-Key` header and the JSON
/// body `{"to": "<E.164 number>", "from": "<sender>", "text": "<text>"}`;
/// a 2xx answer with a JSON object carrying a non-empty string `id` is an
/// acknowledgement. Adapters for vendor APIs (which differ in field names)
/// can be put in front of this contract.
#[derive(Clone)]
pub struct SmsGateway {
    http: HttpClient,
    endpoint: String,
    token: String,
    sender: String,
}

impl fmt::Debug for SmsGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsGateway")
            .field("endpoint", &self.endpoint)
            .field("token", &"<redacted>")
            .field("sender", &self.sender)
            .finish()
    }
}

impl SmsGateway {
    /// A gateway at `endpoint` (https, or http on a loopback address).
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for an empty token or sender;
    /// [`ServiceError::InvalidInput`] for another endpoint.
    pub fn new(
        http: HttpClient,
        endpoint: impl Into<String>,
        token: impl Into<String>,
        sender: impl Into<String>,
    ) -> ServiceResult<Self> {
        let endpoint = endpoint.into();
        let token = token.into();
        let sender = sender.into();
        if token.is_empty() {
            return Err(ServiceError::not_configured("SMS gateway token"));
        }
        if sender.is_empty() {
            return Err(ServiceError::not_configured("SMS sender"));
        }
        let loopback = ["http://127.0.0.1:", "http://[::1]:", "http://localhost:"]
            .iter()
            .any(|p| endpoint.starts_with(p));
        if !endpoint.starts_with("https://") && !loopback {
            return Err(ServiceError::invalid(
                "SMS gateway endpoint must be https (or http on a loopback address)",
            ));
        }
        Ok(Self {
            http,
            endpoint,
            token,
            sender,
        })
    }

    async fn send(&self, to: &str, text: &str, event_id: &str) -> ServiceResult<String> {
        if !is_e164(to) {
            return Err(ServiceError::invalid(format!(
                "SMS recipient '{to}' is not an E.164 number"
            )));
        }
        let body = serde_json::json!({"to": to, "from": self.sender, "text": text});
        let request = Request::post(&self.endpoint)?
            .bearer_auth(&self.token)?
            .json(&body)?
            .idempotency_key(event_id)?
            .max_response_bytes(MAX_GATEWAY_ANSWER);
        let response = self.http.send(request).await.map_err(map_net)?;
        let answer: serde_json::Value = response
            .json()
            .map_err(|e| ServiceError::OutcomeUnknown(format!("SMS gateway answer: {e}")))?;
        answer
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                ServiceError::OutcomeUnknown("SMS gateway answer carries no message id".into())
            })
    }
}

/// E.164: `+` and 8 to 15 digits, the first not 0.
fn is_e164(number: &str) -> bool {
    let Some(digits) = number.strip_prefix('+') else {
        return false;
    };
    (8..=15).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0')
}

fn map_net(err: NetError) -> ServiceError {
    if err.is_outcome_unknown() {
        ServiceError::OutcomeUnknown(err.to_string())
    } else {
        ServiceError::from(err)
    }
}

/// The event id of the notification of `event` by `rule_id` on `channel`:
/// `lgn-` and the first 32 hex digits of a SHA-256 transcript over the
/// three, so that a retry carries the same id.
pub fn notification_event_id(
    rule_id: Uuid,
    channel: &NotificationChannel,
    event: &RegistryEvent,
) -> ServiceResult<String> {
    let event_json = legalis_crypto::canonical::to_canonical_bytes(event)?;
    let (kind, target) = channel_parts(channel);
    let mut t = legalis_crypto::hash::Transcript::new(crate::crypto_contexts::NOTIFICATION_ID)?;
    t.append("rule", rule_id.as_bytes())
        .append("channel-kind", kind.as_bytes())
        .append("channel-target", target.as_bytes())
        .append("event", &event_json);
    let hex = t.finalize_sha256()?.to_hex();
    Ok(format!("lgn-{}", &hex[..32]))
}

fn channel_parts(channel: &NotificationChannel) -> (&'static str, &str) {
    match channel {
        NotificationChannel::Email(t) => ("email", t),
        NotificationChannel::Webhook(t) => ("webhook", t),
        NotificationChannel::Sms(t) => ("sms", t),
        NotificationChannel::InApp(t) => ("in-app", t),
    }
}

/// The one-line text of a notification.
fn summary(rule_name: &str, event: &RegistryEvent) -> String {
    format!(
        "[{rule_name}] {} for statute {}",
        event_type_name(event),
        event_statute_id(event)
    )
}

/// A notification as the transports carry it.
pub(crate) struct OutgoingMessage {
    /// Email subject and SMS text.
    pub(crate) summary: String,
    /// Email text.
    pub(crate) text: String,
    /// JSON body of the webhook.
    pub(crate) webhook_body: serde_json::Value,
}

/// A channel of an outside transport with its address.
pub(crate) enum ExternalTarget<'a> {
    Webhook(&'a str),
    Email(&'a str),
    Sms(&'a str),
}

/// Delivers notifications on the configured transports.
pub struct NotificationDispatcher {
    webhooks: Option<WebhookSender>,
    allow_plaintext_webhooks: bool,
    email: Option<(SmtpClient, Mailbox)>,
    sms: Option<SmsGateway>,
    mail_clock: Option<Arc<dyn NetClock>>,
    inbox: Mutex<HashMap<String, VecDeque<InAppNotification>>>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for NotificationDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationDispatcher")
            .field("webhooks", &self.webhooks.is_some())
            .field("allow_plaintext_webhooks", &self.allow_plaintext_webhooks)
            .field("email", &self.email.as_ref().map(|(_, from)| from.clone()))
            .field("sms", &self.sms)
            .finish_non_exhaustive()
    }
}

impl Default for NotificationDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationDispatcher {
    /// A dispatcher delivering in-app notifications only.
    pub fn new() -> Self {
        Self {
            webhooks: None,
            allow_plaintext_webhooks: false,
            email: None,
            sms: None,
            mail_clock: None,
            inbox: Mutex::new(HashMap::new()),
            clock: Arc::new(SystemClock),
        }
    }

    /// Delivers webhooks through `sender`.
    pub fn with_webhooks(mut self, sender: WebhookSender) -> Self {
        self.webhooks = Some(sender);
        self
    }

    /// Accepts `http://` webhook URLs (off by default).
    pub fn allow_plaintext_webhooks(mut self, allow: bool) -> Self {
        self.allow_plaintext_webhooks = allow;
        self
    }

    /// Sends email through `client`, from `from`.
    pub fn with_email(mut self, client: SmtpClient, from: Mailbox) -> Self {
        self.email = Some((client, from));
        self
    }

    /// Sends SMS through `gateway`.
    pub fn with_sms(mut self, gateway: SmsGateway) -> Self {
        self.sms = Some(gateway);
        self
    }

    /// Takes the `Date` of email notifications from `clock` (the system
    /// clock otherwise).
    pub fn with_mail_clock(mut self, clock: Arc<dyn NetClock>) -> Self {
        self.mail_clock = Some(clock);
        self
    }

    /// Takes in-app delivery times from `clock`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The in-app notifications of `recipient`, oldest first.
    pub fn inbox(&self, recipient: &str) -> Vec<InAppNotification> {
        crate::sync_util::lock(&self.inbox)
            .get(recipient)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Delivers the notification of `event` by the rule `rule_id` /
    /// `rule_name` on `channel`.
    pub async fn deliver(
        &self,
        rule_id: Uuid,
        rule_name: &str,
        channel: &NotificationChannel,
        event: &RegistryEvent,
    ) -> ChannelDelivery {
        let (event_id, status) = match notification_event_id(rule_id, channel, event) {
            Err(err) => (String::new(), DeliveryStatus::from_error(err)),
            Ok(id) => {
                let status = match self.deliver_on(&id, rule_name, channel, event).await {
                    Ok(detail) => DeliveryStatus::Delivered { detail },
                    Err(err) => DeliveryStatus::from_error(err),
                };
                (id, status)
            }
        };
        ChannelDelivery {
            rule_id,
            channel: channel.clone(),
            event_id,
            status,
        }
    }

    async fn deliver_on(
        &self,
        event_id: &str,
        rule_name: &str,
        channel: &NotificationChannel,
        event: &RegistryEvent,
    ) -> ServiceResult<String> {
        let external = match channel {
            NotificationChannel::Webhook(url) => ExternalTarget::Webhook(url),
            NotificationChannel::Email(address) => ExternalTarget::Email(address),
            NotificationChannel::Sms(number) => ExternalTarget::Sms(number),
            NotificationChannel::InApp(recipient) => {
                return self.store_in_app(event_id, rule_name, recipient, event);
            }
        };
        let text = serde_json::to_string_pretty(event)
            .map_err(|e| ServiceError::Internal(format!("encoding an event: {e}")))?;
        let message = OutgoingMessage {
            summary: summary(rule_name, event),
            text: format!("Notification {event_id}\n\n{text}\n"),
            webhook_body: serde_json::json!({
                "rule": rule_name,
                "event_id": event_id,
                "event": event,
            }),
        };
        self.deliver_message(event_id, external, &message).await
    }

    /// Delivers `message` on an outside transport; returns what acknowledged
    /// it. A retry must carry the same `event_id`.
    pub(crate) async fn deliver_message(
        &self,
        event_id: &str,
        target: ExternalTarget<'_>,
        message: &OutgoingMessage,
    ) -> ServiceResult<String> {
        match target {
            ExternalTarget::Webhook(url) => {
                let sender = self
                    .webhooks
                    .as_ref()
                    .ok_or_else(|| ServiceError::not_configured("webhook sender"))?;
                let permitted = url.starts_with("https://")
                    || (self.allow_plaintext_webhooks && url.starts_with("http://"));
                if !permitted {
                    return Err(ServiceError::invalid(format!(
                        "webhook URL '{url}' is not https"
                    )));
                }
                let body = serde_json::to_vec(&message.webhook_body)
                    .map_err(|e| ServiceError::Internal(format!("encoding a notification: {e}")))?;
                let webhook = WebhookEvent::new(event_id, body, "application/json")?;
                let report = sender.deliver(url, &webhook).await.map_err(map_net)?;
                Ok(format!(
                    "webhook acknowledged after {} attempt(s)",
                    report.attempts()
                ))
            }
            ExternalTarget::Email(address) => {
                let (client, from) = self
                    .email
                    .as_ref()
                    .ok_or_else(|| ServiceError::not_configured("SMTP client"))?;
                let to = Mailbox::new(address)?;
                let mail = Message::builder()
                    .from(from.clone())
                    .to(to)
                    .subject(message.summary.as_str())
                    .text(message.text.as_str());
                let mail = match &self.mail_clock {
                    Some(clock) => mail.clock(Arc::clone(clock)),
                    None => mail,
                }
                .build()?;
                let report = client.send(&mail).await.map_err(map_net)?;
                if let Some(rejected) = report.rejected().first() {
                    return Err(ServiceError::Refused(format!(
                        "recipient {} rejected ({})",
                        rejected.address(),
                        rejected.reply().code()
                    )));
                }
                report
                    .accepted()
                    .first()
                    .map(|r| format!("accepted for {}", r.address()))
                    .ok_or_else(|| ServiceError::Refused("no recipient accepted".into()))
            }
            ExternalTarget::Sms(number) => {
                let gateway = self
                    .sms
                    .as_ref()
                    .ok_or_else(|| ServiceError::not_configured("SMS gateway"))?;
                let id = gateway.send(number, &message.summary, event_id).await?;
                Ok(format!("gateway message {id}"))
            }
        }
    }

    fn store_in_app(
        &self,
        event_id: &str,
        rule_name: &str,
        recipient: &str,
        event: &RegistryEvent,
    ) -> ServiceResult<String> {
        if recipient.is_empty() {
            return Err(ServiceError::invalid("in-app recipient is empty"));
        }
        let mut inbox = crate::sync_util::lock(&self.inbox);
        let queue = inbox.entry(recipient.to_string()).or_default();
        if queue.iter().any(|n| n.event_id == event_id) {
            return Ok(format!("already in the inbox of {recipient}"));
        }
        if queue.len() >= MAX_INBOX_PER_RECIPIENT {
            queue.pop_front();
        }
        queue.push_back(InAppNotification {
            event_id: event_id.to_string(),
            rule_name: rule_name.to_string(),
            event: event.clone(),
            delivered_at: self.clock.now(),
        });
        Ok(format!("stored for {recipient}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e164_numbers() {
        assert!(is_e164("+819012345678"));
        assert!(is_e164("+14155550100"));
        assert!(!is_e164("09012345678"));
        assert!(!is_e164("+0123456789"));
        assert!(!is_e164("+1234567"));
        assert!(!is_e164("+1234567890123456"));
        assert!(!is_e164("+1415555010a"));
    }
}
