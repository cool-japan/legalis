//! The LDAP client: configuration, connecting (StartTLS / LDAPS), bind,
//! search and unbind.

use std::fmt;
use std::io;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};

use crate::asn1::{Rules, parse_header};
use crate::error::{NetError, TransportKind};
use crate::stream::{Stream, connect, deadline, start_tls, transport};
use crate::tls::TlsOptions;

use super::codec::{
    BindAuth, LdapMessage, LdapResult, NOTICE_OF_DISCONNECTION_OID, ProtocolOp, START_TLS_OID,
    SearchPdu,
};
use super::error::{LdapError, LdapOperation, ResultCode};
use super::types::{
    Attribute, LdapCredentials, LdapTimeouts, LdapTlsMode, SearchEntry, SearchRequest, SearchResult,
};

/// The LDAP port (clear text or StartTLS).
pub const DEFAULT_PORT: u16 = 389;
/// The LDAPS port (implicit TLS).
pub const LDAPS_PORT: u16 = 636;
/// Default limit for one protocol message received from the server.
pub const DEFAULT_MAX_MESSAGE_SIZE: usize = 4 * 1024 * 1024;
/// Default limit for the entries of one search.
pub const DEFAULT_MAX_ENTRIES: usize = 10_000;
/// Default limit for the search result references of one search.
pub const DEFAULT_MAX_REFERENCES: usize = 1_000;
/// Default limit for the encoded size of all entries and references of one
/// search (16 MiB).
pub const DEFAULT_MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;

/// Builder for [`LdapClient`].
#[derive(Debug, Clone)]
pub struct LdapClientBuilder {
    host: String,
    port: Option<u16>,
    tls_mode: LdapTlsMode,
    tls_options: TlsOptions,
    server_name: Option<String>,
    timeouts: LdapTimeouts,
    allow_cleartext_bind: bool,
    max_message_size: usize,
    max_entries: usize,
    max_references: usize,
    max_result_bytes: usize,
}

impl LdapClientBuilder {
    /// The port (default: [`DEFAULT_PORT`], or [`LDAPS_PORT`] with
    /// [`LdapTlsMode::Ldaps`]).
    pub fn port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// How the connection is protected (default
    /// [`LdapTlsMode::StartTls`]).
    pub fn tls_mode(mut self, mode: LdapTlsMode) -> Self {
        self.tls_mode = mode;
        self
    }

    /// The roots trusted for the server certificate (default: the Mozilla
    /// public roots).
    pub fn tls_options(mut self, options: TlsOptions) -> Self {
        self.tls_options = options;
        self
    }

    /// The name the server certificate must match (default: the host).
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// Connect, handshake and per-operation limits.
    pub fn timeouts(mut self, timeouts: LdapTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Allow simple binds over a connection without TLS
    /// ([`LdapTlsMode::Plaintext`]). Off by default: the password would
    /// cross the network in clear text. Only for loopback test servers or
    /// networks protected by other means.
    pub fn allow_cleartext_bind(mut self, allow: bool) -> Self {
        self.allow_cleartext_bind = allow;
        self
    }

    /// Largest protocol message accepted from the server (default
    /// [`DEFAULT_MAX_MESSAGE_SIZE`]).
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.max_message_size = bytes;
        self
    }

    /// Most entries accepted from one search (default
    /// [`DEFAULT_MAX_ENTRIES`]); more is [`LdapError::ResultTooLarge`].
    pub fn max_entries(mut self, entries: usize) -> Self {
        self.max_entries = entries;
        self
    }

    /// Most search result references accepted from one search (default
    /// [`DEFAULT_MAX_REFERENCES`]); more is [`LdapError::ResultTooLarge`].
    pub fn max_references(mut self, references: usize) -> Self {
        self.max_references = references;
        self
    }

    /// Largest encoded size of all entries and references of one search
    /// (default [`DEFAULT_MAX_RESULT_BYTES`]); more is
    /// [`LdapError::ResultTooLarge`].
    pub fn max_result_bytes(mut self, bytes: usize) -> Self {
        self.max_result_bytes = bytes;
        self
    }

