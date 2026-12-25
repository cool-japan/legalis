//! Webhook notifications for audit events.
//!
//! [`WebhookNotifier`] sends a JSON [`WebhookPayload`] by `POST` to every
//! configured endpoint when an audit record is created (feature `net`).
//!
//! # Wire format
//!
//! Every request carries `Legalis-Event-Id` and `Idempotency-Key` (the
//! payload's `webhook_id`, the same on every attempt). With
//! [`WebhookConfig::with_secret`] it also carries `Legalis-Signature`, an
//! HMAC-SHA256 over the time, the event id and the body; receivers check it
//! with `legalis_net::webhook::verify`. A secret shorter than 16 bytes is an
//! error: the event is then not sent at all, rather than sent unsigned.
//! Endpoints given as `http://` receive the records unencrypted.
//!
//! # Retries
//!
//! [`WebhookConfig::max_retries`] is the number of attempts. A lost
//! connection, a timeout, HTTP 408, 425, 429 and every 5xx answer are
//! retried after `retry_delay_secs`, doubled each time (at most an hour).
//! Other answers (a 4xx, a redirect) and TLS failures are final. An attempt
//! whose answer was lost may have been processed, so an endpoint can see an
//! event twice and must de-duplicate by the event id.

#[cfg(feature = "net")]
pub(crate) mod client;

use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::mpsc;

/// Webhook configuration. `Debug` output hides the secret and the secret
/// parts of the URL.
#[derive(Clone, Serialize, Deserialize)]
pub struct WebhookConfig {
    /// Webhook endpoint URL
    pub url: String,
    /// Secret for HMAC signature (optional; at least 16 bytes)
    pub secret: Option<String>,
    /// Timeout for webhook requests (seconds)
    pub timeout_secs: u64,
    /// Attempts in all (0 counts as 1)
    pub max_retries: u32,
    /// Delay before the second attempt (seconds); doubled for each further one
    pub retry_delay_secs: u64,
    /// Event filters: names of record event types (`HumanOverride`) or
    /// `audit.record.created` for all of them (if empty, all events are sent)
    pub event_filters: Vec<String>,
}

impl std::fmt::Debug for WebhookConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookConfig")
            .field("url", &redact(&self.url))
            .field("secret", &self.secret.as_ref().map(|_| "REDACTED"))
            .field("timeout_secs", &self.timeout_secs)
            .field("max_retries", &self.max_retries)
            .field("retry_delay_secs", &self.retry_delay_secs)
            .field("event_filters", &self.event_filters)
            .finish()
    }
}

impl WebhookConfig {
    /// Creates a new webhook configuration.
    pub fn new(url: String) -> Self {
        Self {
            url,
            secret: None,
            timeout_secs: 10,
            max_retries: 3,
            retry_delay_secs: 5,
            event_filters: Vec::new(),
        }
    }

    /// Sets the webhook secret.
    pub fn with_secret(mut self, secret: String) -> Self {
        self.secret = Some(secret);
        self
    }

    /// Sets the timeout.
    pub fn with_timeout(mut self, timeout_secs: u64) -> Self {
        self.timeout_secs = timeout_secs;
        self
    }

    /// Sets the maximum retries.
    pub fn with_max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// Adds an event filter.
    pub fn with_event_filter(mut self, filter: String) -> Self {
        self.event_filters.push(filter);
        self
    }

    /// Checks if an event should be sent based on filters.
    pub fn should_send(&self, event_type: &str) -> bool {
        if self.event_filters.is_empty() {
            return true;
        }
        self.event_filters.iter().any(|f| f == event_type)
    }
}

/// Webhook payload for audit events.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookPayload {
    /// Event type
    pub event: String,
    /// Timestamp of the webhook
    pub timestamp: DateTime<Utc>,
    /// Audit record
    pub record: AuditRecord,
    /// Additional metadata
    pub metadata: WebhookMetadata,
}

