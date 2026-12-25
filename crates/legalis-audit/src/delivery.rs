//! Report delivery: local files, e-mail (SMTP), S3, webhooks, Slack and
//! Microsoft Teams.
//!
//! [`ReportDeliverer`] does the work; its documentation states exactly what
//! each destination sends and when a delivery counts as successful.
//! [`DeliveryService::deliver`] is the 0.1.6 entry point and uses a
//! deliverer with default settings (public TLS roots, environment proxies,
//! no e-mail sender except an SMTP user name that is an address).
//!
//! Reports can be gzip-compressed and encrypted under a passphrase
//! ([`envelope`]); the receiver decrypts with [`envelope::decrypt_report`].

#[cfg(feature = "net")]
pub(crate) mod channels;
pub(crate) mod client;
pub mod envelope;

pub use client::{ReportDeliverer, SLACK_INLINE_LIMIT, TEAMS_INLINE_LIMIT};

use crate::AuditResult;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// Shown instead of passwords, keys and tokens in `Debug` output.
const REDACTED: &str = "REDACTED";

/// Delivery destination for reports.
///
/// `Debug` output hides passwords, secret keys and the secret paths of
/// webhook URLs.
#[derive(Clone, Serialize, Deserialize)]
pub enum DeliveryDestination {
    /// Local file system
    LocalFile { path: PathBuf },
    /// Email delivery
    Email {
        to: Vec<String>,
        cc: Option<Vec<String>>,
        subject: String,
        body: String,
        smtp_server: String,
        smtp_port: u16,
        username: Option<String>,
        password: Option<String>,
    },
    /// S3-compatible storage
    S3 {
        bucket: String,
        key_prefix: String,
        region: String,
        endpoint: Option<String>,
        access_key: String,
        secret_key: String,
    },
    /// HTTP webhook
    Webhook {
        url: String,
        method: HttpMethod,
        headers: HashMap<String, String>,
        authentication: Option<WebhookAuth>,
    },
    /// Slack channel
    Slack {
        webhook_url: String,
        channel: Option<String>,
        username: Option<String>,
        icon_emoji: Option<String>,
    },
    /// Microsoft Teams channel
    Teams { webhook_url: String },
}

/// HTTP method for webhook delivery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
}

/// Authentication for webhook delivery (`Debug` hides the secrets).
#[derive(Clone, Serialize, Deserialize)]
pub enum WebhookAuth {
    /// Bearer token
    Bearer { token: String },
    /// Basic authentication
    Basic { username: String, password: String },
    /// API key
    ApiKey { header: String, key: String },
}

/// Report delivery configuration (`Debug` hides the encryption key).
#[derive(Clone, Serialize, Deserialize)]
pub struct DeliveryConfig {
    /// Destination for the report
    pub destination: DeliveryDestination,
    /// Whether to compress the report before delivery
    pub compress: bool,
    /// Whether to encrypt the report before delivery (see [`envelope`]).
    pub encrypt: bool,
    /// Passphrase of the encryption; required when `encrypt` is true.
    pub encryption_key: Option<String>,
    /// Retry attempts on failure
    pub retry_attempts: u32,
    /// Retry delay in seconds
    pub retry_delay_seconds: u64,
}

impl DeliveryConfig {
    /// Creates a new delivery configuration.
    pub fn new(destination: DeliveryDestination) -> Self {
        Self {
            destination,
            compress: false,
            encrypt: false,
            encryption_key: None,
            retry_attempts: 3,
            retry_delay_seconds: 5,
        }
    }

    /// Sets compression option.
    pub fn with_compression(mut self, compress: bool) -> Self {
        self.compress = compress;
        self
    }

    /// Sets encryption option.
    pub fn with_encryption(mut self, encrypt: bool, key: Option<String>) -> Self {
        self.encrypt = encrypt;
        self.encryption_key = key;
        self
    }

    /// Sets retry configuration.
    pub fn with_retry(mut self, attempts: u32, delay_seconds: u64) -> Self {
        self.retry_attempts = attempts;
        self.retry_delay_seconds = delay_seconds;
        self
    }
}

/// Result of a delivery operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryResult {
    /// Whether the delivery was successful
    pub success: bool,
    /// Destination description
    pub destination: String,
    /// Number of attempts made
    pub attempts: u32,
    /// Error message (if failed)
    pub error: Option<String>,
    /// Delivery metadata (e.g., S3 URL, email message ID)
    pub metadata: HashMap<String, String>,
}

