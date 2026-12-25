//! Notifications for anomalies and alerts via Slack and Microsoft Teams.
//!
//! [`NotificationSender`] posts notifications about detected anomalies to
//! Slack incoming webhooks and Microsoft Teams Workflows webhooks (feature
//! `net`) and reports success only when the service accepted the message.

use crate::{AuditResult, analysis};
use serde::{Deserialize, Serialize};
#[cfg(feature = "net")]
use serde_json::json;
use std::collections::HashMap;

/// Notification severity level.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

/// Notification destination. `Debug` output shows only the origin of the
/// webhook URLs, whose paths are secrets.
#[derive(Clone, Serialize, Deserialize)]
pub enum NotificationDestination {
    /// Slack webhook
    Slack {
        webhook_url: String,
        channel: Option<String>,
        username: Option<String>,
        icon_emoji: Option<String>,
    },
    /// Microsoft Teams webhook
    Teams { webhook_url: String },
}

impl std::fmt::Debug for NotificationDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::delivery::url_origin_text;
        match self {
            Self::Slack {
                webhook_url,
                channel,
                username,
                icon_emoji,
            } => f
                .debug_struct("Slack")
                .field("webhook_url", &url_origin_text(webhook_url))
                .field("channel", channel)
                .field("username", username)
                .field("icon_emoji", icon_emoji)
                .finish(),
            Self::Teams { webhook_url } => f
                .debug_struct("Teams")
                .field("webhook_url", &url_origin_text(webhook_url))
                .finish(),
        }
    }
}

/// Notification configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationConfig {
    /// Destination for notifications
    pub destination: NotificationDestination,
    /// Minimum severity to trigger notification
    pub min_severity: Severity,
    /// Whether to include detailed information
    pub include_details: bool,
    /// Custom metadata
    pub metadata: HashMap<String, String>,
}

impl NotificationConfig {
    /// Creates a new notification configuration.
    pub fn new(destination: NotificationDestination) -> Self {
        Self {
            destination,
            min_severity: Severity::Medium,
            include_details: true,
            metadata: HashMap::new(),
        }
    }

    /// Sets the minimum severity level.
    pub fn with_min_severity(mut self, severity: Severity) -> Self {
        self.min_severity = severity;
        self
    }

    /// Sets whether to include detailed information.
    pub fn with_details(mut self, include: bool) -> Self {
        self.include_details = include;
        self
    }
}

/// Anomaly notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnomalyNotification {
    /// Notification title
    pub title: String,
    /// Description
    pub description: String,
    /// Severity level
    pub severity: Severity,
    /// Anomaly type
    pub anomaly_type: String,
    /// Affected records count
    pub affected_count: usize,
    /// Timestamp
    pub timestamp: String,
    /// Additional fields
    pub fields: HashMap<String, String>,
}

impl AnomalyNotification {
    /// Creates a new anomaly notification.
    pub fn new(
        title: String,
        description: String,
        severity: Severity,
        anomaly_type: String,
    ) -> Self {
        Self {
            title,
            description,
            severity,
            anomaly_type,
            affected_count: 0,
            timestamp: chrono::Utc::now().to_rfc3339(),
            fields: HashMap::new(),
        }
    }

    /// Sets the affected records count.
    pub fn with_affected_count(mut self, count: usize) -> Self {
        self.affected_count = count;
        self
    }

    /// Adds a custom field.
    pub fn add_field(mut self, key: String, value: String) -> Self {
        self.fields.insert(key, value);
        self
    }

    /// Creates a notification from a volume anomaly.
    pub fn from_volume_anomaly(anomaly: &analysis::VolumeAnomaly) -> Self {
        let ratio = anomaly.count as f64 / anomaly.expected.max(1) as f64;
        let severity = if ratio > 5.0 {
            Severity::Critical
        } else if ratio > 3.0 {
            Severity::High
        } else if ratio > 2.0 {
            Severity::Medium
        } else {
            Severity::Low
        };

        Self::new(
            "Volume Anomaly Detected".to_string(),
            format!(
                "Unusual volume spike detected between {} and {}",
                anomaly.start.format("%Y-%m-%d"),
                anomaly.end.format("%Y-%m-%d")
            ),
            severity,
            "VolumeAnomaly".to_string(),
        )
        .with_affected_count(anomaly.count)
        .add_field(
            "Start".to_string(),
            anomaly.start.format("%Y-%m-%d %H:%M").to_string(),
        )
        .add_field(
            "End".to_string(),
            anomaly.end.format("%Y-%m-%d %H:%M").to_string(),
        )
        .add_field("Count".to_string(), anomaly.count.to_string())
        .add_field("Expected".to_string(), anomaly.expected.to_string())
        .add_field("Ratio".to_string(), format!("{:.2}x", ratio))
    }