    /// Build the client. No connection is made until
    /// [`LdapClient::connect`].
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty host; the errors of
    /// [`TlsOptions::client_config`] when TLS is used.
    pub fn build(self) -> Result<LdapClient, NetError> {
        if self.host.trim().is_empty() {
            return Err(NetError::not_configured("LDAP server host"));
        }
        let tls = match self.tls_mode {
            LdapTlsMode::Plaintext => None,
            LdapTlsMode::StartTls | LdapTlsMode::Ldaps => {
                Some(Arc::new(self.tls_options.client_config(&[])?))
            }
        };
        let port = self.port.unwrap_or(match self.tls_mode {
            LdapTlsMode::Ldaps => LDAPS_PORT,
            _ => DEFAULT_PORT,
        });
        let scheme = if self.tls_mode == LdapTlsMode::Ldaps {
            "ldaps"
        } else {
            "ldap"
        };
        let target = format!("{scheme}://{}:{port}", self.host);
        let server_name = self.server_name.unwrap_or_else(|| self.host.clone());
        Ok(LdapClient {
            inner: Arc::new(Config {
                host: self.host,
                port,
                tls_mode: self.tls_mode,
                tls,
                server_name,
                timeouts: self.timeouts,
                allow_cleartext_bind: self.allow_cleartext_bind,
                max_message_size: self.max_message_size,
                max_entries: self.max_entries,
                max_references: self.max_references,
                max_result_bytes: self.max_result_bytes,
                target,
            }),
        })
    }
}

struct Config {
    host: String,
    port: u16,
    tls_mode: LdapTlsMode,
    tls: Option<Arc<rustls::ClientConfig>>,
    server_name: String,
    timeouts: LdapTimeouts,
    allow_cleartext_bind: bool,
    max_message_size: usize,
    max_entries: usize,
    max_references: usize,
    max_result_bytes: usize,
    target: String,
}

/// An LDAPv3 client configuration (RFC 4511). Each [`LdapClient::connect`]
/// opens a new [`LdapConnection`].
///
/// By default the connection is upgraded with StartTLS before anything
/// else is sent, and the server certificate is verified against the
/// Mozilla roots (or the roots of [`LdapClientBuilder::tls_options`]).
/// Referrals are reported as [`LdapError::Referral`] and never followed.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::ldap::{Filter, LdapClient, LdapCredentials, SearchRequest};
/// use legalis_net::test_util::ldap::{DirectoryEntry, MockLdapServer};
///
/// let server = MockLdapServer::builder()
///     .entry(DirectoryEntry::new("uid=alice,ou=people,dc=example,dc=org")
///         .attribute("uid", ["alice"])
///         .attribute("cn", ["Alice Liddell"])
///         .password("wonderland"))
///     .start()?;
/// let client = LdapClient::builder("localhost")
///     .port(server.port())
///     .tls_options(server.tls_options())
///     .build()?;
/// let mut connection = client.connect().await?;
/// assert!(connection.is_tls(), "upgraded with StartTLS");
/// connection
///     .bind(&LdapCredentials::simple("uid=alice,ou=people,dc=example,dc=org", "wonderland")?)
///     .await?;
/// let result = connection
///     .search(&SearchRequest::new("dc=example,dc=org", Filter::parse("(uid=alice)")?))
///     .await?;
/// assert_eq!(result.entries()[0].first_str("cn"), Some("Alice Liddell"));
/// connection.unbind().await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct LdapClient {
    inner: Arc<Config>,
}

impl fmt::Debug for LdapClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LdapClient")
            .field("target", &self.inner.target)
            .field("tls_mode", &self.inner.tls_mode)
            .field("allow_cleartext_bind", &self.inner.allow_cleartext_bind)
            .finish_non_exhaustive()
    }
}

impl LdapClient {
    /// Start configuring a client for `host`.
    pub fn builder(host: impl Into<String>) -> LdapClientBuilder {
        LdapClientBuilder {
            host: host.into(),
            port: None,
            tls_mode: LdapTlsMode::StartTls,
            tls_options: TlsOptions::new(),
            server_name: None,
            timeouts: LdapTimeouts::new(),
            allow_cleartext_bind: false,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE,
            max_entries: DEFAULT_MAX_ENTRIES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_result_bytes: DEFAULT_MAX_RESULT_BYTES,
        }
    }

