//! Delivery of alerts to their channels.

use super::{Alert, AlertChannel, AlertSeverity};
use crate::{AuditError, AuditResult};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

type Sink = Arc<dyn Fn(&Alert) -> AuditResult<()> + Send + Sync>;

/// The SMTP submission server for [`AlertChannel::Email`].
#[derive(Clone)]
#[non_exhaustive]
pub struct AlertEmailSettings {
    /// Host name of the server.
    pub server: String,
    /// Port: 465 for TLS from the start; on any other port STARTTLS is
    /// required.
    pub port: u16,
    /// Sender address.
    pub from: String,
    /// User name and password.
    pub credentials: Option<(String, String)>,
}

impl std::fmt::Debug for AlertEmailSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlertEmailSettings")
            .field("server", &self.server)
            .field("port", &self.port)
            .field("from", &self.from)
            .field("user", &self.credentials.as_ref().map(|(user, _)| user))
            .finish_non_exhaustive()
    }
}

impl AlertEmailSettings {
    /// Settings without credentials.
    pub fn new(server: impl Into<String>, port: u16, from: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            port,
            from: from.into(),
            credentials: None,
        }
    }

    /// Authenticates with `user` and `password`.
    #[must_use]
    pub fn with_credentials(
        mut self,
        user: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.credentials = Some((user.into(), password.into()));
        self
    }
}

/// The outcome of one alert on one channel.
#[derive(Debug)]
#[non_exhaustive]
pub struct AlertDelivery {
    /// The channel.
    pub channel: AlertChannel,
    /// Attempts made (0 when something was not configured).
    pub attempts: u32,
    /// `Ok` only when the receiving service accepted the alert.
    pub result: AuditResult<()>,
}

/// An alert and what became of it
/// ([`super::AlertManager::evaluate_and_dispatch`]).
#[derive(Debug)]
#[non_exhaustive]
#[must_use = "deliveries can fail"]
pub struct AlertReport {
    /// The alert.
    pub alert: Alert,
    /// One entry per channel.
    pub deliveries: Vec<AlertDelivery>,
}

impl AlertReport {
    /// Whether every channel accepted the alert.
    pub fn is_delivered(&self) -> bool {
        self.deliveries.iter().all(|d| d.result.is_ok())
    }
}

/// Delivers alerts to [`AlertChannel`]s:
///
/// - `Log`: a `tracing` event.
/// - `Slack(url)`: a message to an incoming webhook, which must answer `ok`.
/// - `Webhook(url)`: a `POST` of `{"event":"audit.alert","alert":{...}}` with
///   the alert's id as `Legalis-Event-Id` and `Idempotency-Key`, signed with
///   the secret of [`AlertDispatcher::with_webhook_secret`] when there is one
///   (see [`crate::webhook`] for the format).
/// - `Email(address)`: a text message through the server of
///   [`AlertDispatcher::with_email`]; a not-configured error without one.
/// - `Custom(name)`: the function registered with
///   [`AlertDispatcher::with_custom_channel`]; a not-configured error
///   without one.
///
/// Slack, webhook and email need the feature `net`. A failure after which
/// nothing can have been delivered is retried
/// ([`AlertDispatcher::with_retry`]); so is every temporary failure of a
/// webhook, whose receiver recognises a repeated alert by its id.
#[derive(Clone)]
pub struct AlertDispatcher {
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    email: Option<AlertEmailSettings>,
    custom: HashMap<String, Sink>,
    attempts: u32,
    retry_delay: Duration,
    #[cfg(feature = "net")]
    webhook_secret: Option<legalis_net::webhook::WebhookSecret>,
    #[cfg(feature = "net")]
    deliverer: crate::delivery::ReportDeliverer,
}

impl std::fmt::Debug for AlertDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlertDispatcher")
            .field("email", &self.email)
            .field("custom", &self.custom.keys())
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

impl Default for AlertDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

/// Why an attempt failed: whether another one may follow, and the error.
type Attempt = Result<(), (bool, AuditError)>;

impl AlertDispatcher {
    /// A dispatcher for the log, Slack and unsigned webhooks: three
    /// attempts, the second after a second and the third after two more.
    pub fn new() -> Self {
        Self {
            email: None,
            custom: HashMap::new(),
            attempts: 3,
            retry_delay: Duration::from_secs(1),
            #[cfg(feature = "net")]
            webhook_secret: None,
            #[cfg(feature = "net")]
            deliverer: crate::delivery::ReportDeliverer::default(),
        }
    }