/// Webhook metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookMetadata {
    /// Webhook ID
    pub webhook_id: String,
    /// Source system
    pub source: String,
    /// Delivery attempt number
    pub attempt: u32,
}

/// Webhook delivery result.
#[derive(Debug, Clone)]
pub struct WebhookDeliveryResult {
    /// Whether delivery was successful
    pub success: bool,
    /// HTTP status code
    pub status_code: Option<u16>,
    /// Response body
    pub response_body: Option<String>,
    /// Error message if failed
    pub error: Option<String>,
    /// Number of attempts made
    pub attempts: u32,
}

/// Webhook notifier.
///
/// [`WebhookNotifier::notify`] queues a record and returns; a background
/// task delivers it to every matching endpoint (endpoints in parallel).
/// What became of each delivery is kept in [`WebhookNotifier::outcomes`];
/// [`WebhookNotifier::flush`] waits until the queue is empty.
/// [`WebhookNotifier::deliver`] delivers one record and returns the outcomes
/// directly.
///
/// See the module documentation for the wire format and the retry rules.
pub struct WebhookNotifier {
    configs: Vec<WebhookConfig>,
    sender: mpsc::Sender<(WebhookTask, Open)>,
    shared: Arc<Shared>,
}

/// The outcome of delivering one event to one endpoint.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WebhookOutcome {
    /// The endpoint, without credentials and secret query parameters.
    pub endpoint: String,
    /// The audit record the event is about.
    pub record_id: uuid::Uuid,
    /// The event id (`webhook_id` of the payload), the same on every
    /// attempt.
    pub webhook_id: String,
    /// What happened.
    pub result: WebhookDeliveryResult,
}

struct WebhookTask {
    payload: WebhookPayload,
    configs: Vec<WebhookConfig>,
}

/// Most outcomes kept for [`WebhookNotifier::outcomes`].
pub const MAX_KEPT_OUTCOMES: usize = 1024;

struct Shared {
    outcomes: Mutex<VecDeque<WebhookOutcome>>,
    /// Records queued or in delivery (in a mutex because a tokio channel is
    /// not unwind safe by itself).
    open: Mutex<tokio::sync::watch::Sender<usize>>,
    #[cfg(feature = "net")]
    http: crate::net_export::HttpSettings,
}

impl Shared {
    fn count(&self, change: impl FnOnce(&mut usize)) {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send_modify(change);
    }

    fn keep(&self, outcomes: &[WebhookOutcome]) {
        let mut kept = self.outcomes.lock().unwrap_or_else(PoisonError::into_inner);
        kept.extend(outcomes.iter().cloned());
        let excess = kept.len().saturating_sub(MAX_KEPT_OUTCOMES);
        kept.drain(..excess);
    }
}

/// Counts a record as open until it is dropped, so that a cancelled or
/// panicked delivery cannot leave [`WebhookNotifier::flush`] waiting.
struct Open(Arc<Shared>);

impl Open {
    fn new(shared: &Arc<Shared>) -> Self {
        shared.count(|n| *n += 1);
        Self(Arc::clone(shared))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.0.count(|n| *n = n.saturating_sub(1));
    }
}

impl WebhookNotifier {
    /// Creates a new webhook notifier. Must be called inside a Tokio
    /// runtime, on which the background task runs.
    pub fn new(configs: Vec<WebhookConfig>) -> Self {
        Self::start(
            configs,
            Shared {
                outcomes: Mutex::default(),
                open: Mutex::new(tokio::sync::watch::Sender::new(0)),
                #[cfg(feature = "net")]
                http: crate::net_export::HttpSettings::default(),
            },
        )
    }