/// Report delivery service: the 0.1.6 entry point, backed by
/// [`ReportDeliverer`].
pub struct DeliveryService;

impl DeliveryService {
    /// Delivers a report file to the specified destination with a default
    /// [`ReportDeliverer`].
    ///
    /// A failed delivery is `Ok` with `success: false`, the error text in
    /// `error`, and the metadata key `failure` set to `not_configured`,
    /// `unsupported`, `outcome_unknown` (the receiver may have the report)
    /// or `failed`. Use [`ReportDeliverer::deliver`] for a typed error.
    ///
    /// # Errors
    ///
    /// None in practice: every failure is reported in the result.
    pub fn deliver(report_path: &Path, config: &DeliveryConfig) -> AuditResult<DeliveryResult> {
        Ok(Self::deliver_with(
            &ReportDeliverer::new(),
            report_path,
            config,
        ))
    }

    /// [`Self::deliver`] with a configured deliverer.
    pub fn deliver_with(
        deliverer: &ReportDeliverer,
        report_path: &Path,
        config: &DeliveryConfig,
    ) -> DeliveryResult {
        match deliverer.deliver_counted(report_path, config) {
            (Ok(result), _) => result,
            (Err(e), attempts) => {
                let failure = if e.is_not_configured() {
                    "not_configured"
                } else if e.is_unsupported() {
                    "unsupported"
                } else if e.is_outcome_unknown() {
                    "outcome_unknown"
                } else {
                    "failed"
                };
                DeliveryResult {
                    success: false,
                    destination: Self::destination_description(&config.destination),
                    attempts,
                    error: Some(e.to_string()),
                    metadata: HashMap::from([("failure".to_string(), failure.to_string())]),
                }
            }
        }
    }

    fn deliver_to_file(content: &[u8], path: &Path) -> AuditResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)?;
        Ok(())
    }

    fn compress_data(data: &[u8]) -> AuditResult<Vec<u8>> {
        use oxiarc_deflate::gzip::gzip_compress;

        gzip_compress(data, 6)
            .map_err(|e| crate::AuditError::StorageError(format!("Gzip compression failed: {e}")))
    }

    /// Encrypts with [`envelope::encrypt_report`] (RFC 9106 recommended
    /// Argon2id cost).
    #[cfg(test)]
    fn encrypt_data(data: &[u8], key: &str) -> AuditResult<Vec<u8>> {
        envelope::encrypt_report(data, key)
    }

    fn destination_description(dest: &DeliveryDestination) -> String {
        match dest {
            DeliveryDestination::LocalFile { path } => format!("Local: {}", path.display()),
            DeliveryDestination::Email { to, .. } => format!("Email: {:?}", to),
            DeliveryDestination::S3 { bucket, .. } => format!("S3: {}", bucket),
            DeliveryDestination::Webhook { url, .. } => {
                format!("Webhook: {}", redact_url_text(url))
            }
            DeliveryDestination::Slack { channel, .. } => {
                format!("Slack: {:?}", channel.as_deref().unwrap_or("default"))
            }
            DeliveryDestination::Teams { .. } => "Microsoft Teams".to_string(),
        }
    }
}

/// A URL for messages: credentials and sensitive query parameters removed.
fn redact_url_text(url: &str) -> String {
    #[cfg(feature = "net")]
    {
        legalis_net::redact::redact_url(url)
    }
    #[cfg(not(feature = "net"))]
    {
        url.split_once('?')
            .map_or(url, |(base, _)| base)
            .to_string()
    }
}

/// `scheme://host/...` of a webhook URL whose path is a secret.
pub(crate) fn url_origin_text(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
            format!("{scheme}://{host}/...")
        }
        None => REDACTED.to_string(),
    }
}

