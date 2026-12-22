//! The Redis client: configuration, the shared connection, the generic
//! command call, pipelines, and reconnection under the retry policy.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use super::codec::{ReplyLimits, encode_command};
use super::command::{Command, Pipeline};
use super::config::{NegotiatedProtocol, Protocol, RedisCredentials, RedisTimeouts, parse_url};
use super::connection::{Connection, Settings};
use super::error::{RedisError, ServerError};
use super::pubsub::Subscriber;
use super::value::Value;
use crate::error::{NetError, TimeoutScope};
use crate::http::{Clock, OsRandom, RandomSource, RetryPolicy, SystemClock};
use crate::stream::deadline;
use crate::tls::TlsOptions;

/// Builder for [`RedisClient`].
#[derive(Clone)]
pub struct RedisClientBuilder {
    host: String,
    port: u16,
    tls: Option<TlsOptions>,
    server_name: Option<String>,
    credentials: Option<RedisCredentials>,
    allow_auth_without_tls: bool,
    database: u32,
    protocol: Protocol,
    client_name: Option<String>,
    timeouts: RedisTimeouts,
    limits: ReplyLimits,
    retry: RetryPolicy,
    clock: Arc<dyn Clock>,
    random: Arc<dyn RandomSource>,
}

impl fmt::Debug for RedisClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedisClientBuilder")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls.is_some())
            .field("credentials", &self.credentials)
            .field("database", &self.database)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl RedisClientBuilder {
    /// Connect with TLS, trusting the roots in `options` (the
    /// post-quantum key-exchange policy of `options` applies).
    pub fn tls(mut self, options: TlsOptions) -> Self {
        self.tls = Some(options);
        self
    }

    /// The name the server certificate must match (default: the host).
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// Authenticate every new connection. Credentials need [`Self::tls`]
    /// unless [`Self::allow_auth_without_tls`] is set.
    pub fn credentials(mut self, credentials: RedisCredentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Allow [`Self::credentials`] on a connection without TLS. Off by
    /// default: the password would cross the network in clear text. Only
    /// for loopback servers or networks protected by other means.
    pub fn allow_auth_without_tls(mut self, allow: bool) -> Self {
        self.allow_auth_without_tls = allow;
        self
    }

    /// The database selected on every connection (default 0).
    pub fn database(mut self, index: u32) -> Self {
        self.database = index;
        self
    }

    /// The RESP version (default [`Protocol::Resp2`]).
    pub fn protocol(mut self, protocol: Protocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// A connection name shown by `CLIENT LIST` (no spaces).
    pub fn client_name(mut self, name: impl Into<String>) -> Self {
        self.client_name = Some(name.into());
        self
    }

    /// Connect, handshake and per-command limits.
    pub fn timeouts(mut self, timeouts: RedisTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Bounds on every reply.
    pub fn reply_limits(mut self, limits: ReplyLimits) -> Self {
        self.limits = limits;
        self
    }

    /// When failed commands are tried again on a new connection (default
    /// [`RetryPolicy::new`]: three attempts). Only commands that were not
    /// written yet, or that are idempotent, are ever sent again.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// The clock used for backoff pauses (default: system time).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The random source of backoff jitter (default: the OS CSPRNG).
    pub fn random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// Build the client. No connection is made until the first command.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty host;
    /// [`RedisError::AuthRequiresTls`] for credentials without TLS (unless
    /// allowed); [`RedisError::InvalidRequest`] for a client name with
    /// spaces; the errors of [`TlsOptions::client_config`].
    pub fn build(self) -> Result<RedisClient, NetError> {
        if self.host.trim().is_empty() {
            return Err(NetError::not_configured("Redis server host"));
        }
        if self.credentials.is_some() && self.tls.is_none() && !self.allow_auth_without_tls {
            return Err(RedisError::AuthRequiresTls.into());
        }
        if let Some(name) = &self.client_name
            && (name.is_empty() || name.bytes().any(|b| b <= b' ' || b == 0x7f))
        {
            return Err(
                RedisError::invalid("a client name must be non-empty without spaces").into(),
            );
        }
        let tls = match &self.tls {
            Some(options) => Some(Arc::new(options.client_config(&[])?)),
            None => None,
        };
        let scheme = if tls.is_some() { "rediss" } else { "redis" };
        let host_part = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let target = format!("{scheme}://{host_part}:{}/{}", self.port, self.database);
        let server_name = self.server_name.unwrap_or_else(|| self.host.clone());
        let settings = Settings {
            host: self.host,
            port: self.port,
            tls,
            server_name,
            credentials: self.credentials,
            database: self.database,
            protocol: self.protocol,
            client_name: self.client_name,
            timeouts: self.timeouts,
            limits: self.limits,
            target,
        };
        Ok(RedisClient {
            inner: Arc::new(Inner {
                settings,
                retry: self.retry,
                clock: self.clock,
                random: self.random,
                connection: Mutex::new(None),
            }),
        })
    }
}

pub(crate) struct Inner {
    pub(crate) settings: Settings,
    pub(crate) retry: RetryPolicy,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) random: Arc<dyn RandomSource>,
    connection: Mutex<Option<Connection>>,
}

/// A Redis client over one persistent connection (RESP2 or RESP3, plain or
/// TLS).
///
/// Commands and pipelines are serialised on the connection; clone the
/// client to share it (clones share the connection). The connection is
/// opened on first use and replaced after any failure. A connection whose
/// command was abandoned half-way (the caller's future was dropped, or a
/// deadline passed) is never reused, so a late reply can never be taken
/// for the answer to a later command.
///
/// # Deadlines
///
/// A command's deadline ([`Command::timeout`], [`Pipeline::timeout`], or
/// else the operation timeout of [`RedisTimeouts`]) covers the whole call:
/// waiting for the shared connection while another command uses it,
/// connecting, TLS and the handshake, every attempt and the pauses
/// between them. No retry starts that could not finish in time.
///
/// # Retries
///
/// A command is sent again on a new connection, under the
/// [`RetryPolicy`], only when the earlier attempt failed before anything
/// was written (connecting, TLS, handshake), or when it failed after
/// writing and the command is idempotent ([`Command::is_idempotent`]: the
/// read-only commands and those marked so), or when the server answered
/// with a transient error (`LOADING`, `BUSY`, `TRYAGAIN`, `MASTERDOWN`:
/// the command was not executed). Otherwise a failure after writing is
/// [`RedisError::OutcomeUnknown`]: the command may have run, and it was not
/// repeated.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::time::Duration;
/// use legalis_net::redis::{Command, RedisClient, SetOptions};
/// use legalis_net::test_util::resp::MockRedisServer;
///
/// let server = MockRedisServer::start()?;
/// let redis = RedisClient::from_url(&server.url())?;
/// redis.set("statute:42", b"{}", SetOptions::new().ex(Duration::from_secs(60))).await?;
/// assert_eq!(redis.get("statute:42").await?.as_deref(), Some(&b"{}"[..]));
/// // Any command through the generic call.
/// let reply = redis.call(Command::new("STRLEN").arg("statute:42")).await?;
/// assert_eq!(reply.as_i64(), Some(2));
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct RedisClient {
    pub(crate) inner: Arc<Inner>,
}

impl fmt::Debug for RedisClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedisClient")
            .field("target", &self.inner.settings.target)
            .field("credentials", &self.inner.settings.credentials)
            .finish_non_exhaustive()
    }
}