    /// [`WebhookNotifier::new`] with `options` for the HTTP client (trust
    /// roots, proxies, client identity).
    #[cfg(feature = "net")]
    pub fn with_http_options(
        configs: Vec<WebhookConfig>,
        options: legalis_net::HttpClientOptions,
    ) -> Self {
        let mut http = crate::net_export::HttpSettings::default();
        http.set_options(options);
        Self::start(
            configs,
            Shared {
                outcomes: Mutex::default(),
                open: Mutex::new(tokio::sync::watch::Sender::new(0)),
                http,
            },
        )
    }

    fn start(configs: Vec<WebhookConfig>, shared: Shared) -> Self {
        let (sender, mut receiver) = mpsc::channel::<(WebhookTask, Open)>(100);
        let shared = Arc::new(shared);
        let worker = Arc::clone(&shared);
        tokio::spawn(async move {
            while let Some((task, open)) = receiver.recv().await {
                let outcomes = deliver_all(&worker, task).await;
                worker.keep(&outcomes);
                drop(open);
            }
        });
        Self {
            configs,
            sender,
            shared,
        }
    }

    /// The task for `record`, or `None` when no endpoint wants it.
    fn task(&self, record: AuditRecord) -> Option<WebhookTask> {
        let event_type = format!("{:?}", record.event_type);
        // Every record is an `audit.record.created` event as well, the name
        // that WebhookEventType documents.
        let configs: Vec<WebhookConfig> = self
            .configs
            .iter()
            .filter(|c| {
                c.should_send(&event_type)
                    || c.should_send(WebhookEventType::AuditRecordCreated.as_str())
            })
            .cloned()
            .collect();
        if configs.is_empty() {
            return None;
        }
        Some(WebhookTask {
            payload: WebhookPayload {
                event: event_type,
                timestamp: Utc::now(),
                record,
                metadata: WebhookMetadata {
                    webhook_id: uuid::Uuid::new_v4().to_string(),
                    source: "legalis-audit".to_string(),
                    attempt: 1,
                },
            },
            configs,
        })
    }

