//! The SMTP submission client and its configuration.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use super::address::{Envelope, validate_domain};
use super::message::Message;
use super::reply::Reply;
use super::session;
use crate::error::NetError;
use crate::redact::REDACTED;
use crate::tls::TlsOptions;

/// The message submission port with STARTTLS (RFC 6409).
pub const SUBMISSION_PORT: u16 = 587;
/// The message submission port with implicit TLS (RFC 8314).
pub const SUBMISSIONS_PORT: u16 = 465;

/// How the connection is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum TlsMode {
    /// Connect in clear text and upgrade with `STARTTLS` (RFC 3207). The
    /// upgrade is required: if the server does not offer it, nothing is
    /// sent and [`super::SmtpError::StartTlsUnavailable`] is returned. The
    /// default.
    #[default]
    StartTls,
    /// TLS from the first byte (RFC 8314, usually port 465).
    Implicit,
    /// No TLS at all. Only for relays on a trusted local network; credentials
    /// are refused unless [`SmtpClientBuilder::allow_auth_without_tls`] is
    /// set.
    Plaintext,
}

/// SASL mechanisms the client can use (RFC 4954).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AuthMechanism {
    /// `PLAIN` (RFC 4616), with an initial response.
    Plain,
    /// `LOGIN` (username and password prompts).
    Login,
}

impl AuthMechanism {
    /// The SASL name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "PLAIN",
            Self::Login => "LOGIN",
        }
    }
}

impl fmt::Display for AuthMechanism {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A username and password for SMTP AUTH. `Debug` never shows the
/// password.
///
/// ```
/// use legalis_net::smtp::SmtpCredentials;
///
/// let credentials = SmtpCredentials::new("mailer", "hunter2");
/// assert_eq!(credentials.username(), "mailer");
/// assert!(!format!("{credentials:?}").contains("hunter2"));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct SmtpCredentials {
    username: String,
    password: String,
}

impl SmtpCredentials {
    /// Credentials for `username`.
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }

    /// The username.
    pub fn username(&self) -> &str {
        &self.username
    }

    pub(crate) fn password(&self) -> &str {
        &self.password
    }
}

impl fmt::Debug for SmtpCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpCredentials")
            .field("username", &self.username)
            .field("password", &REDACTED)
            .finish()
    }
}

/// Limits for each phase of an SMTP session. Defaults follow RFC 5321
/// §4.5.3.2 (5 minutes for the greeting and commands, 2 for `DATA`,
/// 3 per block of content, 10 for the final reply), with 30 seconds to
/// connect and for the TLS handshake.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::smtp::SmtpTimeouts;
///
/// let timeouts = SmtpTimeouts::uniform(Duration::from_secs(20))
///     .data_end(Duration::from_secs(120));
/// assert_eq!(timeouts.command_timeout(), Duration::from_secs(20));
/// assert_eq!(timeouts.data_end_timeout(), Duration::from_secs(120));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SmtpTimeouts {
    connect: Duration,
    greeting: Duration,
    tls_handshake: Duration,
    command: Duration,
    data_block: Duration,
    data_end: Duration,
}

impl Default for SmtpTimeouts {
    fn default() -> Self {
        Self::new()
    }
}

impl SmtpTimeouts {
    /// The RFC 5321 defaults.
    pub fn new() -> Self {
        Self {
            connect: Duration::from_secs(30),
            greeting: Duration::from_secs(300),
            tls_handshake: Duration::from_secs(30),
            command: Duration::from_secs(300),
            data_block: Duration::from_secs(180),
            data_end: Duration::from_secs(600),
        }
    }

    /// The same limit for every phase.
    pub fn uniform(limit: Duration) -> Self {
        Self {
            connect: limit,
            greeting: limit,
            tls_handshake: limit,
            command: limit,
            data_block: limit,
            data_end: limit,
        }
    }

