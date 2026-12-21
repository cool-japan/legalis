//! The memcached client: connection management and the commands.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

use super::error::MemcachedError;
use super::protocol::{error_line, excerpt, read_values, reply_line, validate_key};
use super::types::{
    CasOutcome, Expiry, Item, MemcachedCredentials, MemcachedTimeouts, StoreOptions,
};
use crate::error::{NetError, TransportKind};
use crate::http::{Clock, SystemClock};
use crate::stream::{Stream, connect, deadline, start_tls, transport};
use crate::tls::TlsOptions;

/// The default memcached port.
pub const DEFAULT_PORT: u16 = 11211;
/// Default value size limit: memcached's default item size limit (1 MiB).
pub const DEFAULT_MAX_VALUE_SIZE: usize = 1024 * 1024;
/// Keys per `get` command in a multi-get.
const KEYS_PER_GET: usize = 100;

/// Builder for [`MemcachedClient`].
#[derive(Clone)]
pub struct MemcachedClientBuilder {
    host: String,
    port: u16,
    tls: Option<TlsOptions>,
    server_name: Option<String>,
    credentials: Option<MemcachedCredentials>,
    allow_auth_without_tls: bool,
    timeouts: MemcachedTimeouts,
    max_value_size: usize,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for MemcachedClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemcachedClientBuilder")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls.is_some())
            .field("credentials", &self.credentials)
            .field("allow_auth_without_tls", &self.allow_auth_without_tls)
            .finish_non_exhaustive()
    }
}

impl MemcachedClientBuilder {
    /// Connect with TLS (memcached 1.5.13+ built with TLS support),
    /// trusting the roots in `options`.
    pub fn tls(mut self, options: TlsOptions) -> Self {
        self.tls = Some(options);
        self
    }

    /// The name the server certificate must match (default: the host).
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// Authenticate each new connection (memcached ASCII authentication,
    /// server started with `-Y`). The password crosses the wire as part of
    /// a `set` command, so credentials need [`Self::tls`] unless
    /// [`Self::allow_auth_without_tls`] is set.
    pub fn credentials(mut self, credentials: MemcachedCredentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Allow [`Self::credentials`] over a connection without TLS. Off by
    /// default: the password would cross the network in clear text. Only
    /// for loopback test servers or networks protected by other means.
    pub fn allow_auth_without_tls(mut self, allow: bool) -> Self {
        self.allow_auth_without_tls = allow;
        self
    }

    /// Connect, handshake and per-operation limits.
    pub fn timeouts(mut self, timeouts: MemcachedTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Largest value stored or accepted from the server (default
    /// [`DEFAULT_MAX_VALUE_SIZE`]).
    pub fn max_value_size(mut self, bytes: usize) -> Self {
        self.max_value_size = bytes;
        self
    }

    /// The clock used to turn expiries longer than 30 days into absolute
    /// times (default: system time).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Build the client. No connection is made until the first command.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty host;
    /// [`MemcachedError::AuthRequiresTls`] for credentials without TLS
    /// (unless allowed); the errors of [`TlsOptions::client_config`].
    pub fn build(self) -> Result<MemcachedClient, NetError> {
        if self.host.trim().is_empty() {
            return Err(NetError::not_configured("memcached server host"));
        }
        if self.credentials.is_some() && self.tls.is_none() && !self.allow_auth_without_tls {
            return Err(MemcachedError::AuthRequiresTls.into());
        }
        let tls = match &self.tls {
            Some(options) => Some(Arc::new(options.client_config(&[])?)),
            None => None,
        };
        let scheme = if tls.is_some() {
            "memcached+tls"
        } else {
            "memcached"
        };
        let target = format!("{scheme}://{}:{}", self.host, self.port);
        let server_name = self.server_name.unwrap_or_else(|| self.host.clone());
        Ok(MemcachedClient {
            inner: Arc::new(Inner {
                host: self.host,
                port: self.port,
                tls,
                server_name,
                credentials: self.credentials,
                timeouts: self.timeouts,
                max_value_size: self.max_value_size,
                clock: self.clock,
                target,
                connection: Mutex::new(None),
            }),
        })
    }
}

struct Inner {
    host: String,
    port: u16,
    tls: Option<Arc<rustls::ClientConfig>>,
    server_name: String,
    credentials: Option<MemcachedCredentials>,
    timeouts: MemcachedTimeouts,
    max_value_size: usize,
    clock: Arc<dyn Clock>,
    target: String,
    connection: Mutex<Option<BufReader<Stream>>>,
}

enum Expect<'k> {
    Values { keys: &'k [&'k str], cas: bool },
    Line,
}

enum Answer {
    Values(Vec<(String, Item)>),
    Line(String),
}

/// A memcached text-protocol client over one persistent connection.
///
/// Commands are serialised on the connection. When a command fails in a
/// way that leaves the connection in an unknown state (I/O error, timeout,
/// malformed or error reply), the connection is closed and the next
/// command opens a new one. Keys are validated so they cannot inject
/// commands, values are capped in both directions, and every operation has
/// a deadline.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::memcached::{MemcachedClient, StoreOptions};
/// use legalis_net::test_util::memcached::MockMemcachedServer;
///
/// let server = MockMemcachedServer::start()?;
/// let cache = MemcachedClient::builder("127.0.0.1", server.port()).build()?;
/// cache.set("statute:42", b"{\"title\":\"...\"}", StoreOptions::new()).await?;
/// let item = cache.get("statute:42").await?.ok_or("cached")?;
/// assert_eq!(item.value(), b"{\"title\":\"...\"}");
/// assert_eq!(cache.incr("hits", 1).await?, None, "no such counter");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct MemcachedClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for MemcachedClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemcachedClient")
            .field("target", &self.inner.target)
            .field("credentials", &self.inner.credentials)
            .finish_non_exhaustive()
    }
}