    /// Creates a notification from an override anomaly.
    pub fn from_override_anomaly(anomaly: &analysis::OverrideAnomaly) -> Self {
        let severity = if anomaly.override_rate > 0.5 {
            Severity::Critical
        } else if anomaly.override_rate > 0.3 {
            Severity::High
        } else if anomaly.override_rate > 0.2 {
            Severity::Medium
        } else {
            Severity::Low
        };

        Self::new(
            "Override Anomaly Detected".to_string(),
            format!(
                "High override rate detected for statute {}",
                anomaly.statute_id
            ),
            severity,
            "OverrideAnomaly".to_string(),
        )
        .with_affected_count(anomaly.overridden_count)
        .add_field("Statute".to_string(), anomaly.statute_id.clone())
        .add_field(
            "Total Decisions".to_string(),
            anomaly.total_decisions.to_string(),
        )
        .add_field(
            "Overrides".to_string(),
            anomaly.overridden_count.to_string(),
        )
        .add_field(
            "Override Rate".to_string(),
            format!("{:.1}%", anomaly.override_rate * 100.0),
        )
    }
}

/// Notification service for sending alerts.
pub struct NotificationService;

impl NotificationService {
    /// Sends a notification with [`NotificationSender::new`].
    ///
    /// # Errors
    ///
    /// See [`NotificationSender::send`].
    pub fn send(
        notification: &AnomalyNotification,
        config: &NotificationConfig,
    ) -> AuditResult<NotificationResult> {
        NotificationSender::new().send(notification, config)
    }

    /// Sends multiple notifications for a batch of anomalies, one after the
    /// other.
    pub fn send_batch(
        notifications: &[AnomalyNotification],
        config: &NotificationConfig,
    ) -> Vec<AuditResult<NotificationResult>> {
        let sender = NotificationSender::new();
        notifications
            .iter()
            .map(|n| sender.send(n, config))
            .collect()
    }
}

/// Sends notifications over HTTPS (feature `net`).
///
/// A notification counts as sent only after the service accepted it: Slack
/// answers `ok`, Teams with a success status. Each send is one attempt.
#[derive(Debug, Clone, Default)]
pub struct NotificationSender {
    #[cfg(feature = "net")]
    deliverer: crate::delivery::ReportDeliverer,
}

impl NotificationSender {
    /// A sender with the public TLS roots and the proxy settings of the
    /// environment.
    pub fn new() -> Self {
        Self::default()
    }

    /// Uses `options` for the HTTP client (trust roots, proxies, client
    /// identity).
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_http_options(mut self, options: legalis_net::HttpClientOptions) -> Self {
        self.deliverer = self.deliverer.with_http_options(options);
        self
    }

    /// The limit of one request.
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.deliverer = self.deliverer.with_attempt_timeout(timeout);
        self
    }

    /// Sends a notification, blocking the calling thread (also inside a
    /// Tokio runtime). A notification below the configured severity is not
    /// sent; the result then has `skipped` set.
    ///
    /// # Errors
    ///
    /// A not-configured error without a webhook URL;
    /// [`crate::AuditError::ExportError`] when the service refused the
    /// message; an outcome-unknown error when it may or may not have been
    /// posted. Messages name only the origin of the URL, whose path is a
    /// secret.
    pub fn send(
        &self,
        notification: &AnomalyNotification,
        config: &NotificationConfig,
    ) -> AuditResult<NotificationResult> {
        if level(&notification.severity) < level(&config.min_severity) {
            return Ok(NotificationResult {
                success: true,
                skipped: true,
                reason: Some("Below minimum severity threshold".to_string()),
                message_id: None,
            });
        }
        self.post(&config.destination, notification, config.include_details)?;
        Ok(NotificationResult {
            success: true,
            skipped: false,
            reason: None,
            message_id: None,
        })
    }

    #[cfg(feature = "net")]
    fn post(
        &self,
        destination: &NotificationDestination,
        notification: &AnomalyNotification,
        details: bool,
    ) -> AuditResult<()> {
        use crate::delivery::channels::{post_slack, post_teams};
        crate::net_export::block_on(|| async {
            match destination {
                NotificationDestination::Slack {
                    webhook_url,
                    channel,
                    username,
                    icon_emoji,
                } => {
                    let mut message = slack_message(notification, details);
                    for (name, value) in [
                        ("channel", channel),
                        ("username", username),
                        ("icon_emoji", icon_emoji),
                    ] {
                        if let Some(value) = value {
                            message[name] = json!(value);
                        }
                    }
                    post_slack(&self.deliverer, webhook_url, &message).await
                }
                NotificationDestination::Teams { webhook_url } => {
                    let message = teams_message(notification, details);
                    post_teams(&self.deliverer, webhook_url, &message)
                        .await
                        .map(|_| ())
                }
            }
            .map_err(crate::delivery::client::Failure::into_error)
        })
    }

    #[cfg(not(feature = "net"))]
    fn post(
        &self,
        _: &NotificationDestination,
        _: &AnomalyNotification,
        _: bool,
    ) -> AuditResult<()> {
        Err(crate::AuditError::unsupported(
            "notifications (build with the feature `net`)",
        ))
    }
}