    /// Limit for establishing the TCP connection.
    pub fn connect(mut self, limit: Duration) -> Self {
        self.connect = limit;
        self
    }

    /// Limit for the server greeting.
    pub fn greeting(mut self, limit: Duration) -> Self {
        self.greeting = limit;
        self
    }

    /// Limit for the TLS handshake (implicit TLS or after `STARTTLS`).
    pub fn tls_handshake(mut self, limit: Duration) -> Self {
        self.tls_handshake = limit;
        self
    }

    /// Limit for each command and its reply.
    pub fn command(mut self, limit: Duration) -> Self {
        self.command = limit;
        self
    }

    /// Limit for writing each 64 KiB block of the message content.
    pub fn data_block(mut self, limit: Duration) -> Self {
        self.data_block = limit;
        self
    }

    /// Limit for the server's reply after the content has been sent.
    pub fn data_end(mut self, limit: Duration) -> Self {
        self.data_end = limit;
        self
    }

    /// The connect limit.
    pub fn connect_timeout(&self) -> Duration {
        self.connect
    }

    /// The greeting limit.
    pub fn greeting_timeout(&self) -> Duration {
        self.greeting
    }

    /// The TLS handshake limit.
    pub fn tls_handshake_timeout(&self) -> Duration {
        self.tls_handshake
    }

    /// The per-command limit.
    pub fn command_timeout(&self) -> Duration {
        self.command
    }

    /// The per-block limit for the content.
    pub fn data_block_timeout(&self) -> Duration {
        self.data_block
    }

    /// The limit for the final reply.
    pub fn data_end_timeout(&self) -> Duration {
        self.data_end
    }
}

/// The server's answer to one `RCPT TO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientResult {
    address: String,
    reply: Reply,
}

impl RecipientResult {
    pub(crate) fn new(address: String, reply: Reply) -> Self {
        Self { address, reply }
    }

    /// The recipient address.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The server's reply.
    pub fn reply(&self) -> &Reply {
        &self.reply
    }

    /// Whether the server accepted the recipient (`250` / `251`).
    pub fn is_accepted(&self) -> bool {
        matches!(self.reply.code(), 250 | 251)
    }

    /// Whether the refusal is temporary (`4xx`, for example greylisting),
    /// so the recipient may be retried later.
    pub fn is_transient(&self) -> bool {
        self.reply.is_transient()
    }
}

/// The outcome of a successful submission: the server accepted the
/// message for every recipient in [`Self::accepted`] and refused the ones
/// in [`Self::rejected`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendReport {
    pub(crate) accepted: Vec<RecipientResult>,
    pub(crate) rejected: Vec<RecipientResult>,
    pub(crate) reply: Reply,
    pub(crate) tls: bool,
    pub(crate) auth_mechanism: Option<AuthMechanism>,
    pub(crate) size: u64,
}

impl SendReport {
    /// Recipients the server accepted.
    pub fn accepted(&self) -> &[RecipientResult] {
        &self.accepted
    }

    /// Recipients the server refused (check
    /// [`RecipientResult::is_transient`] to decide on a retry).
    pub fn rejected(&self) -> &[RecipientResult] {
        &self.rejected
    }

    /// The server's final reply (usually `250` with a queue id).
    pub fn reply(&self) -> &Reply {
        &self.reply
    }

    /// Whether the message travelled over TLS.
    pub fn tls(&self) -> bool {
        self.tls
    }

    /// The authentication mechanism used, if any.
    pub fn auth_mechanism(&self) -> Option<AuthMechanism> {
        self.auth_mechanism
    }

    /// Size of the message content in bytes (CRLF-normalised, before
    /// dot-stuffing).
    pub fn size(&self) -> u64 {
        self.size
    }
}