    /// Sends [`AlertChannel::Email`] alerts through this server.
    #[must_use]
    pub fn with_email(mut self, settings: AlertEmailSettings) -> Self {
        self.email = Some(settings);
        self
    }

    /// Delivers [`AlertChannel::Custom`] alerts for `name` with `sink`. It is
    /// called once per alert.
    #[must_use]
    pub fn with_custom_channel(
        mut self,
        name: impl Into<String>,
        sink: impl Fn(&Alert) -> AuditResult<()> + Send + Sync + 'static,
    ) -> Self {
        self.custom.insert(name.into(), Arc::new(sink));
        self
    }

    /// The number of attempts per channel (at least 1) and the pause after
    /// the first, doubled each time.
    #[must_use]
    pub fn with_retry(mut self, attempts: u32, delay: Duration) -> Self {
        self.attempts = attempts.max(1);
        self.retry_delay = delay;
        self
    }

    /// Signs webhook requests with `secret`.
    ///
    /// # Errors
    ///
    /// An error for a secret of less than 16 bytes.
    #[cfg(feature = "net")]
    pub fn with_webhook_secret(mut self, secret: &str) -> AuditResult<Self> {
        self.webhook_secret = Some(legalis_net::webhook::WebhookSecret::new(secret)?);
        Ok(self)
    }

    /// Uses `options` for the HTTP client (trust roots, proxies, client
    /// identity).
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_http_options(mut self, options: legalis_net::HttpClientOptions) -> Self {
        self.deliverer = self.deliverer.with_http_options(options);
        self
    }

    /// Uses `options` for the TLS connection to the mail server.
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_smtp_tls_options(mut self, options: legalis_net::TlsOptions) -> Self {
        self.deliverer = self.deliverer.with_smtp_tls_options(options);
        self
    }

    /// The limit of one HTTP request.
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.deliverer = self.deliverer.with_attempt_timeout(timeout);
        self
    }

    /// Delivers `alert` to every channel in turn, blocking the calling
    /// thread (also inside a Tokio runtime), and returns the outcomes in the
    /// order of `channels`.
    pub fn dispatch(&self, alert: &Alert, channels: &[AlertChannel]) -> Vec<AlertDelivery> {
        channels
            .iter()
            .map(|channel| {
                let (attempts, result) = self.deliver(alert, channel);
                if let Err(error) = &result {
                    tracing::error!(alert = %alert.id, ?channel, attempts, %error, "alert not delivered");
                }
                AlertDelivery {
                    channel: channel.clone(),
                    attempts,
                    result,
                }
            })
            .collect()
    }

    fn deliver(&self, alert: &Alert, channel: &AlertChannel) -> (u32, AuditResult<()>) {
        match channel {
            AlertChannel::Log => {
                log(alert);
                (1, Ok(()))
            }
            AlertChannel::Custom(name) => match self.custom.get(name) {
                Some(sink) => (1, sink(alert)),
                None => (
                    0,
                    Err(AuditError::not_configured(format!(
                        "alert channel {name:?} (AlertDispatcher::with_custom_channel)"
                    ))),
                ),
            },
            AlertChannel::Email(_) | AlertChannel::Webhook(_) | AlertChannel::Slack(_) => {
                let mut delay = self.retry_delay;
                let mut attempt = 1;
                loop {
                    match self.attempt(alert, channel) {
                        Ok(()) => return (attempt, Ok(())),
                        Err((true, _)) if attempt < self.attempts => {
                            std::thread::sleep(delay);
                            delay = delay.saturating_mul(2);
                            attempt += 1;
                        }
                        Err((_, e)) if e.is_not_configured() || e.is_unsupported() => {
                            return (attempt - 1, Err(e));
                        }
                        Err((_, e)) => return (attempt, Err(e)),
                    }
                }
            }
        }
    }

    #[cfg(not(feature = "net"))]
    fn attempt(&self, _: &Alert, _: &AlertChannel) -> Attempt {
        Err((
            false,
            AuditError::unsupported("this alert channel (build with the feature `net`)"),
        ))
    }

    #[cfg(feature = "net")]
    fn attempt(&self, alert: &Alert, channel: &AlertChannel) -> Attempt {
        use crate::delivery::client::Failure;
        crate::net_export::block_on(|| async {
            let outcome = match channel {
                AlertChannel::Slack(url) => self.slack(alert, url).await,
                AlertChannel::Webhook(url) => self.webhook(alert, url).await,
                AlertChannel::Email(address) => self.email(alert, address).await,
                AlertChannel::Log | AlertChannel::Custom(_) => Ok(()),
            };
            Ok(outcome.map_err(|f| {
                let retry = matches!(f, Failure::Retry(_));
                (retry, f.into_error())
            }))
        })
        .unwrap_or_else(|e| Err((false, e)))
    }
}