fn unexpected(command: &str, line: &str) -> NetError {
    NetError::protocol(format!(
        "unexpected memcached reply to {command}: {:?}",
        excerpt(line)
    ))
}

impl MemcachedClient {
    /// Start configuring a client for `host:port` (usually
    /// [`DEFAULT_PORT`]).
    pub fn builder(host: impl Into<String>, port: u16) -> MemcachedClientBuilder {
        MemcachedClientBuilder {
            host: host.into(),
            port,
            tls: None,
            server_name: None,
            credentials: None,
            allow_auth_without_tls: false,
            timeouts: MemcachedTimeouts::new(),
            max_value_size: DEFAULT_MAX_VALUE_SIZE,
            clock: Arc::new(SystemClock),
        }
    }

    async fn open(&self) -> Result<BufReader<Stream>, NetError> {
        let inner = &self.inner;
        let tcp = connect(
            &inner.host,
            inner.port,
            inner.timeouts.connect_timeout(),
            &inner.target,
        )
        .await?;
        let stream = match &inner.tls {
            Some(tls) => {
                start_tls(
                    tcp,
                    &inner.server_name,
                    tls.clone(),
                    inner.timeouts.tls_handshake_timeout(),
                    &inner.target,
                )
                .await?
            }
            None => Stream::Plain(tcp),
        };
        let mut reader = BufReader::new(stream);
        if let Some(credentials) = &inner.credentials {
            deadline(
                inner.timeouts.operation_timeout(),
                &inner.target,
                "authentication",
                self.authenticate(&mut reader, credentials),
            )
            .await?;
        }
        Ok(reader)
    }