/// Resolved client settings shared by every submission.
pub(crate) struct ClientConfig {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls_mode: TlsMode,
    pub(crate) tls: Option<Arc<rustls::ClientConfig>>,
    pub(crate) server_name: String,
    pub(crate) credentials: Option<SmtpCredentials>,
    pub(crate) allow_auth_without_tls: bool,
    pub(crate) mechanisms: Vec<AuthMechanism>,
    pub(crate) client_name: Option<String>,
    pub(crate) timeouts: SmtpTimeouts,
}

impl ClientConfig {
    pub(crate) fn target(&self) -> String {
        let scheme = if self.tls_mode == TlsMode::Implicit {
            "smtps"
        } else {
            "smtp"
        };
        format!("{scheme}://{}:{}", self.host, self.port)
    }
}

/// Builder for [`SmtpClient`].
#[derive(Clone)]
pub struct SmtpClientBuilder {
    host: String,
    port: u16,
    tls_mode: TlsMode,
    tls_options: TlsOptions,
    server_name: Option<String>,
    credentials: Option<SmtpCredentials>,
    allow_auth_without_tls: bool,
    mechanisms: Vec<AuthMechanism>,
    client_name: Option<String>,
    timeouts: SmtpTimeouts,
}

impl fmt::Debug for SmtpClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpClientBuilder")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls_mode", &self.tls_mode)
            .field("credentials", &self.credentials)
            .finish_non_exhaustive()
    }
}

impl SmtpClientBuilder {
    /// Protection of the connection (default [`TlsMode::StartTls`],
    /// required).
    pub fn tls_mode(mut self, mode: TlsMode) -> Self {
        self.tls_mode = mode;
        self
    }

    /// Certificate trust settings (default: the Mozilla roots).
    pub fn tls_options(mut self, options: TlsOptions) -> Self {
        self.tls_options = options;
        self
    }

