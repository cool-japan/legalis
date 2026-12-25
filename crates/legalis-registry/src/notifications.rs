//! Notifications to the people who work on statutes.
//!
//! A [`NotificationManager`] keeps every notification (its in-app inbox) and
//! delivers it on the other channels it names through a
//! [`NotificationDispatcher`]: signed webhooks, email, SMS.
//!
//! **Sent means acknowledged.** [`Notification::sent_at`] is set when every
//! channel of the notification has acknowledged it: the inbox stored it, the
//! webhook answered 2xx, the mail server accepted the recipient, the SMS
//! gateway returned a message id. Otherwise the notification stays unsent,
//! [`NotificationManager::deliveries`] says what happened on each channel,
//! and [`NotificationManager::retry`] tries the missing ones again under the
//! same event id, so that a receiver that did get it can tell.
//!
//! Notifications name users. Email addresses and phone numbers come from the
//! contacts registered with [`NotificationManager::set_contact`]; a channel
//! without an address or a transport is reported as
//! [`DeliveryStatus::NotConfigured`].

use std::fmt;

use legalis_core::clock::{Clock, SystemClock};

use super::*;
use crate::crypto_contexts::NOTIFICATION_ID;
use crate::error::{ServiceError, ServiceResult};
use crate::event_sourcing_v2::{
    DeliveryStatus, ExternalTarget, NotificationDispatcher, OutgoingMessage,
};
use crate::sync_util::lock;

#[cfg(test)]
mod tests;

/// Notification type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotificationType {
    /// Approval request submitted
    ApprovalRequested,
    /// Approval granted
    ApprovalGranted,
    /// Approval rejected
    ApprovalRejected,
    /// Task assigned
    TaskAssigned,
    /// Task completed
    TaskCompleted,
    /// SLA warning
    SlaWarning,
    /// SLA breach
    SlaBreach,
    /// Statute updated
    StatuteUpdated,
    /// Custom notification
    Custom(String),
}

/// Notification priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NotificationPriority {
    /// Low priority
    Low,
    /// Normal priority
    Normal,
    /// High priority
    High,
    /// Critical priority
    Critical,
}

/// Notification channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotificationChannel {
    /// Email to the recipient's registered address
    Email,
    /// SMS to the recipient's registered phone number
    Sms,
    /// In-app notification
    InApp,
    /// Webhook notification
    Webhook { url: String },
    /// Custom channel, delivered by the transport registered under this name
    /// ([`NotificationManager::with_custom_transport`])
    Custom(String),
}

/// A notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    /// Notification ID
    pub notification_id: Uuid,
    /// Recipient user ID
    pub recipient: String,
    /// Notification type
    pub notification_type: NotificationType,
    /// Priority
    pub priority: NotificationPriority,
    /// Title
    pub title: String,
    /// Message
    pub message: String,
    /// Related entity ID (e.g., request ID, statute ID)
    pub related_entity_id: Option<String>,
    /// Channels to send through
    pub channels: Vec<NotificationChannel>,
    /// Created timestamp
    pub created_at: DateTime<Utc>,
    /// When every channel had acknowledged it (`None` until then)
    pub sent_at: Option<DateTime<Utc>>,
    /// Read timestamp
    pub read_at: Option<DateTime<Utc>>,
}

impl Notification {
    /// Creates a new notification.
    pub fn new(
        recipient: impl Into<String>,
        notification_type: NotificationType,
        title: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            notification_id: Uuid::new_v4(),
            recipient: recipient.into(),
            notification_type,
            priority: NotificationPriority::Normal,
            title: title.into(),
            message: message.into(),
            related_entity_id: None,
            channels: vec![NotificationChannel::InApp],
            created_at: Utc::now(),
            sent_at: None,
            read_at: None,
        }
    }

    /// Sets priority.
    pub fn with_priority(mut self, priority: NotificationPriority) -> Self {
        self.priority = priority;
        self
    }

    /// Sets related entity ID.
    pub fn with_related_entity(mut self, entity_id: impl Into<String>) -> Self {
        self.related_entity_id = Some(entity_id.into());
        self
    }

    /// Adds a channel.
    pub fn with_channel(mut self, channel: NotificationChannel) -> Self {
        self.channels.push(channel);
        self
    }

    /// Marks as sent.
    pub fn mark_sent(&mut self) {
        self.sent_at = Some(Utc::now());
    }

    /// Marks as read.
    pub fn mark_read(&mut self) {
        self.read_at = Some(Utc::now());
    }

    /// Checks if sent.
    pub fn is_sent(&self) -> bool {
        self.sent_at.is_some()
    }

    /// Checks if read.
    pub fn is_read(&self) -> bool {
        self.read_at.is_some()
    }
}

