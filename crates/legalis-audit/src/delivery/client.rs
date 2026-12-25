//! [`ReportDeliverer`]: the configurable delivery client behind
//! [`super::DeliveryService`].

use super::{DeliveryConfig, DeliveryDestination, DeliveryResult};
use crate::{AuditError, AuditResult};
use legalis_crypto::kdf::Argon2idParams;
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
#[cfg(feature = "net")]
use std::sync::Arc;
use std::time::Duration;

/// What one failed attempt means for the next one.
pub(crate) enum Failure {
    /// Nothing was delivered and another attempt may succeed.
    Retry(AuditError),
    /// Do not try again: a permanent failure, a configuration error, or an
    /// attempt whose outcome is unknown.
    Stop(AuditError),
}

impl Failure {
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub(crate) fn into_error(self) -> AuditError {
        match self {
            Failure::Retry(e) | Failure::Stop(e) => e,
        }
    }
}

/// The report as it travels: after compression and encryption.
pub(super) struct Payload {
    pub(super) content: Vec<u8>,
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub(super) file_name: String,
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub(super) content_type: &'static str,
    pub(super) sha256_hex: String,
    /// Event id of a signed webhook delivery, the same on every attempt.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub(super) event_id: Option<String>,
}

/// Delivers report files to the destinations of [`DeliveryConfig`].
///
/// Every destination does real I/O and reports success only after the
/// receiver accepted the report:
///
/// * [`DeliveryDestination::LocalFile`]: the file is written.
/// * [`DeliveryDestination::Email`]: SMTP submission (RFC 5321 / 6409)
///   through `legalis_net::smtp` with the report as an attachment. TLS is
///   required: port 465 uses implicit TLS, every other port STARTTLS; a
///   server without STARTTLS is refused. The sender address is the one given
///   to [`ReportDeliverer::with_email_sender`], or else the SMTP user name
///   when it is an e-mail address; without either the delivery is
///   [`AuditError::is_not_configured`]. Success means the server accepted
///   the message (`250` after the data) for at least one recipient; the
///   refused ones are listed under the metadata key `rejected_recipients`.
/// * [`DeliveryDestination::S3`]: `PutObject` signed with SigV4 through
///   `legalis_net::blob` (feature `blob-s3`). Without an endpoint the AWS
///   endpoint of the region is used with virtual-host addressing; a custom
///   endpoint (MinIO, Ceph, ...) is addressed path-style. The object key is
///   `<key_prefix>/<file name>`.
/// * [`DeliveryDestination::Webhook`]: the report is the request body, sent
///   with the configured method, headers and authentication; any non-2xx
///   answer is a failure. `GET` cannot carry a report and is refused. With
///   [`ReportDeliverer::with_webhook_signing_secret`] each request also
///   carries `Legalis-Event-Id`, `Idempotency-Key` and a `Legalis-Signature`
///   HMAC-SHA256 header (`legalis_net::webhook`), and the event id stays the
///   same on every retry.
/// * [`DeliveryDestination::Slack`]: a message to the incoming webhook.
///   Incoming webhooks cannot carry files: the message names the report, its
///   size and SHA-256 digest, and includes the report text itself when the
///   report is UTF-8 text of at most [`SLACK_INLINE_LIMIT`] bytes (metadata
///   `report_inline` says which). Only the answer `ok` counts as success.
/// * [`DeliveryDestination::Teams`]: an Adaptive Card message to a Teams
///   Workflows webhook (accepted with any 2xx; the retired Office 365
///   connectors answer `200` with the body `1`, which is accepted, and
///   report errors as other `200` bodies, which are not). The same inline
///   rule applies with [`TEAMS_INLINE_LIMIT`].
///
/// Webhook, Slack and Teams requests never follow redirects. The Slack and
/// Teams URLs are secrets; results show them only as `scheme://host/...`.
///
/// Retries: [`DeliveryConfig::retry_attempts`] attempts at most, pausing
/// [`DeliveryConfig::retry_delay_seconds`] between them, and only after a
/// failure that cannot have delivered anything (connection refused, a
/// transient SMTP rejection, HTTP 408 / 425 / 429 / 503, and any 5xx or
/// lost answer for an idempotent request: S3, `PUT`, signed webhooks). An
/// attempt whose outcome is unknown (the connection broke or timed out
/// after the report was sent) is reported with
/// [`AuditError::is_outcome_unknown`] and never retried; neither is a
/// configuration error.
///
/// Encryption ([`DeliveryConfig::encrypt`]) uses
/// [`super::envelope::encrypt_report`] with the configured key as the
/// passphrase; `encrypt` without a key is [`AuditError::is_not_configured`]
/// (0.1.6 silently delivered the plain report).
#[derive(Clone)]
pub struct ReportDeliverer {
    #[cfg(feature = "net")]
    pub(super) http_options: legalis_net::HttpClientOptions,
    #[cfg(feature = "net")]
    pub(super) smtp_tls: legalis_net::TlsOptions,
    #[cfg(feature = "net")]
    pub(super) smtp_timeouts: Option<legalis_net::smtp::SmtpTimeouts>,
    #[cfg(feature = "net")]
    pub(crate) webhook_secret: Option<legalis_net::webhook::WebhookSecret>,
    pub(crate) email_sender: Option<String>,
    pub(super) kdf_params: Argon2idParams,
    #[cfg(feature = "net")]
    pub(crate) clock: Option<Arc<dyn legalis_net::http::Clock>>,
    pub(super) attempt_timeout: Duration,
}