    /// Probe with `version` first: a server that does not require
    /// authentication answers it, and then the credentials are not sent at
    /// all (on such a server the authentication `set` would store them as
    /// an ordinary item).
    async fn authenticate(
        &self,
        reader: &mut BufReader<Stream>,
        credentials: &MemcachedCredentials,
    ) -> Result<(), NetError> {
        let target = &self.inner.target;
        write_all(reader, b"version\r\n", target).await?;
        let probe = reply_line(reader, target).await?;
        if probe.starts_with("VERSION ") {
            tracing::debug!(server = %target, "memcached server does not require authentication");
            return Ok(());
        }
        if probe != "CLIENT_ERROR unauthenticated" {
            return Err(error_line(&probe).unwrap_or_else(|| unexpected("version", &probe)));
        }
        let secret = credentials.auth_line();
        let mut request = format!("set legalis-auth 0 0 {}\r\n", secret.len()).into_bytes();
        request.extend_from_slice(secret.as_bytes());
        request.extend_from_slice(b"\r\n");
        write_all(reader, &request, target).await?;
        let reply = reply_line(reader, target).await?;
        if reply == "STORED" {
            return Ok(());
        }
        if let Some(message) = reply.strip_prefix("CLIENT_ERROR") {
            return Err(MemcachedError::AuthenticationFailed {
                message: message.trim().to_string(),
            }
            .into());
        }
        Err(error_line(&reply).unwrap_or_else(|| unexpected("authentication", &reply)))
    }

    async fn exchange(
        &self,
        command: &str,
        request: &[u8],
        expect: Expect<'_>,
    ) -> Result<Answer, NetError> {
        let inner = &self.inner;
        let mut slot = inner.connection.lock().await;
        if slot.is_none() {
            *slot = Some(self.open().await?);
        }
        let Some(reader) = slot.as_mut() else {
            return Err(NetError::protocol("no memcached connection"));
        };
        let result = deadline(
            inner.timeouts.operation_timeout(),
            &inner.target,
            command,
            async {
                write_all(reader, request, &inner.target).await?;
                match expect {
                    Expect::Values { keys, cas } => {
                        read_values(reader, &inner.target, keys, inner.max_value_size, cas)
                            .await
                            .map(Answer::Values)
                    }
                    Expect::Line => {
                        let line = reply_line(reader, &inner.target).await?;
                        match error_line(&line) {
                            Some(err) => Err(err),
                            None => Ok(Answer::Line(line)),
                        }
                    }
                }
            },
        )
        .await;
        if result.is_err() {
            // The connection may hold half a reply; never reuse it.
            *slot = None;
        }
        result
    }

    async fn line(&self, command: &str, request: &[u8]) -> Result<String, NetError> {
        match self.exchange(command, request, Expect::Line).await? {
            Answer::Line(line) => Ok(line),
            Answer::Values(_) => Err(NetError::protocol("unexpected memcached values")),
        }
    }

    async fn retrieve(&self, keys: &[&str], cas: bool) -> Result<HashMap<String, Item>, NetError> {
        for key in keys {
            validate_key(key)?;
        }
        let mut unique: Vec<&str> = Vec::with_capacity(keys.len());
        for key in keys {
            if !unique.contains(key) {
                unique.push(key);
            }
        }
        let verb = if cas { "gets" } else { "get" };
        let mut found = HashMap::new();
        for batch in unique.chunks(KEYS_PER_GET) {
            let request = format!("{verb} {}\r\n", batch.join(" "));
            let answer = self
                .exchange(
                    verb,
                    request.as_bytes(),
                    Expect::Values { keys: batch, cas },
                )
                .await?;
            if let Answer::Values(items) = answer {
                found.extend(items);
            }
        }
        Ok(found)
    }

    /// Read `key`; `None` when it does not exist.
    ///
    /// # Errors
    ///
    /// [`NetError::Memcached`] for an invalid key or an error reply,
    /// [`NetError::Transport`], [`NetError::Timeout`], and
    /// [`NetError::Protocol`] for malformed replies or values above the
    /// size limit.
    pub async fn get(&self, key: &str) -> Result<Option<Item>, NetError> {
        Ok(self.retrieve(&[key], false).await?.remove(key))
    }