    /// Start configuring a client from an `ldap://host[:port]` (StartTLS)
    /// or `ldaps://host[:port]` URL.
    ///
    /// ```
    /// use legalis_net::ldap::LdapClient;
    ///
    /// let client = LdapClient::from_url("ldaps://ldap.example.org")?.build()?;
    /// assert!(format!("{client:?}").contains("ldaps://ldap.example.org:636"));
    /// # Ok::<(), legalis_net::NetError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] for another scheme, a missing host, or a
    /// URL with a path, query, or credentials.
    pub fn from_url(url: &str) -> Result<LdapClientBuilder, NetError> {
        let invalid = |reason: &str| NetError::InvalidUrl {
            url: crate::redact::redact_url(url),
            reason: reason.to_string(),
        };
        let parsed = reqwest::Url::parse(url).map_err(|e| invalid(&e.to_string()))?;
        let mode = match parsed.scheme() {
            "ldap" => LdapTlsMode::StartTls,
            "ldaps" => LdapTlsMode::Ldaps,
            _ => return Err(invalid("the scheme must be ldap or ldaps")),
        };
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(invalid("credentials do not belong in the URL"));
        }
        if !matches!(parsed.path(), "" | "/") || parsed.query().is_some() {
            return Err(invalid(
                "LDAP URLs with a DN or query are not supported here",
            ));
        }
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| invalid("the URL has no host"))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let mut builder = Self::builder(host).tls_mode(mode);
        if let Some(port) = parsed.port() {
            builder = builder.port(port);
        }
        Ok(builder)
    }

    /// Open a connection: TCP, then TLS (LDAPS) or the StartTLS upgrade,
    /// as configured.
    ///
    /// # Errors
    ///
    /// [`NetError::Transport`] / [`NetError::Timeout`] for connection and
    /// handshake failures (including certificate rejection),
    /// [`LdapError::StartTlsUnavailable`] when the server refuses
    /// StartTLS, [`NetError::Protocol`] for a malformed reply.
    pub async fn connect(&self) -> Result<LdapConnection, NetError> {
        let config = &self.inner;
        let tcp = connect(
            &config.host,
            config.port,
            config.timeouts.connect_timeout(),
            &config.target,
        )
        .await?;
        let stream = match (&config.tls, config.tls_mode) {
            (Some(tls), LdapTlsMode::Ldaps) => {
                start_tls(
                    tcp,
                    &config.server_name,
                    Arc::clone(tls),
                    config.timeouts.tls_handshake_timeout(),
                    &config.target,
                )
                .await?
            }
            _ => Stream::Plain(tcp),
        };
        let mut connection = LdapConnection {
            reader: BufReader::new(stream),
            config: Arc::clone(&self.inner),
            next_id: 1,
            poisoned: false,
        };
        if config.tls_mode == LdapTlsMode::StartTls {
            connection = connection.start_tls().await?;
        }
        tracing::debug!(target = %config.target, tls = connection.is_tls(), "LDAP connection open");
        Ok(connection)
    }
}

/// One LDAP connection. Operations run one at a time; each has the
/// operation deadline of [`LdapTimeouts`]. After a transport error, a
/// timeout, a malformed reply or a Notice of Disconnection, the connection
/// refuses further operations.
pub struct LdapConnection {
    reader: BufReader<Stream>,
    config: Arc<Config>,
    next_id: i32,
    poisoned: bool,
}

impl fmt::Debug for LdapConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LdapConnection")
            .field("target", &self.config.target)
            .field("tls", &self.is_tls())
            .field("poisoned", &self.poisoned)
            .finish_non_exhaustive()
    }
}

impl LdapConnection {
    /// Whether the connection runs over TLS.
    pub fn is_tls(&self) -> bool {
        self.reader.get_ref().is_tls()
    }

    fn take_id(&mut self) -> i32 {
        let id = self.next_id;
        self.next_id = if id == i32::MAX { 1 } else { id + 1 };
        id
    }