fn level(severity: &AlertSeverity) -> &'static str {
    match severity {
        AlertSeverity::Low => "LOW",
        AlertSeverity::Medium => "MEDIUM",
        AlertSeverity::High => "HIGH",
        AlertSeverity::Critical => "CRITICAL",
    }
}

fn log(alert: &Alert) {
    let (id, title, message) = (alert.id, &alert.title, &alert.message);
    match alert.severity {
        AlertSeverity::Low => tracing::info!(alert = %id, %title, %message, "audit alert"),
        AlertSeverity::Medium => tracing::warn!(alert = %id, %title, %message, "audit alert"),
        AlertSeverity::High | AlertSeverity::Critical => {
            tracing::error!(alert = %id, severity = level(&alert.severity), %title, %message, "audit alert");
        }
    }
}

#[cfg(feature = "net")]
mod net {
    use super::{Alert, AlertDispatcher, level};
    use crate::AuditError;
    use crate::delivery::channels::{
        classify_http, http_client, post_slack, scrub_failure, slack_escape, submit_mail,
    };
    use crate::delivery::client::Failure;
    use crate::webhook::client::post_event;
    use legalis_net::smtp::{Mailbox, Message};
    use serde_json::json;

    fn stop(e: impl Into<AuditError>) -> Failure {
        Failure::Stop(e.into())
    }

    impl AlertDispatcher {
        pub(super) async fn slack(&self, alert: &Alert, url: &str) -> Result<(), Failure> {
            let text = format!(
                "*[{}] {}*\n{}\nTriggered at {}, {} related records, alert {}",
                level(&alert.severity),
                slack_escape(&alert.title),
                slack_escape(&alert.message),
                alert.triggered_at.to_rfc3339(),
                alert.related_records.len(),
                alert.id
            );
            post_slack(&self.deliverer, url, &json!({ "text": text })).await
        }

        pub(super) async fn webhook(&self, alert: &Alert, url: &str) -> Result<(), Failure> {
            if url.trim().is_empty() {
                return Err(stop(AuditError::not_configured("alert webhook URL")));
            }
            let body = serde_json::to_vec(&json!({ "event": "audit.alert", "alert": alert }))
                .map_err(stop)?;
            let client = http_client(&self.deliverer)?;
            post_event(
                &client,
                url,
                self.webhook_secret.as_ref(),
                &alert.id.to_string(),
                body,
            )
            .await
            .map(|_| ())
            .map_err(|e| scrub_failure(classify_http(e, true, "alert webhook"), url))
        }

        pub(super) async fn email(&self, alert: &Alert, address: &str) -> Result<(), Failure> {
            let settings = self.email.as_ref().ok_or_else(|| {
                stop(AuditError::not_configured(
                    "mail server for alerts (AlertDispatcher::with_email)",
                ))
            })?;
            if settings.server.trim().is_empty() {
                return Err(stop(AuditError::not_configured("SMTP server")));
            }
            // Line breaks in a title must not become header lines.
            let subject = crate::net_export::one_line(
                &format!("[{}] {}", level(&alert.severity), alert.title),
                200,
            );
            let records: String = alert
                .related_records
                .iter()
                .map(|id| format!("  {id}\n"))
                .collect();
            let text = format!(
                "{}\n\nSeverity: {}\nTriggered: {}\nAlert: {}\nRelated records:\n{records}",
                alert.message,
                level(&alert.severity),
                alert.triggered_at.to_rfc3339(),
                alert.id,
            );
            let message = Message::builder()
                .from(Mailbox::new(settings.from.as_str()).map_err(stop)?)
                .to(Mailbox::new(address).map_err(stop)?)
                .subject(subject)
                .text(text)
                .build()
                .map_err(stop)?;
            let (user, password) = match &settings.credentials {
                Some((user, password)) => (Some(user.as_str()), Some(password.as_str())),
                None => (None, None),
            };
            // One recipient: a refused one is an error of the submission.
            let report = submit_mail(
                &self.deliverer,
                (&settings.server, settings.port),
                user,
                password,
                &message,
            )
            .await?;
            if report.accepted().is_empty() {
                return Err(stop(AuditError::ExportError(
                    "the mail server accepted no recipient".into(),
                )));
            }
            Ok(())
        }
    }
}