impl fmt::Debug for DeliveryDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LocalFile { path } => f.debug_struct("LocalFile").field("path", path).finish(),
            Self::Email {
                to,
                cc,
                subject,
                body,
                smtp_server,
                smtp_port,
                username,
                password,
            } => f
                .debug_struct("Email")
                .field("to", to)
                .field("cc", cc)
                .field("subject", subject)
                .field("body_len", &body.len())
                .field("smtp_server", smtp_server)
                .field("smtp_port", smtp_port)
                .field("username", username)
                .field("password", &password.as_ref().map(|_| REDACTED))
                .finish(),
            Self::S3 {
                bucket,
                key_prefix,
                region,
                endpoint,
                access_key,
                secret_key: _,
            } => f
                .debug_struct("S3")
                .field("bucket", bucket)
                .field("key_prefix", key_prefix)
                .field("region", region)
                .field("endpoint", endpoint)
                .field("access_key", access_key)
                .field("secret_key", &REDACTED)
                .finish(),
            Self::Webhook {
                url,
                method,
                headers,
                authentication,
            } => {
                let header_names: Vec<&String> = headers.keys().collect();
                f.debug_struct("Webhook")
                    .field("url", &redact_url_text(url))
                    .field("method", method)
                    .field("header_names", &header_names)
                    .field("authentication", authentication)
                    .finish()
            }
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

impl fmt::Debug for WebhookAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bearer { .. } => f.debug_struct("Bearer").field("token", &REDACTED).finish(),
            Self::Basic { username, .. } => f
                .debug_struct("Basic")
                .field("username", username)
                .field("password", &REDACTED)
                .finish(),
            Self::ApiKey { header, .. } => f
                .debug_struct("ApiKey")
                .field("header", header)
                .field("key", &REDACTED)
                .finish(),
        }
    }
}

impl fmt::Debug for DeliveryConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeliveryConfig")
            .field("destination", &self.destination)
            .field("compress", &self.compress)
            .field("encrypt", &self.encrypt)
            .field(
                "encryption_key",
                &self.encryption_key.as_ref().map(|_| REDACTED),
            )
            .field("retry_attempts", &self.retry_attempts)
            .field("retry_delay_seconds", &self.retry_delay_seconds)
            .finish()
    }
}

/// Builder for constructing delivery configurations.
pub struct DeliveryBuilder {
    destinations: Vec<DeliveryConfig>,
}

impl DeliveryBuilder {
    /// Creates a new delivery builder.
    pub fn new() -> Self {
        Self {
            destinations: Vec::new(),
        }
    }

    /// Adds a local file destination.
    pub fn add_local(mut self, path: PathBuf) -> Self {
        self.destinations
            .push(DeliveryConfig::new(DeliveryDestination::LocalFile { path }));
        self
    }

    /// Adds an email destination.
    #[allow(clippy::too_many_arguments)]
    pub fn add_email(
        mut self,
        to: Vec<String>,
        subject: String,
        body: String,
        smtp_server: String,
        smtp_port: u16,
    ) -> Self {
        self.destinations
            .push(DeliveryConfig::new(DeliveryDestination::Email {
                to,
                cc: None,
                subject,
                body,
                smtp_server,
                smtp_port,
                username: None,
                password: None,
            }));
        self
    }

    /// Adds an S3 destination.
    #[allow(clippy::too_many_arguments)]
    pub fn add_s3(
        mut self,
        bucket: String,
        key_prefix: String,
        region: String,
        access_key: String,
        secret_key: String,
    ) -> Self {
        self.destinations
            .push(DeliveryConfig::new(DeliveryDestination::S3 {
                bucket,
                key_prefix,
                region,
                endpoint: None,
                access_key,
                secret_key,
            }));
        self
    }

    /// Adds a webhook destination.
    pub fn add_webhook(mut self, url: String, method: HttpMethod) -> Self {
        self.destinations
            .push(DeliveryConfig::new(DeliveryDestination::Webhook {
                url,
                method,
                headers: HashMap::new(),
                authentication: None,
            }));
        self
    }

    /// Adds a Slack destination.
    pub fn add_slack(mut self, webhook_url: String, channel: Option<String>) -> Self {
        self.destinations
            .push(DeliveryConfig::new(DeliveryDestination::Slack {
                webhook_url,
                channel,
                username: None,
                icon_emoji: None,
            }));
        self
    }

    /// Adds a Microsoft Teams destination.
    pub fn add_teams(mut self, webhook_url: String) -> Self {
        self.destinations
            .push(DeliveryConfig::new(DeliveryDestination::Teams {
                webhook_url,
            }));
        self
    }

    /// Builds and returns the delivery configurations.
    pub fn build(self) -> Vec<DeliveryConfig> {
        self.destinations
    }
}

impl Default for DeliveryBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