    /// Queues a notification about a new audit record for every endpoint
    /// whose filters match. `Ok(())` means queued, not delivered: see
    /// [`WebhookNotifier::outcomes`].
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when the background task is gone (its
    /// runtime was shut down).
    pub async fn notify(&self, record: AuditRecord) -> AuditResult<()> {
        let Some(task) = self.task(record) else {
            return Ok(());
        };
        self.sender
            .send((task, Open::new(&self.shared)))
            .await
            .map_err(|_| AuditError::StorageError("Webhook channel closed".to_string()))
    }

    /// Delivers a notification about `record` now and returns the outcome
    /// for every endpoint whose filters match (also kept in
    /// [`WebhookNotifier::outcomes`]).
    pub async fn deliver(&self, record: AuditRecord) -> Vec<WebhookOutcome> {
        let Some(task) = self.task(record) else {
            return Vec::new();
        };
        let outcomes = deliver_all(&self.shared, task).await;
        self.shared.keep(&outcomes);
        outcomes
    }

    /// The outcomes of finished deliveries, oldest first (the last
    /// [`MAX_KEPT_OUTCOMES`]).
    pub fn outcomes(&self) -> Vec<WebhookOutcome> {
        self.shared
            .outcomes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Waits until every queued notification was delivered or given up.
    pub async fn flush(&self) {
        let mut open = self
            .shared
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .subscribe();
        // The sender lives in `self.shared`, so this cannot fail.
        let _ = open.wait_for(|n| *n == 0).await;
    }

    /// Returns the number of configured webhooks.
    pub fn webhook_count(&self) -> usize {
        self.configs.len()
    }
}

async fn deliver_all(shared: &Arc<Shared>, task: WebhookTask) -> Vec<WebhookOutcome> {
    let mut running = tokio::task::JoinSet::new();
    let mut endpoints = Vec::new();
    for (n, config) in task.configs.into_iter().enumerate() {
        endpoints.push(WebhookOutcome {
            endpoint: redact(&config.url),
            record_id: task.payload.record.id,
            webhook_id: task.payload.metadata.webhook_id.clone(),
            result: failed(0, "the delivery task was stopped"),
        });
        let (shared, payload) = (Arc::clone(shared), task.payload.clone());
        running.spawn(async move { (n, deliver_one(&shared, payload, &config).await) });
    }
    while let Some(joined) = running.join_next().await {
        if let Ok((n, result)) = joined
            && let Some(outcome) = endpoints.get_mut(n)
        {
            outcome.result = result;
        }
    }
    for outcome in &endpoints {
        let WebhookDeliveryResult {
            success,
            attempts,
            error,
            ..
        } = &outcome.result;
        if *success {
            tracing::info!(endpoint = %outcome.endpoint, attempts, "webhook delivered");
        } else {
            tracing::error!(endpoint = %outcome.endpoint, attempts, ?error, "webhook not delivered");
        }
    }
    endpoints
}

fn failed(attempts: u32, error: impl std::fmt::Display) -> WebhookDeliveryResult {
    WebhookDeliveryResult {
        success: false,
        status_code: None,
        response_body: None,
        error: Some(error.to_string()),
        attempts,
    }
}

#[cfg(not(feature = "net"))]
async fn deliver_one(_: &Shared, _: WebhookPayload, _: &WebhookConfig) -> WebhookDeliveryResult {
    failed(
        0,
        AuditError::unsupported("webhook delivery (build with the feature `net`)"),
    )
}

#[cfg(feature = "net")]
use client::deliver_one;

fn redact(url: &str) -> String {
    #[cfg(feature = "net")]
    {
        legalis_net::redact::redact_url(url)
    }
    #[cfg(not(feature = "net"))]
    {
        crate::delivery::url_origin_text(url)
    }
}

/// Webhook event types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookEventType {
    /// New audit record created
    AuditRecordCreated,
    /// Integrity verification failed
    IntegrityViolation,
    /// Retention policy applied
    RetentionPolicyApplied,
    /// Data subject access request
    DataSubjectAccessRequest,
}

impl WebhookEventType {
    /// Returns the string representation of the event type.
    pub fn as_str(&self) -> &str {
        match self {
            Self::AuditRecordCreated => "audit.record.created",
            Self::IntegrityViolation => "audit.integrity.violation",
            Self::RetentionPolicyApplied => "audit.retention.applied",
            Self::DataSubjectAccessRequest => "audit.dsar.received",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_webhook_config() {
        let config = WebhookConfig::new("https://example.com/webhook".to_string())
            .with_secret("secret123".to_string())
            .with_timeout(30)
            .with_max_retries(5)
            .with_event_filter("audit.record.created".to_string());

        assert_eq!(config.url, "https://example.com/webhook");
        assert_eq!(config.secret, Some("secret123".to_string()));
        assert_eq!(config.timeout_secs, 30);
        assert_eq!(config.max_retries, 5);
        assert!(config.should_send("audit.record.created"));
        assert!(!config.should_send("other.event"));
    }

    #[test]
    fn test_webhook_event_filter() {
        let config = WebhookConfig::new("https://example.com/webhook".to_string());

        // No filters means all events should be sent
        assert!(config.should_send("any.event"));

        let config_with_filter = config.with_event_filter("specific.event".to_string());
        assert!(config_with_filter.should_send("specific.event"));
        assert!(!config_with_filter.should_send("other.event"));
    }

    #[test]
    fn test_webhook_event_types() {
        assert_eq!(
            WebhookEventType::AuditRecordCreated.as_str(),
            "audit.record.created"
        );
        assert_eq!(
            WebhookEventType::IntegrityViolation.as_str(),
            "audit.integrity.violation"
        );
        assert_eq!(
            WebhookEventType::RetentionPolicyApplied.as_str(),
            "audit.retention.applied"
        );
        assert_eq!(
            WebhookEventType::DataSubjectAccessRequest.as_str(),
            "audit.dsar.received"
        );
    }
}