fn level(severity: &Severity) -> u8 {
    match severity {
        Severity::Low => 1,
        Severity::Medium => 2,
        Severity::High => 3,
        Severity::Critical => 4,
    }
}

/// Name and value of every detail, in a fixed order.
#[cfg(feature = "net")]
fn details_of(notification: &AnomalyNotification) -> Vec<(&str, String)> {
    let mut extra: Vec<(&str, String)> = notification
        .fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    extra.sort();
    let mut out = vec![
        ("Anomaly Type", notification.anomaly_type.clone()),
        ("Affected Records", notification.affected_count.to_string()),
        ("Detected", notification.timestamp.clone()),
    ];
    out.append(&mut extra);
    out
}

/// The Slack message (without the overrides of the destination).
#[cfg(feature = "net")]
pub(crate) fn slack_message(
    notification: &AnomalyNotification,
    details: bool,
) -> serde_json::Value {
    use crate::delivery::channels::slack_escape;
    let color = match notification.severity {
        Severity::Low => "#36a64f",      // green
        Severity::Medium => "#ff9900",   // orange
        Severity::High => "#ff6600",     // dark orange
        Severity::Critical => "#ff0000", // red
    };
    let fields: Vec<serde_json::Value> = if details {
        details_of(notification)
            .into_iter()
            .map(|(name, value)| {
                json!({
                    "title": slack_escape(name),
                    "value": slack_escape(&value),
                    "short": true
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    json!({
        "attachments": [{
            "fallback": slack_escape(&notification.title),
            "color": color,
            "title": slack_escape(&notification.title),
            "text": slack_escape(&notification.description),
            "fields": fields,
            "footer": "Legalis Audit System",
        }]
    })
}

/// The Teams message: an Adaptive Card (the MessageCard format of 0.1.6
/// belonged to the retired Office 365 connectors).
#[cfg(feature = "net")]
pub(crate) fn teams_message(
    notification: &AnomalyNotification,
    details: bool,
) -> serde_json::Value {
    let color = match notification.severity {
        Severity::Low => "Good",
        Severity::Medium => "Warning",
        Severity::High | Severity::Critical => "Attention",
    };
    let mut blocks = vec![
        json!({
            "type": "TextBlock",
            "text": &notification.title,
            "weight": "Bolder",
            "color": color,
            "wrap": true
        }),
        json!({ "type": "TextBlock", "text": &notification.description, "wrap": true }),
    ];
    if details {
        let facts: Vec<serde_json::Value> = details_of(notification)
            .into_iter()
            .map(|(title, value)| json!({ "title": title, "value": value }))
            .collect();
        blocks.push(json!({ "type": "FactSet", "facts": facts }));
    }
    crate::delivery::channels::adaptive_card(blocks)
}

/// Result of sending a notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationResult {
    /// Whether the notification was sent successfully
    pub success: bool,
    /// Whether the notification was skipped
    pub skipped: bool,
    /// Reason for failure or skip
    pub reason: Option<String>,
    /// Message ID; `None` for Slack and Teams, whose webhooks return none
    pub message_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_notification_config() {
        let config = NotificationConfig::new(NotificationDestination::Slack {
            webhook_url: "https://hooks.slack.com/services/XXX".to_string(),
            channel: Some("#audit".to_string()),
            username: None,
            icon_emoji: None,
        })
        .with_min_severity(Severity::High)
        .with_details(false);

        assert_eq!(config.min_severity, Severity::High);
        assert!(!config.include_details);
    }

    #[test]
    fn test_anomaly_notification() {
        let notification = AnomalyNotification::new(
            "Test Anomaly".to_string(),
            "Test description".to_string(),
            Severity::High,
            "TestAnomaly".to_string(),
        )
        .with_affected_count(10)
        .add_field("key".to_string(), "value".to_string());

        assert_eq!(notification.title, "Test Anomaly");
        assert_eq!(notification.affected_count, 10);
        assert!(notification.fields.contains_key("key"));
    }

    #[test]
    fn test_volume_anomaly_notification() {
        use chrono::Utc;
        // Set count/expected ratio > 5.0 to trigger Critical severity (110/20 = 5.5)
        let anomaly = analysis::VolumeAnomaly {
            start: Utc::now(),
            end: Utc::now(),
            count: 110,
            expected: 20,
            severity: 5.5,
        };

        let notification = AnomalyNotification::from_volume_anomaly(&anomaly);
        assert_eq!(notification.severity, Severity::Critical);
        assert_eq!(notification.affected_count, 110);
    }

    #[test]
    fn test_override_anomaly_notification() {
        let anomaly = analysis::OverrideAnomaly {
            statute_id: "statute-1".to_string(),
            total_decisions: 100,
            overridden_count: 40,
            override_rate: 0.4,
        };

        let notification = AnomalyNotification::from_override_anomaly(&anomaly);
        assert_eq!(notification.severity, Severity::High);
        assert_eq!(notification.affected_count, 40);
    }

    #[test]
    fn test_severity_filtering() {
        let notification = AnomalyNotification::new(
            "Test".to_string(),
            "Description".to_string(),
            Severity::Low,
            "Test".to_string(),
        );

        let config = NotificationConfig::new(NotificationDestination::Slack {
            webhook_url: "https://hooks.slack.com/test".to_string(),
            channel: None,
            username: None,
            icon_emoji: None,
        })
        .with_min_severity(Severity::High);

        let result = NotificationService::send(&notification, &config).unwrap();
        assert!(result.success);
        assert!(result.skipped);
        assert!(result.reason.is_some());
    }

    #[cfg(feature = "net")]
    mod net {
        use super::*;
        use legalis_net::test_util::{MockHttpServer, MockResponse};

        type TestResult = Result<(), Box<dyn std::error::Error>>;

        fn notification() -> AnomalyNotification {
            AnomalyNotification::new(
                "Volume <!channel>".into(),
                "a & b".into(),
                Severity::High,
                "VolumeAnomaly".into(),
            )
            .with_affected_count(7)
            .add_field("Ratio".into(), "5x".into())
        }

        fn sender(server: &MockHttpServer) -> NotificationSender {
            NotificationSender::new()
                .with_http_options(server.client_options())
                .with_attempt_timeout(std::time::Duration::from_secs(5))
        }

        fn slack(url: String) -> NotificationConfig {
            NotificationConfig::new(NotificationDestination::Slack {
                webhook_url: url,
                channel: Some("#audit".into()),
                username: None,
                icon_emoji: Some(":warning:".into()),
            })
        }

        #[test]
        fn slack_messages_are_posted_and_need_the_ok() -> TestResult {
            let server = MockHttpServer::start_tls()?;
            server
                .on("POST", "/services/T0/B0/secretsecret")
                .respond_sequence([
                    MockResponse::text(200, "ok"),
                    MockResponse::text(200, "<html>"),
                    MockResponse::text(404, "no_service"),
                    MockResponse::reset(),
                ]);
            let config = slack(server.url("/services/T0/B0/secretsecret"));
            let s = sender(&server);
            let sent = s.send(&notification(), &config)?;
            assert!(sent.success && !sent.skipped && sent.message_id.is_none());
            let body: serde_json::Value = server.requests()[0].json()?;
            assert_eq!(body["channel"], "#audit");
            assert_eq!(body["icon_emoji"], ":warning:");
            assert!(body.get("username").is_none());
            let attachment = &body["attachments"][0];
            assert_eq!(attachment["title"], "Volume &lt;!channel&gt;");
            assert_eq!(attachment["fields"][1]["value"], "7");
            assert_eq!(attachment["fields"][3]["title"], "Ratio");
            for unknown in [false, false, true] {
                let err = s.send(&notification(), &config).err().ok_or("accepted")?;
                assert_eq!(err.is_outcome_unknown(), unknown, "{err}");
                assert!(!err.to_string().contains("secretsecret"), "{err}");
            }
            Ok(())
        }

        #[test]
        fn teams_messages_are_adaptive_cards() -> TestResult {
            let server = MockHttpServer::start_tls()?;
            server.on("POST", "/workflows/x").respond_sequence([
                MockResponse::new(202),
                MockResponse::text(200, "Webhook message delivery failed with error"),
                MockResponse::text(400, "bad"),
            ]);
            let config = NotificationConfig::new(NotificationDestination::Teams {
                webhook_url: server.url("/workflows/x"),
            })
            .with_details(false);
            let s = sender(&server);
            assert!(s.send(&notification(), &config)?.success);
            let body: serde_json::Value = server.requests()[0].json()?;
            let card = &body["attachments"][0]["content"];
            assert_eq!(card["type"], "AdaptiveCard");
            assert_eq!(card["body"][0]["text"], "Volume <!channel>");
            assert_eq!(card["body"].as_array().map(Vec::len), Some(2));
            assert!(s.send(&notification(), &config).is_err());
            assert!(s.send(&notification(), &config).is_err());
            Ok(())
        }

        #[test]
        fn a_missing_url_is_not_configured() {
            assert!(
                NotificationService::send(&notification(), &slack(String::new()))
                    .is_err_and(|e| e.is_not_configured())
            );
        }
    }
}