#[cfg(all(test, feature = "net"))]
mod tests {
    use super::super::AlertType;
    use super::*;
    use crate::chain::tests::sample;
    use legalis_net::test_util::smtp::MockSmtpServer;
    use legalis_net::test_util::{MockHttpServer, MockResponse};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn alert() -> Alert {
        Alert {
            id: uuid::Uuid::from_u128(77),
            alert_type: AlertType::SecurityIncident,
            severity: AlertSeverity::Critical,
            title: "Chain <!channel>\nBcc: x@example.com".into(),
            message: "broken & edited".into(),
            triggered_at: sample(0).timestamp,
            related_records: vec![sample(1).id],
            metadata: HashMap::new(),
            acknowledged: false,
        }
    }

    fn dispatcher(server: &MockHttpServer) -> AlertDispatcher {
        AlertDispatcher::new()
            .with_retry(3, Duration::ZERO)
            .with_attempt_timeout(Duration::from_secs(5))
            .with_http_options(server.client_options())
    }

    #[test]
    fn webhook_alerts_are_signed_and_retried_with_one_id() -> TestResult {
        let secret = "0123456789abcdef";
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/alerts")
            .respond_sequence([MockResponse::new(503), MockResponse::ok()]);
        let deliveries = dispatcher(&server)
            .with_webhook_secret(secret)?
            .dispatch(&alert(), &[AlertChannel::Webhook(server.url("/alerts"))]);
        assert!(deliveries[0].result.is_ok(), "{deliveries:?}");
        assert_eq!(deliveries[0].attempts, 2);
        for request in server.requests() {
            let id = alert().id.to_string();
            assert_eq!(request.header("legalis-event-id"), Some(id.as_str()));
            let signature = request.header("legalis-signature").ok_or("signature")?;
            let signed_at = legalis_net::webhook::SignatureHeader::parse(signature)?.timestamp();
            legalis_net::webhook::verify(
                signature,
                &id,
                request.body(),
                &legalis_net::webhook::WebhookSecret::new(secret)?,
                Duration::from_secs(300),
                std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(signed_at),
            )?;
            let body: serde_json::Value = request.json()?;
            assert_eq!(body["event"], "audit.alert");
            assert_eq!(body["alert"]["id"], id);
        }
        assert!(dispatcher(&server).with_webhook_secret("short").is_err());
        Ok(())
    }

    #[test]
    fn slack_alerts_need_the_ok() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/T/B/topsecret").respond_sequence([
            MockResponse::text(200, "ok"),
            MockResponse::text(403, "invalid_token"),
        ]);
        let d = dispatcher(&server);
        let channel = [AlertChannel::Slack(server.url("/T/B/topsecret"))];
        assert!(d.dispatch(&alert(), &channel)[0].result.is_ok());
        let body: serde_json::Value = server.requests()[0].json()?;
        let text = body["text"].as_str().ok_or("text")?;
        assert!(text.contains("&lt;!channel&gt;") && text.contains("CRITICAL"));
        let refused = d.dispatch(&alert(), &channel);
        assert!(refused[0].result.is_err());
        assert!(!format!("{refused:?}").contains("topsecret"));
        assert_eq!(server.request_count(), 2);
        Ok(())
    }

    #[test]
    fn email_alerts_are_submitted() -> TestResult {
        let server = MockSmtpServer::builder().starttls().start()?;
        let settings = AlertEmailSettings::new("127.0.0.1", server.port(), "audit@example.com");
        let d = AlertDispatcher::new()
            .with_retry(1, Duration::ZERO)
            .with_smtp_tls_options(server.tls_options().ok_or("tls")?)
            .with_email(settings);
        let channel = [AlertChannel::Email("officer@example.com".into())];
        let deliveries = d.dispatch(&alert(), &channel);
        assert!(deliveries[0].result.is_ok(), "{deliveries:?}");
        let messages = server.wait_for_messages(1, Duration::from_secs(5))?;
        assert!(messages[0].tls());
        assert_eq!(messages[0].rcpt_to(), ["officer@example.com"]);
        // The line break in the title did not add a header.
        let data = messages[0].data_text();
        assert!(!data.contains("\r\nBcc:"), "{data}");
        assert!(data.contains("CRITICAL"), "{data}");

        let missing = AlertDispatcher::new().dispatch(&alert(), &channel);
        assert_eq!(missing[0].attempts, 0);
        assert!(
            missing[0]
                .result
                .as_ref()
                .is_err_and(|e| e.is_not_configured())
        );
        Ok(())
    }
}