/// The time one call may take, across all of its attempts.
#[derive(Debug, Clone, Copy)]
struct Budget {
    end: tokio::time::Instant,
    limit: Duration,
}

impl Budget {
    fn remaining(&self) -> Duration {
        self.end
            .saturating_duration_since(tokio::time::Instant::now())
    }
}

/// A failed attempt and whether any byte of it reached the socket.
struct Failure {
    error: NetError,
    written: bool,
}

fn is_transient(error: &NetError) -> bool {
    match error {
        NetError::Transport { kind, .. } => kind.is_transient(),
        NetError::Timeout { .. } => true,
        _ => false,
    }
}

impl RedisClient {
    /// Start configuring a client for `host:port` (usually
    /// [`super::DEFAULT_PORT`]).
    pub fn builder(host: impl Into<String>, port: u16) -> RedisClientBuilder {
        RedisClientBuilder {
            host: host.into(),
            port,
            tls: None,
            server_name: None,
            credentials: None,
            allow_auth_without_tls: false,
            database: 0,
            protocol: Protocol::Resp2,
            client_name: None,
            timeouts: RedisTimeouts::new(),
            limits: ReplyLimits::new(),
            retry: RetryPolicy::new(),
            clock: Arc::new(SystemClock),
            random: Arc::new(OsRandom),
        }
    }

    /// A builder configured from
    /// `redis://[[user]:password@]host[:port][/db][?protocol=resp3]`;
    /// `rediss://` enables TLS with the default [`TlsOptions`] (public
    /// roots, post-quantum key exchange preferred). Percent-encoded user
    /// names and passwords are decoded.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] (the URL redacted) for another scheme, a
    /// missing host, a path that is not a database number, an unknown
    /// parameter, or a user name without a password.
    pub fn builder_from_url(url: &str) -> Result<RedisClientBuilder, NetError> {
        let parsed = parse_url(url)?;
        let mut builder = Self::builder(parsed.host, parsed.port).database(parsed.database);
        if parsed.tls {
            builder = builder.tls(TlsOptions::new());
        }
        if let Some(credentials) = parsed.credentials {
            builder = builder.credentials(credentials);
        }
        if let Some(protocol) = parsed.protocol {
            builder = builder.protocol(protocol);
        }
        Ok(builder)
    }