/// Largest report (bytes) included inline in a Slack message.
pub const SLACK_INLINE_LIMIT: usize = 35_000;

/// Largest report (bytes) included inline in a Teams message (Teams
/// refuses messages above about 28 KB).
pub const TEAMS_INLINE_LIMIT: usize = 20_000;

impl fmt::Debug for ReportDeliverer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("ReportDeliverer");
        #[cfg(feature = "net")]
        d.field("http_options", &self.http_options)
            .field("smtp_tls", &self.smtp_tls)
            .field(
                "webhook_secret",
                &self.webhook_secret.as_ref().map(|_| super::REDACTED),
            )
            .field("clock", &self.clock);
        d.field("email_sender", &self.email_sender)
            .field("kdf_params", &self.kdf_params)
            .field("attempt_timeout", &self.attempt_timeout)
            .finish()
    }
}

impl Default for ReportDeliverer {
    fn default() -> Self {
        Self::new()
    }
}

impl ReportDeliverer {
    /// A deliverer with the public TLS roots, the proxy settings of the
    /// environment, no sender address, the RFC 9106 recommended Argon2id
    /// cost, real pauses between attempts and a limit of 120 s per HTTP
    /// attempt.
    #[must_use]
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "net")]
            http_options: legalis_net::HttpClientOptions::new(),
            #[cfg(feature = "net")]
            smtp_tls: legalis_net::TlsOptions::new(),
            #[cfg(feature = "net")]
            smtp_timeouts: None,
            #[cfg(feature = "net")]
            webhook_secret: None,
            email_sender: None,
            kdf_params: Argon2idParams::recommended(),
            #[cfg(feature = "net")]
            clock: None,
            attempt_timeout: Duration::from_secs(120),
        }
    }

    /// HTTP client options (trust anchors, proxies, timeouts) for S3,
    /// webhook, Slack and Teams deliveries.
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_http_options(mut self, options: legalis_net::HttpClientOptions) -> Self {
        self.http_options = options;
        self
    }

    /// TLS trust settings for SMTP servers.
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_smtp_tls_options(mut self, options: legalis_net::TlsOptions) -> Self {
        self.smtp_tls = options;
        self
    }

    /// Deadlines of the SMTP phases (RFC 5321 §4.5.3.2 defaults otherwise).
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_smtp_timeouts(mut self, timeouts: legalis_net::smtp::SmtpTimeouts) -> Self {
        self.smtp_timeouts = Some(timeouts);
        self
    }

    /// Sign webhook deliveries with this secret (`Legalis-Signature`, see
    /// `legalis_net::webhook::verify` for the receiver).
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_webhook_signing_secret(
        mut self,
        secret: legalis_net::webhook::WebhookSecret,
    ) -> Self {
        self.webhook_secret = Some(secret);
        self
    }

    /// The `From` address of e-mail deliveries.
    #[must_use]
    pub fn with_email_sender(mut self, address: impl Into<String>) -> Self {
        self.email_sender = Some(address.into());
        self
    }

    /// The Argon2id cost of report encryption.
    #[must_use]
    pub fn with_kdf_params(mut self, params: Argon2idParams) -> Self {
        self.kdf_params = params;
        self
    }

    /// The clock of the HTTP clients, the signature timestamps, the `Date`
    /// of e-mails and the pauses between attempts (system clock and real
    /// sleeps otherwise).
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn legalis_net::http::Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Limit of one HTTP attempt.
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = timeout;
        self
    }

    /// Delivers `report_path` to `config.destination`, blocking the calling
    /// thread. The network I/O runs on a dedicated thread with its own
    /// runtime, so this may be called from inside an async runtime.
    ///
    /// # Errors
    ///
    /// Every failure, typed: [`AuditError::is_not_configured`] for missing
    /// settings, [`AuditError::is_unsupported`] for a destination this build
    /// cannot serve, [`AuditError::is_outcome_unknown`] when the receiver
    /// may have accepted the report, [`AuditError::IoError`] for the local
    /// file, [`AuditError::ExportError`] otherwise.
    pub fn deliver(
        &self,
        report_path: &Path,
        config: &DeliveryConfig,
    ) -> AuditResult<DeliveryResult> {
        self.deliver_counted(report_path, config).0
    }

    /// [`Self::deliver`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::deliver`].
    pub async fn deliver_async(
        &self,
        report_path: &Path,
        config: &DeliveryConfig,
    ) -> AuditResult<DeliveryResult> {
        self.run(report_path, config).await.0
    }

    /// [`Self::deliver`] that also returns the number of attempts made.
    pub(super) fn deliver_counted(
        &self,
        report_path: &Path,
        config: &DeliveryConfig,
    ) -> (AuditResult<DeliveryResult>, u32) {
        std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(self.run(report_path, config)),
                    Err(e) => (
                        Err(AuditError::ExportError(format!(
                            "delivery: cannot start the I/O runtime: {e}"
                        ))),
                        0,
                    ),
                }
            });
            handle.join().unwrap_or_else(|_| {
                (
                    Err(AuditError::ExportError(
                        "delivery: the I/O thread panicked".into(),
                    )),
                    0,
                )
            })
        })
    }

    async fn run(
        &self,
        report_path: &Path,
        config: &DeliveryConfig,
    ) -> (AuditResult<DeliveryResult>, u32) {
        let payload = match self.prepare(report_path, config) {
            Ok(p) => p,
            Err(e) => return (Err(e), 0),
        };
        let max_attempts = config.retry_attempts.max(1);
        let mut attempts = 0u32;
        loop {
            attempts += 1;
            match self.attempt(&payload, &config.destination).await {
                Ok((destination, metadata)) => {
                    return (
                        Ok(DeliveryResult {
                            success: true,
                            destination,
                            attempts,
                            error: None,
                            metadata,
                        }),
                        attempts,
                    );
                }
                Err(Failure::Stop(e)) => return (Err(e), attempts),
                Err(Failure::Retry(e)) => {
                    if attempts >= max_attempts {
                        return (Err(e), attempts);
                    }
                    tracing::warn!(attempt = attempts, error = %e, "report delivery failed; retrying");
                    self.pause_for(Duration::from_secs(config.retry_delay_seconds))
                        .await;
                }
            }
        }
    }

    async fn pause_for(&self, delay: Duration) {
        #[cfg(feature = "net")]
        if let Some(clock) = &self.clock {
            clock.sleep(delay).await;
            return;
        }
        tokio::time::sleep(delay).await;
    }

    fn prepare(&self, report_path: &Path, config: &DeliveryConfig) -> AuditResult<Payload> {
        let mut content = std::fs::read(report_path)?;
        let mut file_name = report_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                AuditError::ExportError(
                    "report path has no file name that is valid UTF-8".to_string(),
                )
            })?
            .to_string();
        let mut content_type = content_type_for(&file_name);
        if config.compress {
            content = super::DeliveryService::compress_data(&content)?;
            file_name.push_str(".gz");
            content_type = "application/gzip";
        }
        if config.encrypt {
            let key = config
                .encryption_key
                .as_deref()
                .filter(|k| !k.is_empty())
                .ok_or_else(|| AuditError::not_configured("delivery encryption key"))?;
            content = super::envelope::encrypt_report_with(&content, key, self.kdf_params)?;
            file_name.push_str(".lgdr");
            content_type = "application/octet-stream";
        }
        let sha256_hex = legalis_crypto::hash::sha256(&content).to_hex();
        #[cfg(feature = "net")]
        let event_id = match (&config.destination, &self.webhook_secret) {
            (DeliveryDestination::Webhook { .. }, Some(_)) => {
                Some(legalis_net::webhook::generate_event_id().map_err(AuditError::from)?)
            }
            _ => None,
        };
        #[cfg(not(feature = "net"))]
        let event_id = None;
        Ok(Payload {
            content,
            file_name,
            content_type,
            sha256_hex,
            event_id,
        })
    }

    async fn attempt(
        &self,
        payload: &Payload,
        destination: &DeliveryDestination,
    ) -> Result<(String, HashMap<String, String>), Failure> {
        match destination {
            DeliveryDestination::LocalFile { path } => {
                super::DeliveryService::deliver_to_file(&payload.content, path)
                    .map_err(Failure::Retry)?;
                Ok((
                    format!("Local file: {}", path.display()),
                    HashMap::from([
                        ("path".to_string(), path.display().to_string()),
                        ("sha256".to_string(), payload.sha256_hex.clone()),
                    ]),
                ))
            }
            #[cfg(feature = "net")]
            other => super::channels::send(self, payload, other).await,
            #[cfg(not(feature = "net"))]
            _ => Err(Failure::Stop(AuditError::unsupported(
                "network report delivery (cargo feature `net` of legalis-audit)",
            ))),
        }
    }
}

/// A MIME type from the file extension.
fn content_type_for(file_name: &str) -> &'static str {
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "json" => "application/json",
        "csv" => "text/csv",
        "txt" | "log" => "text/plain",
        "html" | "htm" => "text/html",
        "xml" => "application/xml",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "gz" => "application/gzip",
        _ => "application/octet-stream",
    }
}