    fn check_usable(&self) -> Result<(), NetError> {
        if self.poisoned {
            Err(NetError::protocol(
                "the LDAP connection failed earlier and cannot be reused",
            ))
        } else {
            Ok(())
        }
    }

    async fn send(&mut self, message: &LdapMessage) -> Result<(), NetError> {
        let bytes = message.encode();
        let target = self.config.target.clone();
        let stream = self.reader.get_mut();
        stream
            .write_all(&bytes)
            .await
            .map_err(|e| transport(&target, TransportKind::Io, e))?;
        stream
            .flush()
            .await
            .map_err(|e| transport(&target, TransportKind::Io, e))
    }

    /// Read one message. Unsolicited notifications (message ID 0) end the
    /// connection.
    async fn receive(&mut self) -> Result<LdapMessage, NetError> {
        self.receive_sized().await.map(|(message, _)| message)
    }

    /// Like [`Self::receive`], with the encoded size of the message.
    async fn receive_sized(&mut self) -> Result<(LdapMessage, usize), NetError> {
        let target = self.config.target.clone();
        let frame = read_frame(&mut self.reader, self.config.max_message_size)
            .await
            .map_err(|e| match e {
                FrameError::Io(e) => transport(&target, TransportKind::Io, e),
                FrameError::Closed => transport(
                    &target,
                    TransportKind::Io,
                    io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the LDAP server closed the connection",
                    ),
                ),
                FrameError::Malformed(reason) => {
                    NetError::protocol(format!("malformed LDAP message: {reason}"))
                }
                FrameError::TooLarge(limit) => LdapError::ResultTooLarge {
                    what: "bytes",
                    limit,
                }
                .into(),
            })?;
        let size = frame.len();
        let message = LdapMessage::decode(&frame)
            .map_err(|e| NetError::protocol(format!("malformed LDAP message: {e}")))?;
        if message.id == 0 {
            if let ProtocolOp::ExtendedResponse { result, name, .. } = &message.op
                && name
                    .as_deref()
                    .is_none_or(|n| n == NOTICE_OF_DISCONNECTION_OID)
            {
                return Err(LdapError::Disconnected {
                    code: ResultCode::from_u32(result.code),
                    message: result.message.clone(),
                }
                .into());
            }
            return Err(NetError::protocol("unexpected unsolicited LDAP message"));
        }
        Ok((message, size))
    }

    /// Run `operation` under the operation deadline; any failure other than
    /// a server result poisons the connection.
    async fn guarded<T>(
        &mut self,
        step: &str,
        operation: impl AsyncFnOnce(&mut Self) -> Result<T, NetError>,
    ) -> Result<T, NetError> {
        self.check_usable()?;
        let limit = self.config.timeouts.operation_timeout();
        let target = self.config.target.clone();
        let result = deadline(limit, &target, step, operation(self)).await;
        if let Err(e) = &result {
            let server_answer = matches!(
                e.as_ldap(),
                Some(
                    LdapError::Operation { .. }
                        | LdapError::Referral { .. }
                        | LdapError::StartTlsUnavailable { .. }
                )
            );
            if !server_answer {
                self.poisoned = true;
            }
        }
        result
    }

    /// Run the StartTLS extended operation, then the TLS handshake.
    async fn start_tls(mut self) -> Result<Self, NetError> {
        let id = self.take_id();
        let result = self
            .guarded("StartTLS", async |conn: &mut Self| {
                conn.send(&LdapMessage::new(
                    id,
                    ProtocolOp::ExtendedRequest {
                        name: START_TLS_OID.to_string(),
                        value: None,
                    },
                ))
                .await?;
                let reply = conn.receive().await?;
                expect_id(&reply, id)?;
                match reply.op {
                    ProtocolOp::ExtendedResponse { result, .. } => Ok(result),
                    _ => Err(NetError::protocol(
                        "expected an extended response to StartTLS",
                    )),
                }
            })
            .await?;
        if result.code != 0 {
            return Err(LdapError::StartTlsUnavailable {
                code: ResultCode::from_u32(result.code),
            }
            .into());
        }
        if !self.reader.buffer().is_empty() {
            // Bytes sent before the handshake could have been injected by
            // an attacker and would be read as if they came over TLS.
            return Err(NetError::protocol(
                "the LDAP server sent data after the StartTLS response",
            ));
        }
        let Self {
            reader,
            config,
            next_id,
            ..
        } = self;
        let Some(tls) = config.tls.clone() else {
            return Err(NetError::not_configured("TLS settings for StartTLS"));
        };
        let Stream::Plain(tcp) = reader.into_inner() else {
            return Err(NetError::protocol("StartTLS on a TLS connection"));
        };
        let stream = start_tls(
            tcp,
            &config.server_name,
            tls,
            config.timeouts.tls_handshake_timeout(),
            &config.target,
        )
        .await?;
        Ok(Self {
            reader: BufReader::new(stream),
            config,
            next_id,
            poisoned: false,
        })
    }

    /// Simple bind (RFC 4511 section 4.2) as `credentials`.
    ///
    /// The password is sent only over TLS, unless clear-text binds were
    /// allowed explicitly. Credentials cannot hold an empty password or DN
    /// ([`LdapCredentials::simple`]), so an unauthenticated or anonymous
    /// bind can never be mistaken for a login.
    ///
    /// # Errors
    ///
    /// [`LdapError::CleartextBindRefused`] (nothing sent);
    /// [`LdapError::Operation`] with the server's result code, for example
    /// [`ResultCode::InvalidCredentials`]; [`LdapError::Referral`];
    /// transport, timeout and protocol errors.
    pub async fn bind(&mut self, credentials: &LdapCredentials) -> Result<(), NetError> {
        self.check_usable()?;
        if !self.is_tls() && !self.config.allow_cleartext_bind {
            return Err(LdapError::CleartextBindRefused.into());
        }
        if credentials.password().is_empty() || credentials.dn().trim().is_empty() {
            return Err(LdapError::EmptyPassword.into());
        }
        let id = self.take_id();
        let request = LdapMessage::new(
            id,
            ProtocolOp::BindRequest {
                version: 3,
                name: credentials.dn().to_string(),
                auth: BindAuth::Simple(credentials.password().as_bytes().to_vec()),
            },
        );
        tracing::debug!(target = %self.config.target, dn = credentials.dn(), "LDAP simple bind");
        let result = self
            .guarded("bind", async |conn: &mut Self| {
                conn.send(&request).await?;
                let reply = conn.receive().await?;
                expect_id(&reply, id)?;
                match reply.op {
                    ProtocolOp::BindResponse(result) => Ok(result),
                    _ => Err(NetError::protocol("expected a bind response")),
                }
            })
            .await?;
        check_result(result, LdapOperation::Bind)
    }

    /// Search (RFC 4511 section 4.5).
    ///
    /// # Errors
    ///
    /// [`LdapError::Operation`] for a result code other than success (for
    /// example [`ResultCode::SizeLimitExceeded`] or
    /// [`ResultCode::NoSuchObject`]); [`LdapError::Referral`];
    /// [`LdapError::ResultTooLarge`] beyond the client's entry, reference,
    /// message or result-size limit; transport, timeout and protocol
    /// errors.
    pub async fn search(&mut self, request: &SearchRequest) -> Result<SearchResult, NetError> {
        let id = self.take_id();
        let message = LdapMessage::new(
            id,
            ProtocolOp::SearchRequest(Box::new(SearchPdu {
                base: request.base.clone(),
                scope: request.scope.code(),
                deref: request.deref.code(),
                size_limit: request.size_limit,
                time_limit: request.time_limit_seconds(),
                types_only: request.types_only,
                filter: request.filter.clone(),
                attributes: request.attributes.clone(),
            })),
        );
        tracing::debug!(
            target = %self.config.target,
            base = %request.base,
            filter = %request.filter,
            "LDAP search"
        );
        let max_entries = self.config.max_entries;
        let max_references = self.config.max_references;
        let max_result_bytes = self.config.max_result_bytes;
        let (result, outcome) = self
            .guarded("search", async |conn: &mut Self| {
                conn.send(&message).await?;
                let mut outcome = SearchResult::default();
                let mut result_bytes = 0_usize;
                loop {
                    let (reply, size) = conn.receive_sized().await?;
                    expect_id(&reply, id)?;
                    if matches!(
                        reply.op,
                        ProtocolOp::SearchResultEntry { .. } | ProtocolOp::SearchResultReference(_)
                    ) {
                        result_bytes = result_bytes.saturating_add(size);
                        if result_bytes > max_result_bytes {
                            return Err(LdapError::ResultTooLarge {
                                what: "result bytes",
                                limit: max_result_bytes,
                            }
                            .into());
                        }
                    }
                    match reply.op {
                        ProtocolOp::SearchResultEntry { dn, attributes } => {
                            if outcome.entries.len() >= max_entries {
                                return Err(LdapError::ResultTooLarge {
                                    what: "entries",
                                    limit: max_entries,
                                }
                                .into());
                            }
                            let attributes = attributes
                                .into_iter()
                                .map(|(name, values)| Attribute::new(name, values))
                                .collect();
                            outcome.entries.push(SearchEntry::new(dn, attributes));
                        }
                        ProtocolOp::SearchResultReference(uris) => {
                            if outcome.references.len().saturating_add(uris.len()) > max_references
                            {
                                return Err(LdapError::ResultTooLarge {
                                    what: "references",
                                    limit: max_references,
                                }
                                .into());
                            }
                            outcome.references.extend(uris);
                        }
                        ProtocolOp::SearchResultDone(result) => return Ok((result, outcome)),
                        _ => return Err(NetError::protocol("unexpected reply to a search")),
                    }
                }
            })
            .await?;
        check_result(result, LdapOperation::Search)?;
        Ok(outcome)
    }

    /// Send an unbind request and close the connection.
    ///
    /// # Errors
    ///
    /// Transport errors while sending; the connection is closed either way.
    pub async fn unbind(mut self) -> Result<(), NetError> {
        if self.poisoned {
            return Ok(());
        }
        let id = self.take_id();
        let limit = self.config.timeouts.operation_timeout();
        let target = self.config.target.clone();
        deadline(limit, &target, "unbind", async {
            self.send(&LdapMessage::new(id, ProtocolOp::UnbindRequest))
                .await?;
            let _ = self.reader.get_mut().shutdown().await;
            Ok(())
        })
        .await
    }
}