    /// [`Self::builder_from_url`] then [`RedisClientBuilder::build`].
    ///
    /// # Errors
    ///
    /// As both, notably [`RedisError::AuthRequiresTls`] for a `redis://`
    /// URL with a password.
    pub fn from_url(url: &str) -> Result<Self, NetError> {
        Self::builder_from_url(url)?.build()
    }

    /// The server as `redis://host:port/db` or `rediss://...` (no
    /// credentials).
    pub fn target(&self) -> &str {
        &self.inner.settings.target
    }

    /// A subscriber on its own connection (opened by the first
    /// subscription), with the same settings.
    pub fn subscriber(&self) -> Subscriber {
        Subscriber::new(Arc::clone(&self.inner))
    }

    /// The protocol the connection speaks, connecting if needed.
    ///
    /// # Errors
    ///
    /// The connection and handshake errors of [`Self::call`].
    pub async fn protocol(&self) -> Result<NegotiatedProtocol, NetError> {
        let mut slot = self.inner.connection.lock().await;
        let conn = self.ready(&mut slot).await.map_err(|f| f.error)?;
        Ok(conn.protocol())
    }

    async fn ready<'s>(
        &self,
        slot: &'s mut Option<Connection>,
    ) -> Result<&'s mut Connection, Failure> {
        if slot.as_ref().is_some_and(|c| c.busy || c.has_unread()) {
            tracing::debug!(
                server = %self.inner.settings.target,
                "discarding a connection abandoned in the middle of a command"
            );
            *slot = None;
        }
        if slot.as_mut().is_some_and(|c| !c.probe_idle()) {
            tracing::debug!(
                server = %self.inner.settings.target,
                "the idle connection was closed by the server; reconnecting"
            );
            *slot = None;
        }
        if slot.is_none() {
            let conn = Connection::open(&self.inner.settings)
                .await
                .map_err(|error| Failure {
                    error,
                    written: false,
                })?;
            *slot = Some(conn);
        }
        slot.as_mut().ok_or_else(|| Failure {
            error: NetError::protocol("no Redis connection"),
            written: false,
        })
    }

    /// One attempt within the call's budget: wait for the connection,
    /// open it if needed, send all commands and read one reply per command.
    async fn attempt(&self, commands: &[Command], budget: Budget) -> Result<Vec<Value>, Failure> {
        let target = &self.inner.settings.target;
        let step = match commands {
            [one] => one.upper_name(),
            _ => format!("pipeline of {}", commands.len()),
        };
        let expired = || Failure {
            error: wait_timeout(target, &step, budget.limit),
            written: false,
        };
        // Nothing is written before the connection is ready, so running out
        // of time here is a plain timeout, safe to report as not sent.
        let Ok(mut slot) = tokio::time::timeout_at(budget.end, self.inner.connection.lock()).await
        else {
            return Err(expired());
        };
        let conn = match tokio::time::timeout_at(budget.end, self.ready(&mut slot)).await {
            Ok(ready) => ready?,
            Err(_) => {
                // A half-opened connection is never kept.
                *slot = None;
                return Err(expired());
            }
        };
        let mut request = Vec::new();
        for command in commands {
            encode_command(command.parts(), &mut request);
        }
        let mut written = false;
        let remaining = budget.remaining();
        if remaining.is_zero() {
            return Err(expired());
        }
        let result = deadline(remaining, target, &step, async {
            conn.busy = true;
            written = true;
            conn.write(&request, target).await?;
            let mut replies = Vec::with_capacity(commands.len());
            for _ in commands {
                replies.push(conn.read_reply(target).await?);
            }
            conn.busy = false;
            Ok(replies)
        })
        .await;
        match result {
            Ok(replies) => Ok(replies),
            Err(error) => {
                // Half a reply may be in flight: never reuse it.
                *slot = None;
                let error = match error {
                    NetError::Timeout { .. } => wait_timeout(target, &step, budget.limit),
                    other => other,
                };
                Err(Failure { error, written })
            }
        }
    }

    /// Run `commands` with retries; one reply per command.
    async fn execute(
        &self,
        commands: &[Command],
        limit: Duration,
        idempotent: bool,
    ) -> Result<Vec<Value>, NetError> {
        let policy = &self.inner.retry;
        let clock = &self.inner.clock;
        let started = clock.now();
        let budget = Budget {
            end: tokio::time::Instant::now() + limit,
            limit,
        };
        let mut attempt: u32 = 1;
        loop {
            let (error, retry_safe) = match self.attempt(commands, budget).await {
                Ok(replies) => {
                    let transient = commands.len() == 1
                        && matches!(replies.first(), Some(Value::Error(e)) if e.is_transient());
                    if !transient {
                        return Ok(replies);
                    }
                    let server = match replies.into_iter().next() {
                        Some(Value::Error(e)) => e,
                        _ => ServerError::new("ERR transient"),
                    };
                    (RedisError::Server(server).into(), true)
                }
                Err(Failure { error, written }) => {
                    let safe = is_transient(&error) && (!written || idempotent);
                    if written && !idempotent && is_transient(&error) {
                        let command = match commands {
                            [one] => one.upper_name(),
                            _ => format!("pipeline of {} commands", commands.len()),
                        };
                        let cause = error.to_string();
                        let unknown: NetError =
                            RedisError::OutcomeUnknown { command, cause }.into();
                        return Err(wrap(attempt, unknown));
                    }
                    (error, safe)
                }
            };
            if !retry_safe || attempt >= policy.max_attempts_value() {
                return Err(wrap(attempt, error));
            }
            let pause = policy.backoff_delay(attempt, self.inner.random.as_ref());
            // No retry that could not finish within the call's deadline.
            if budget.remaining() <= pause {
                return Err(wrap(attempt, error));
            }
            if let Some(max) = policy.max_elapsed_value()
                && clock.now().saturating_duration_since(started) + pause >= max
            {
                return Err(wrap(attempt, error));
            }
            tracing::debug!(
                server = %self.inner.settings.target,
                attempt,
                error = %error,
                "retrying a Redis command on a new connection"
            );
            clock.sleep(pause).await;
            attempt += 1;
        }
    }

    /// Send any command and return its reply. An error reply becomes
    /// [`RedisError::Server`] (`NOAUTH` becomes
    /// [`RedisError::AuthenticationRequired`]).
    ///
    /// # Errors
    ///
    /// [`NetError::Redis`] for error replies, refused handshakes and
    /// [`RedisError::OutcomeUnknown`]; [`NetError::Transport`],
    /// [`NetError::Timeout`] (scope `Operation`, naming the command) and
    /// [`NetError::Protocol`] for malformed or oversized replies; wrapped
    /// in [`NetError::RetryExhausted`] when several attempts were made.
    pub async fn call(&self, command: Command) -> Result<Value, NetError> {
        let limit = command
            .timeout_value()
            .unwrap_or(self.inner.settings.timeouts.operation_timeout());
        let idempotent = command.is_idempotent();
        let commands = [command];
        let reply = self
            .execute(&commands, limit, idempotent)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| NetError::protocol("no Redis reply"))?;
        match reply {
            Value::Error(error) if error.code() == "NOAUTH" => {
                Err(RedisError::AuthenticationRequired.into())
            }
            Value::Error(error) => Err(RedisError::Server(error).into()),
            value => Ok(value),
        }
    }

    /// Send all commands of `pipeline` in one write and read their
    /// replies. Each command's error reply is reported in its own slot;
    /// the call fails only when the exchange itself fails.
    ///
    /// # Errors
    ///
    /// [`RedisError::InvalidRequest`] for an empty pipeline; otherwise as
    /// [`Self::call`] (a non-idempotent pipeline that lost its connection
    /// after writing is [`RedisError::OutcomeUnknown`]).
    pub async fn pipeline(
        &self,
        pipeline: &Pipeline,
    ) -> Result<Vec<Result<Value, ServerError>>, NetError> {
        if pipeline.is_empty() {
            return Err(RedisError::invalid("an empty pipeline").into());
        }
        let limit = pipeline
            .timeout_value()
            .unwrap_or(self.inner.settings.timeouts.operation_timeout());
        let replies = self
            .execute(pipeline.commands(), limit, pipeline.is_idempotent())
            .await?;
        Ok(replies
            .into_iter()
            .map(|v| match v {
                Value::Error(e) => Err(e),
                other => Ok(other),
            })
            .collect())
    }
}

fn wrap(attempts: u32, error: NetError) -> NetError {
    if attempts > 1 {
        NetError::RetryExhausted {
            attempts,
            last: Box::new(error),
        }
    } else {
        error
    }
}

/// The deadline error for a subscriber step (shared with
/// [`super::pubsub`]).
pub(crate) fn wait_timeout(target: &str, step: &str, after: Duration) -> NetError {
    NetError::Timeout {
        target: format!("{target} ({step})"),
        scope: TimeoutScope::Operation,
        after,
    }
}