/// How to reach a user outside the application.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RecipientContact {
    /// Email address.
    pub email: Option<String>,
    /// Phone number for SMS, E.164 (`+819012345678`).
    pub phone: Option<String>,
}

impl RecipientContact {
    /// A contact without addresses.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the email address.
    #[must_use]
    pub fn with_email(mut self, email: impl Into<String>) -> Self {
        self.email = Some(email.into());
        self
    }

    /// Sets the phone number.
    #[must_use]
    pub fn with_phone(mut self, phone: impl Into<String>) -> Self {
        self.phone = Some(phone.into());
        self
    }
}

/// The transport of a [`NotificationChannel::Custom`] channel.
pub trait CustomNotificationTransport: Send + Sync {
    /// Delivers `notification` and returns what acknowledged it. A retry
    /// carries the same `event_id`.
    ///
    /// # Errors
    ///
    /// Any error when the receiver did not acknowledge it;
    /// [`ServiceError::OutcomeUnknown`] when it may have it nevertheless.
    fn deliver(&self, event_id: &str, notification: &Notification) -> ServiceResult<String>;
}

/// What happened to a notification on one of its channels.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelOutcome {
    /// The channel.
    pub channel: NotificationChannel,
    /// The event id sent, the same for every retry.
    pub event_id: String,
    /// How many times delivery was tried.
    pub attempts: u32,
    /// The result of the last attempt.
    pub status: DeliveryStatus,
}

/// Notification manager (see the [module](self)).
///
/// Delivery happens during the call: [`NotificationManager::send`] blocks
/// until the transports answer or time out.
pub struct NotificationManager {
    notifications: Vec<Notification>,
    max_notifications: usize,
    contacts: HashMap<String, RecipientContact>,
    outcomes: HashMap<Uuid, Vec<ChannelOutcome>>,
    /// Behind a mutex so that the manager keeps its auto traits.
    transports: Mutex<Transports>,
    clock: Arc<dyn Clock>,
}

#[derive(Default, Clone)]
struct Transports {
    dispatcher: Option<Arc<NotificationDispatcher>>,
    custom: HashMap<String, Arc<dyn CustomNotificationTransport>>,
}

impl fmt::Debug for NotificationManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationManager")
            .field("notifications", &self.notifications)
            .field("max_notifications", &self.max_notifications)
            .field("outcomes", &self.outcomes)
            .finish_non_exhaustive()
    }
}

impl NotificationManager {
    /// Creates a new notification manager with the in-app inbox only.
    pub fn new() -> Self {
        Self {
            notifications: Vec::new(),
            max_notifications: 10000,
            contacts: HashMap::new(),
            outcomes: HashMap::new(),
            transports: Mutex::new(Transports::default()),
            clock: Arc::new(SystemClock),
        }
    }

    /// Delivers webhooks, email and SMS through `dispatcher`.
    #[must_use]
    pub fn with_dispatcher(self, dispatcher: impl Into<Arc<NotificationDispatcher>>) -> Self {
        lock(&self.transports).dispatcher = Some(dispatcher.into());
        self
    }

    /// Delivers `NotificationChannel::Custom(name)` through `transport`.
    #[must_use]
    pub fn with_custom_transport(
        self,
        name: impl Into<String>,
        transport: Arc<dyn CustomNotificationTransport>,
    ) -> Self {
        lock(&self.transports).custom.insert(name.into(), transport);
        self
    }