fn expect_id(reply: &LdapMessage, id: i32) -> Result<(), NetError> {
    if reply.id == id {
        Ok(())
    } else {
        Err(NetError::protocol(format!(
            "LDAP reply for message {} while waiting for {id}",
            reply.id
        )))
    }
}

/// Map a result to `Ok` (success) or a typed error.
fn check_result(result: LdapResult, operation: LdapOperation) -> Result<(), NetError> {
    let code = ResultCode::from_u32(result.code);
    match code {
        ResultCode::Success => Ok(()),
        ResultCode::Referral => Err(LdapError::Referral {
            operation,
            uris: result.referral,
        }
        .into()),
        code => Err(LdapError::Operation {
            operation,
            code,
            matched_dn: result.matched_dn,
            message: result.message,
        }
        .into()),
    }
}

enum FrameError {
    Io(io::Error),
    Closed,
    Malformed(&'static str),
    TooLarge(usize),
}

/// Read one BER element (an `LDAPMessage`) of at most `max` content bytes.
async fn read_frame(reader: &mut BufReader<Stream>, max: usize) -> Result<Vec<u8>, FrameError> {
    let mut frame = Vec::with_capacity(16);
    let header = loop {
        let mut byte = [0_u8; 1];
        let n = reader.read(&mut byte).await.map_err(FrameError::Io)?;
        if n == 0 {
            return Err(if frame.is_empty() {
                FrameError::Closed
            } else {
                FrameError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed inside a message header",
                ))
            });
        }
        frame.push(byte[0]);
        match parse_header(&frame, Rules::Ber) {
            Ok(Some(header)) => break header,
            Ok(None) => {}
            Err(reason) => return Err(FrameError::Malformed(reason)),
        }
    };
    if header.content_len > max {
        return Err(FrameError::TooLarge(max));
    }
    frame.resize(header.header_len + header.content_len, 0);
    reader
        .read_exact(&mut frame[header.header_len..])
        .await
        .map_err(FrameError::Io)?;
    Ok(frame)
}