    /// The name the server certificate must match (default: the host).
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// Authenticate with these credentials after TLS is established.
    pub fn credentials(mut self, credentials: SmtpCredentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Allow sending credentials over an unencrypted connection (only
    /// meaningful with [`TlsMode::Plaintext`]). Off by default.
    pub fn allow_auth_without_tls(mut self, allow: bool) -> Self {
        self.allow_auth_without_tls = allow;
        self
    }

    /// Mechanisms to try, in order of preference (default `PLAIN`, then
    /// `LOGIN`). Only mechanisms the server advertises are used.
    pub fn auth_mechanisms(mut self, mechanisms: &[AuthMechanism]) -> Self {
        self.mechanisms = mechanisms.to_vec();
        self
    }

    /// The name sent with `EHLO` (a domain name or an address literal
    /// such as `[192.0.2.1]`). Default: the address literal of the local
    /// end of the connection.
    pub fn client_name(mut self, name: impl Into<String>) -> Self {
        self.client_name = Some(name.into());
        self
    }

    /// Phase limits (default [`SmtpTimeouts::new`]).
    pub fn timeouts(mut self, timeouts: SmtpTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty host,
    /// [`NetError::InvalidRequest`] for an invalid client name or an empty
    /// mechanism list with credentials, and the errors of
    /// [`TlsOptions::client_config`].
    pub fn build(self) -> Result<SmtpClient, NetError> {
        if self.host.trim().is_empty() {
            return Err(NetError::not_configured("SMTP server host"));
        }
        if let Some(name) = &self.client_name {
            validate_domain(name).map_err(|reason| {
                NetError::invalid_request(format!("invalid SMTP client name: {reason}"))
            })?;
        }
        if self.credentials.is_some() && self.mechanisms.is_empty() {
            return Err(NetError::invalid_request(
                "credentials are set but no authentication mechanism is allowed",
            ));
        }
        let tls = match self.tls_mode {
            TlsMode::Plaintext => None,
            _ => Some(Arc::new(self.tls_options.client_config(&[])?)),
        };
        let server_name = self.server_name.unwrap_or_else(|| self.host.clone());
        Ok(SmtpClient {
            config: Arc::new(ClientConfig {
                host: self.host,
                port: self.port,
                tls_mode: self.tls_mode,
                tls,
                server_name,
                credentials: self.credentials,
                allow_auth_without_tls: self.allow_auth_without_tls,
                mechanisms: self.mechanisms,
                client_name: self.client_name,
                timeouts: self.timeouts,
            }),
        })
    }
}

/// An SMTP submission client (RFC 5321 / RFC 6409).
///
/// Each [`Self::send`] opens a connection, reads the greeting, says
/// `EHLO`, upgrades with `STARTTLS` (required by default) or uses implicit
/// TLS, authenticates with `PLAIN` or `LOGIN` if credentials are set (only
/// over TLS unless explicitly allowed), sends `MAIL FROM`, one `RCPT TO`
/// per recipient and the dot-stuffed content, and says `QUIT`. Every phase
/// has a deadline.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::smtp::{Mailbox, Message, SmtpClient, SmtpCredentials};
/// use legalis_net::test_util::smtp::MockSmtpServer;
///
/// let server = MockSmtpServer::builder()
///     .starttls()
///     .credentials("mailer", "s3cret")
///     .start()?;
/// let client = SmtpClient::builder("localhost", server.port())
///     .tls_options(server.tls_options().ok_or("TLS")?)
///     .credentials(SmtpCredentials::new("mailer", "s3cret"))
///     .build()?;
/// let message = Message::builder()
///     .from(Mailbox::new("registry@example.com")?)
///     .to(Mailbox::new("counsel@example.org")?)
///     .subject("Filing received")
///     .text("Your filing was received.")
///     .build()?;
/// let report = client.send(&message).await?;
/// assert_eq!(report.accepted().len(), 1);
/// assert!(report.tls());
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct SmtpClient {
    config: Arc<ClientConfig>,
}

impl fmt::Debug for SmtpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpClient")
            .field("server", &self.config.target())
            .field("tls_mode", &self.config.tls_mode)
            .field("credentials", &self.config.credentials)
            .finish_non_exhaustive()
    }
}

impl SmtpClient {
    /// Start configuring a client for `host:port` (for example
    /// [`SUBMISSION_PORT`] with STARTTLS or [`SUBMISSIONS_PORT`] with
    /// [`TlsMode::Implicit`]).
    pub fn builder(host: impl Into<String>, port: u16) -> SmtpClientBuilder {
        SmtpClientBuilder {
            host: host.into(),
            port,
            tls_mode: TlsMode::default(),
            tls_options: TlsOptions::new(),
            server_name: None,
            credentials: None,
            allow_auth_without_tls: false,
            mechanisms: vec![AuthMechanism::Plain, AuthMechanism::Login],
            client_name: None,
            timeouts: SmtpTimeouts::new(),
        }
    }

    /// Submit `message` to the recipients of its envelope.
    ///
    /// Returns a report when the server accepted the message for at least
    /// one recipient; refused recipients are listed in
    /// [`SendReport::rejected`].
    ///
    /// # Errors
    ///
    /// [`NetError::Smtp`] for refusals and unsafe situations (see
    /// [`super::SmtpError`]), [`NetError::Transport`] for connection and
    /// TLS failures (including certificate rejection),
    /// [`NetError::Timeout`] when a phase exceeds its limit and
    /// [`NetError::Protocol`] for malformed replies.
    pub async fn send(&self, message: &Message) -> Result<SendReport, NetError> {
        self.send_raw(message.envelope(), message.formatted()).await
    }

    /// Submit already formatted RFC 5322 content. Line endings are
    /// normalised to CRLF and lines starting with `.` are dot-stuffed.
    ///
    /// # Errors
    ///
    /// As [`Self::send`]; also [`NetError::InvalidRequest`] when a line is
    /// longer than 998 bytes.
    pub async fn send_raw(
        &self,
        envelope: &Envelope,
        content: &[u8],
    ) -> Result<SendReport, NetError> {
        session::submit(&self.config, envelope, content).await
    }
}