    /// Takes the sent and read times from `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Registers the addresses of a user, replacing earlier ones.
    pub fn set_contact(&mut self, user_id: impl Into<String>, contact: RecipientContact) {
        self.contacts.insert(user_id.into(), contact);
    }

    /// Stores a notification and delivers it on its channels.
    ///
    /// It counts as sent ([`Notification::is_sent`]) only when every channel
    /// acknowledged it; [`NotificationManager::send_with_report`] returns
    /// what happened.
    pub fn send(&mut self, notification: Notification) {
        self.send_with_report(notification);
    }

    /// [`NotificationManager::send`], returning the outcome per channel.
    ///
    /// A notification whose id is already stored is not stored twice: its
    /// missing channels are retried, as by [`NotificationManager::retry`].
    pub fn send_with_report(&mut self, mut notification: Notification) -> Vec<ChannelOutcome> {
        let id = notification.notification_id;
        if !self.notifications.iter().any(|n| n.notification_id == id) {
            // Sent is for the channels to say, not for the caller.
            notification.sent_at = None;
            self.notifications.push(notification);

            // Rotate if needed
            if self.notifications.len() > self.max_notifications {
                let excess = self.notifications.len() - self.max_notifications;
                for old in self.notifications.drain(..excess) {
                    self.outcomes.remove(&old.notification_id);
                }
            }
        }
        self.attempt(id).unwrap_or_default()
    }

    /// Tries the channels that have not acknowledged a stored notification
    /// again, under the same event ids, and returns the outcome of every
    /// channel. `None` for an unknown notification.
    pub fn retry(&mut self, notification_id: Uuid) -> Option<Vec<ChannelOutcome>> {
        self.attempt(notification_id)
    }

    /// The stored notifications that some channel has not acknowledged,
    /// oldest first.
    pub fn unsent(&self) -> Vec<&Notification> {
        self.notifications.iter().filter(|n| !n.is_sent()).collect()
    }

    /// What happened to a notification, one entry per distinct channel.
    pub fn deliveries(&self, notification_id: Uuid) -> &[ChannelOutcome] {
        self.outcomes
            .get(&notification_id)
            .map_or(&[], Vec::as_slice)
    }

    fn attempt(&mut self, id: Uuid) -> Option<Vec<ChannelOutcome>> {
        let index = self
            .notifications
            .iter()
            .position(|n| n.notification_id == id)?;
        let notification = self.notifications[index].clone();
        let mut outcomes = self.outcomes.remove(&id).unwrap_or_default();
        let transports = lock(&self.transports).clone();
        for channel in &notification.channels {
            let known = outcomes.iter().position(|o| &o.channel == channel);
            if known.is_some_and(|i| outcomes[i].status.is_delivered()) {
                continue;
            }
            let (event_id, status) = match event_id(id, channel) {
                Ok(event_id) => {
                    let status = match self.deliver(&transports, &event_id, channel, &notification)
                    {
                        Ok(detail) => DeliveryStatus::Delivered { detail },
                        Err(err) => DeliveryStatus::from_error(err),
                    };
                    (event_id, status)
                }
                Err(err) => (String::new(), DeliveryStatus::from_error(err)),
            };
            match known {
                Some(i) => {
                    outcomes[i].attempts = outcomes[i].attempts.saturating_add(1);
                    outcomes[i].status = status;
                }
                None => outcomes.push(ChannelOutcome {
                    channel: channel.clone(),
                    event_id,
                    attempts: 1,
                    status,
                }),
            }
        }
        let stored = &mut self.notifications[index];
        let sent = !outcomes.is_empty() && outcomes.iter().all(|o| o.status.is_delivered());
        if sent && stored.sent_at.is_none() {
            stored.sent_at = Some(self.clock.now());
        }
        self.outcomes.insert(id, outcomes.clone());
        Some(outcomes)
    }