    /// Read `key` with its CAS token.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn gets(&self, key: &str) -> Result<Option<Item>, NetError> {
        Ok(self.retrieve(&[key], true).await?.remove(key))
    }

    /// Read several keys at once; missing keys are absent from the map.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn get_multi(&self, keys: &[&str]) -> Result<HashMap<String, Item>, NetError> {
        self.retrieve(keys, false).await
    }

    /// Read several keys with their CAS tokens.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn gets_multi(&self, keys: &[&str]) -> Result<HashMap<String, Item>, NetError> {
        self.retrieve(keys, true).await
    }

    fn storage_request(
        &self,
        verb: &str,
        key: &str,
        value: &[u8],
        options: StoreOptions,
        cas: Option<u64>,
    ) -> Result<Vec<u8>, NetError> {
        validate_key(key)?;
        if value.len() > self.inner.max_value_size {
            return Err(MemcachedError::ValueTooLarge {
                size: u64::try_from(value.len()).unwrap_or(u64::MAX),
                limit: u64::try_from(self.inner.max_value_size).unwrap_or(u64::MAX),
            }
            .into());
        }
        let exptime = options
            .expiry_value()
            .exptime(self.inner.clock.wall_time())?;
        let mut line = format!(
            "{verb} {key} {} {exptime} {}",
            options.flags_value(),
            value.len()
        );
        if let Some(cas) = cas {
            line.push_str(&format!(" {cas}"));
        }
        line.push_str("\r\n");
        let mut request = line.into_bytes();
        request.extend_from_slice(value);
        request.extend_from_slice(b"\r\n");
        Ok(request)
    }

    async fn store(
        &self,
        verb: &str,
        key: &str,
        value: &[u8],
        options: StoreOptions,
    ) -> Result<bool, NetError> {
        let request = self.storage_request(verb, key, value, options, None)?;
        let line = self.line(verb, &request).await?;
        match line.as_str() {
            "STORED" => Ok(true),
            "NOT_STORED" => Ok(false),
            _ => Err(unexpected(verb, &line)),
        }
    }

    /// Store `value` under `key` unconditionally.
    ///
    /// # Errors
    ///
    /// [`NetError::Memcached`] for an invalid key, a value above the
    /// limit, or an error reply; transport, timeout and protocol errors as
    /// for [`Self::get`].
    pub async fn set(
        &self,
        key: &str,
        value: &[u8],
        options: StoreOptions,
    ) -> Result<(), NetError> {
        if self.store("set", key, value, options).await? {
            Ok(())
        } else {
            Err(NetError::protocol("memcached answered NOT_STORED to set"))
        }
    }

    /// Store only if `key` does not exist; `false` when it does.
    ///
    /// # Errors
    ///
    /// As [`Self::set`].
    pub async fn add(
        &self,
        key: &str,
        value: &[u8],
        options: StoreOptions,
    ) -> Result<bool, NetError> {
        self.store("add", key, value, options).await
    }

    /// Store only if `key` exists; `false` when it does not.
    ///
    /// # Errors
    ///
    /// As [`Self::set`].
    pub async fn replace(
        &self,
        key: &str,
        value: &[u8],
        options: StoreOptions,
    ) -> Result<bool, NetError> {
        self.store("replace", key, value, options).await
    }

    /// Append to an existing value; `false` when `key` does not exist.
    ///
    /// # Errors
    ///
    /// As [`Self::set`].
    pub async fn append(&self, key: &str, value: &[u8]) -> Result<bool, NetError> {
        self.store("append", key, value, StoreOptions::new()).await
    }

    /// Prepend to an existing value; `false` when `key` does not exist.
    ///
    /// # Errors
    ///
    /// As [`Self::set`].
    pub async fn prepend(&self, key: &str, value: &[u8]) -> Result<bool, NetError> {
        self.store("prepend", key, value, StoreOptions::new()).await
    }

    /// Store only if the item still has CAS token `cas` (from
    /// [`Self::gets`]).
    ///
    /// # Errors
    ///
    /// As [`Self::set`].
    pub async fn cas(
        &self,
        key: &str,
        value: &[u8],
        cas: u64,
        options: StoreOptions,
    ) -> Result<CasOutcome, NetError> {
        let request = self.storage_request("cas", key, value, options, Some(cas))?;
        let line = self.line("cas", &request).await?;
        match line.as_str() {
            "STORED" => Ok(CasOutcome::Stored),
            "EXISTS" => Ok(CasOutcome::Exists),
            "NOT_FOUND" => Ok(CasOutcome::NotFound),
            _ => Err(unexpected("cas", &line)),
        }
    }

    /// Delete `key`; `false` when it did not exist.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn delete(&self, key: &str) -> Result<bool, NetError> {
        validate_key(key)?;
        let line = self
            .line("delete", format!("delete {key}\r\n").as_bytes())
            .await?;
        match line.as_str() {
            "DELETED" => Ok(true),
            "NOT_FOUND" => Ok(false),
            _ => Err(unexpected("delete", &line)),
        }
    }

    async fn counter(&self, verb: &str, key: &str, delta: u64) -> Result<Option<u64>, NetError> {
        validate_key(key)?;
        let line = self
            .line(verb, format!("{verb} {key} {delta}\r\n").as_bytes())
            .await?;
        if line == "NOT_FOUND" {
            return Ok(None);
        }
        if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
            return Err(unexpected(verb, &line));
        }
        line.parse::<u64>()
            .map(Some)
            .map_err(|_| unexpected(verb, &line))
    }

    /// Add `delta` to a decimal counter (wrapping at 2^64); `None` when
    /// `key` does not exist.
    ///
    /// # Errors
    ///
    /// [`NetError::Memcached`] (`ClientError`) when the value is not a
    /// number; otherwise as [`Self::get`].
    pub async fn incr(&self, key: &str, delta: u64) -> Result<Option<u64>, NetError> {
        self.counter("incr", key, delta).await
    }

    /// Subtract `delta` from a decimal counter (stopping at 0); `None` when
    /// `key` does not exist.
    ///
    /// # Errors
    ///
    /// As [`Self::incr`].
    pub async fn decr(&self, key: &str, delta: u64) -> Result<Option<u64>, NetError> {
        self.counter("decr", key, delta).await
    }

    /// Change the expiry of `key`; `false` when it does not exist.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn touch(&self, key: &str, expiry: Expiry) -> Result<bool, NetError> {
        validate_key(key)?;
        let exptime = expiry.exptime(self.inner.clock.wall_time())?;
        let line = self
            .line("touch", format!("touch {key} {exptime}\r\n").as_bytes())
            .await?;
        match line.as_str() {
            "TOUCHED" => Ok(true),
            "NOT_FOUND" => Ok(false),
            _ => Err(unexpected("touch", &line)),
        }
    }

    /// Invalidate every item, now or after `delay`.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn flush_all(&self, delay: Option<std::time::Duration>) -> Result<(), NetError> {
        let request = match delay {
            Some(delay) => format!("flush_all {}\r\n", delay.as_secs()),
            None => "flush_all\r\n".to_string(),
        };
        let line = self.line("flush_all", request.as_bytes()).await?;
        if line == "OK" {
            Ok(())
        } else {
            Err(unexpected("flush_all", &line))
        }
    }

    /// The server version.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn version(&self) -> Result<String, NetError> {
        let line = self.line("version", b"version\r\n").await?;
        line.strip_prefix("VERSION ")
            .map(str::to_string)
            .ok_or_else(|| unexpected("version", &line))
    }
}

async fn write_all(
    reader: &mut BufReader<Stream>,
    bytes: &[u8],
    target: &str,
) -> Result<(), NetError> {
    let stream = reader.get_mut();
    stream
        .write_all(bytes)
        .await
        .map_err(|e| transport(target, TransportKind::Io, e))?;
    stream
        .flush()
        .await
        .map_err(|e| transport(target, TransportKind::Io, e))
}