    fn deliver(
        &self,
        transports: &Transports,
        event_id: &str,
        channel: &NotificationChannel,
        notification: &Notification,
    ) -> ServiceResult<String> {
        let user = &notification.recipient;
        let contact = self.contacts.get(user);
        let missing = |what: &str| ServiceError::not_configured(format!("{what} of user '{user}'"));
        let target = match channel {
            NotificationChannel::InApp => return Ok(format!("stored for {user}")),
            NotificationChannel::Custom(name) => {
                let transport = transports.custom.get(name).ok_or_else(|| {
                    ServiceError::not_configured(format!(
                        "transport of the custom notification channel '{name}'"
                    ))
                })?;
                return transport.deliver(event_id, notification);
            }
            NotificationChannel::Webhook { url } => ExternalTarget::Webhook(url),
            NotificationChannel::Email => ExternalTarget::Email(
                contact
                    .and_then(|c| c.email.as_deref())
                    .ok_or_else(|| missing("email address"))?,
            ),
            NotificationChannel::Sms => ExternalTarget::Sms(
                contact
                    .and_then(|c| c.phone.as_deref())
                    .ok_or_else(|| missing("phone number"))?,
            ),
        };
        let dispatcher = transports.dispatcher.as_ref().ok_or_else(|| {
            ServiceError::not_configured("notification dispatcher (with_dispatcher)")
        })?;
        let related = notification
            .related_entity_id
            .as_ref()
            .map(|id| format!("\nConcerns: {id}"))
            .unwrap_or_default();
        let message = OutgoingMessage {
            summary: notification.title.clone(),
            text: format!(
                "{}\n{related}\nPriority: {:?}\nNotification {event_id}\n",
                notification.message, notification.priority
            ),
            webhook_body: serde_json::json!({
                "event_id": event_id,
                "notification": {
                    "notification_id": notification.notification_id,
                    "recipient": user,
                    "notification_type": notification.notification_type,
                    "priority": notification.priority,
                    "title": notification.title,
                    "message": notification.message,
                    "related_entity_id": notification.related_entity_id,
                    "created_at": notification.created_at,
                },
            }),
        };
        crate::runtime::block_on_scoped(dispatcher.deliver_message(event_id, target, &message))?
    }

    /// Gets unread notifications for a user.
    pub fn unread_for_user(&self, user_id: &str) -> Vec<&Notification> {
        self.notifications
            .iter()
            .filter(|n| n.recipient == user_id && !n.is_read())
            .collect()
    }

    /// Marks a notification as read.
    pub fn mark_as_read(&mut self, notification_id: Uuid) -> bool {
        if let Some(notification) = self
            .notifications
            .iter_mut()
            .find(|n| n.notification_id == notification_id)
        {
            notification.read_at = Some(self.clock.now());
            true
        } else {
            false
        }
    }

    /// Gets all notifications for a user.
    pub fn for_user(&self, user_id: &str) -> Vec<&Notification> {
        self.notifications
            .iter()
            .filter(|n| n.recipient == user_id)
            .collect()
    }

    /// Gets notifications by priority.
    pub fn by_priority(&self, min_priority: NotificationPriority) -> Vec<&Notification> {
        self.notifications
            .iter()
            .filter(|n| n.priority >= min_priority)
            .collect()
    }
}

impl Default for NotificationManager {
    fn default() -> Self {
        Self::new()
    }
}

/// The event id of a notification on a channel: `lgn-` and the first 32 hex
/// digits of a SHA-256 transcript over the two.
fn event_id(notification_id: Uuid, channel: &NotificationChannel) -> ServiceResult<String> {
    let (kind, target) = match channel {
        NotificationChannel::Email => ("email", ""),
        NotificationChannel::Sms => ("sms", ""),
        NotificationChannel::InApp => ("in-app", ""),
        NotificationChannel::Webhook { url } => ("webhook", url.as_str()),
        NotificationChannel::Custom(name) => ("custom", name.as_str()),
    };
    let mut t = legalis_crypto::hash::Transcript::new(NOTIFICATION_ID)?;
    t.append("notification", notification_id.as_bytes())
        .append("channel-kind", kind.as_bytes())
        .append("channel-target", target.as_bytes());
    let hex = t.finalize_sha256()?.to_hex();
    Ok(format!("lgn-{}", &hex[..32]))
}
