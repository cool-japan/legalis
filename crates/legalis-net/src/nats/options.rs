//! Settings of the NATS client: server, TLS, authentication, timeouts,
//! limits, reconnection and URL parsing.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use zeroize::Zeroizing;

use super::error::NatsError;
use super::nkey::{NatsCredentials, NkeySeed};
use crate::error::NetError;
use crate::http::{Clock, OsRandom, RandomSource, RetryPolicy, SystemClock};
use crate::redact::REDACTED;
use crate::tls::TlsOptions;

/// The default NATS port.
pub const DEFAULT_PORT: u16 = 4222;
/// Default interval of keep-alive `PING`s.
pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(120);
/// Default number of unanswered keep-alive `PING`s after which the
/// connection is considered dead.
pub const DEFAULT_MAX_PINGS_OUTSTANDING: u32 = 2;
/// Default capacity of a subscription's queue, in messages.
pub const DEFAULT_SUBSCRIPTION_CAPACITY: usize = 8192;
/// Upper bound on the size of any message accepted from the server,
/// whatever its `max_payload` says.
pub const DEFAULT_MAX_INBOUND_MESSAGE: usize = 64 * 1024 * 1024;

/// How the client authenticates.
#[derive(Clone, Default)]
pub(crate) enum Auth {
    #[default]
    None,
    Token(Zeroizing<String>),
    UserPassword {
        user: String,
        password: Zeroizing<String>,
    },
    Nkey(NkeySeed),
    Credentials(NatsCredentials),
}

impl Auth {
    /// Whether the credential itself crosses the wire (token, password),
    /// as opposed to a signature over the server's nonce.
    pub(crate) fn sends_secret(&self) -> bool {
        matches!(self, Self::Token(_) | Self::UserPassword { .. })
    }
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Token(_) => write!(f, "Token({REDACTED})"),
            Self::UserPassword { user, .. } => write!(f, "UserPassword({user}, {REDACTED})"),
            Self::Nkey(seed) => write!(f, "Nkey({})", seed.public_key()),
            Self::Credentials(c) => write!(f, "{c:?}"),
        }
    }
}

/// Limits for connecting, the TLS handshake, the connection handshake
/// (`INFO` to `PONG`), and the default deadline of requests, flushes and
/// JetStream calls.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::nats::NatsTimeouts;
///
/// let t = NatsTimeouts::new().request(Duration::from_millis(500));
/// assert_eq!(t.request_timeout(), Duration::from_millis(500));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct NatsTimeouts {
    connect: Duration,
    tls_handshake: Duration,
    handshake: Duration,
    request: Duration,
}

impl Default for NatsTimeouts {
    fn default() -> Self {
        Self::new()
    }
}

impl NatsTimeouts {
    /// 5 s to connect, 5 s for TLS, 5 s for the protocol handshake, 5 s
    /// per request.
    pub fn new() -> Self {
        Self {
            connect: Duration::from_secs(5),
            tls_handshake: Duration::from_secs(5),
            handshake: Duration::from_secs(5),
            request: Duration::from_secs(5),
        }
    }

    /// Limit for connecting.
    pub fn connect(mut self, limit: Duration) -> Self {
        self.connect = limit;
        self
    }

    /// Limit for the TLS handshake.
    pub fn tls_handshake(mut self, limit: Duration) -> Self {
        self.tls_handshake = limit;
        self
    }

    /// Limit for `INFO` / `CONNECT` / `PING` / `PONG`, and for writing
    /// to the socket.
    pub fn handshake(mut self, limit: Duration) -> Self {
        self.handshake = limit;
        self
    }

    /// Default deadline of requests, flushes and JetStream calls.
    pub fn request(mut self, limit: Duration) -> Self {
        self.request = limit;
        self
    }

    /// The connect limit.
    pub fn connect_timeout(&self) -> Duration {
        self.connect
    }

    /// The TLS limit.
    pub fn tls_handshake_timeout(&self) -> Duration {
        self.tls_handshake
    }

    /// The protocol handshake limit.
    pub fn handshake_timeout(&self) -> Duration {
        self.handshake
    }

    /// The request deadline.
    pub fn request_timeout(&self) -> Duration {
        self.request
    }
}

/// Everything the connection and the driver need.
#[derive(Clone)]
pub(crate) struct Settings {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: Option<Arc<rustls::ClientConfig>>,
    pub(crate) tls_first: bool,
    pub(crate) server_name: String,
    pub(crate) auth: Auth,
    pub(crate) name: Option<String>,
    pub(crate) echo: bool,
    pub(crate) timeouts: NatsTimeouts,
    pub(crate) ping_interval: Duration,
    pub(crate) max_pings_outstanding: u32,
    pub(crate) reconnect: RetryPolicy,
    pub(crate) subscription_capacity: usize,
    pub(crate) max_inbound_message: usize,
    pub(crate) inbox_prefix: String,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) random: Arc<dyn RandomSource>,
    pub(crate) target: String,
}

/// Builder for [`super::NatsClient`].
#[derive(Clone)]
pub struct NatsClientBuilder {
    host: String,
    port: u16,
    tls: Option<TlsOptions>,
    tls_first: bool,
    server_name: Option<String>,
    auth: Auth,
    allow_auth_without_tls: bool,
    name: Option<String>,
    echo: bool,
    timeouts: NatsTimeouts,
    ping_interval: Duration,
    max_pings_outstanding: u32,
    reconnect: RetryPolicy,
    subscription_capacity: usize,
    max_inbound_message: usize,
    inbox_prefix: String,
    clock: Arc<dyn Clock>,
    random: Arc<dyn RandomSource>,
}

impl fmt::Debug for NatsClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NatsClientBuilder")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls.is_some())
            .field("auth", &self.auth)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

fn url_error(url: &str, reason: impl Into<String>) -> NetError {
    NetError::InvalidUrl {
        url: crate::redact::redact_url(url),
        reason: reason.into(),
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

impl NatsClientBuilder {
    pub(crate) fn new(host: String, port: u16) -> Self {
        Self {
            host,
            port,
            tls: None,
            tls_first: false,
            server_name: None,
            auth: Auth::None,
            allow_auth_without_tls: false,
            name: None,
            echo: true,
            timeouts: NatsTimeouts::new(),
            ping_interval: DEFAULT_PING_INTERVAL,
            max_pings_outstanding: DEFAULT_MAX_PINGS_OUTSTANDING,
            reconnect: RetryPolicy::new()
                .max_attempts(60)
                .initial_backoff(Duration::from_millis(250))
                .max_backoff(Duration::from_secs(5))
                .no_max_elapsed(),
            subscription_capacity: DEFAULT_SUBSCRIPTION_CAPACITY,
            max_inbound_message: DEFAULT_MAX_INBOUND_MESSAGE,
            inbox_prefix: "_INBOX".to_string(),
            clock: Arc::new(SystemClock),
            random: Arc::new(OsRandom),
        }
    }

    /// Configure from `nats://[user:password@|token@]host[:port]`;
    /// `tls://` enables TLS with the default [`TlsOptions`].
    pub(crate) fn from_url(url: &str) -> Result<Self, NetError> {
        let parsed = reqwest::Url::parse(url).map_err(|e| url_error(url, e.to_string()))?;
        let tls = match parsed.scheme() {
            "nats" => false,
            "tls" => true,
            other => {
                return Err(url_error(
                    url,
                    format!("scheme {other:?} is not nats or tls"),
                ));
            }
        };
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| url_error(url, "no host"))?;
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host)
            .to_string();
        if !matches!(parsed.path(), "" | "/") || parsed.query().is_some() {
            return Err(url_error(url, "a NATS URL has no path or query"));
        }
        let mut builder = Self::new(host, parsed.port().unwrap_or(DEFAULT_PORT));
        if tls {
            builder = builder.tls(TlsOptions::new());
        }
        let decode =
            |s: &str| percent_decode(s).ok_or_else(|| url_error(url, "malformed user info"));
        builder = match (parsed.username(), parsed.password()) {
            ("", None) => builder,
            (token, None) => builder.token(decode(token)?)?,
            (user, Some(password)) => builder.user_password(decode(user)?, decode(password)?)?,
        };
        Ok(builder)
    }

    /// Connect with TLS, trusting the roots in `options`. The client
    /// upgrades after the server's `INFO` (the server must offer TLS), or
    /// before it with [`Self::tls_first`].
    pub fn tls(mut self, options: TlsOptions) -> Self {
        self.tls = Some(options);
        self
    }

    /// Start TLS immediately after connecting, before `INFO` (servers
    /// configured with `handshake_first`). Implies nothing without
    /// [`Self::tls`].
    pub fn tls_first(mut self, first: bool) -> Self {
        self.tls_first = first;
        self
    }

    /// The name the server certificate must match (default: the host).
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// Authenticate with a token (`auth_token`).
    ///
    /// # Errors
    ///
    /// [`NatsError::InvalidRequest`] for an empty token.
    pub fn token(mut self, token: impl Into<String>) -> Result<Self, NetError> {
        let token = Zeroizing::new(token.into());
        if token.is_empty() {
            return Err(NatsError::invalid("an empty token").into());
        }
        self.auth = Auth::Token(token);
        Ok(self)
    }

    /// Authenticate with a user name and password.
    ///
    /// # Errors
    ///
    /// [`NatsError::InvalidRequest`] for an empty user or password.
    pub fn user_password(
        mut self,
        user: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<Self, NetError> {
        let user = user.into();
        let password = Zeroizing::new(password.into());
        if user.is_empty() || password.is_empty() {
            return Err(NatsError::invalid("an empty user name or password").into());
        }
        self.auth = Auth::UserPassword { user, password };
        Ok(self)
    }

    /// Authenticate with an NKey: the client sends the public key and an
    /// Ed25519 signature of the server's nonce, never the seed.
    pub fn nkey(mut self, seed: NkeySeed) -> Self {
        self.auth = Auth::Nkey(seed);
        self
    }

    /// Authenticate with a user JWT and its seed (decentralised
    /// authentication; see [`NatsCredentials::from_creds`]).
    pub fn credentials(mut self, credentials: NatsCredentials) -> Self {
        self.auth = Auth::Credentials(credentials);
        self
    }

    /// Allow a token or password on a connection without TLS. Off by
    /// default: the secret would cross the network in clear text. NKey and
    /// JWT authentication send only signatures and need no such
    /// permission.
    pub fn allow_auth_without_tls(mut self, allow: bool) -> Self {
        self.allow_auth_without_tls = allow;
        self
    }

    /// A connection name shown by the server's monitoring.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Whether the server delivers this connection's own publishes to its
    /// own subscriptions (default true).
    pub fn echo(mut self, echo: bool) -> Self {
        self.echo = echo;
        self
    }

    /// Connect, handshake and request limits.
    pub fn timeouts(mut self, timeouts: NatsTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Keep-alive `PING` interval (default [`DEFAULT_PING_INTERVAL`]) and
    /// how many may go unanswered before the connection is replaced
    /// (default [`DEFAULT_MAX_PINGS_OUTSTANDING`]).
    pub fn ping_interval(mut self, interval: Duration, max_outstanding: u32) -> Self {
        self.ping_interval = interval.max(Duration::from_millis(10));
        self.max_pings_outstanding = max_outstanding.max(1);
        self
    }

    /// Reconnection attempts and backoff after a lost connection (default:
    /// 60 attempts, 250 ms to 5 s with jitter). The first connection is
    /// attempted once.
    pub fn reconnect_policy(mut self, policy: RetryPolicy) -> Self {
        self.reconnect = policy;
        self
    }

    /// Messages a subscription holds before further ones are dropped and
    /// counted (default [`DEFAULT_SUBSCRIPTION_CAPACITY`]).
    pub fn subscription_capacity(mut self, messages: usize) -> Self {
        self.subscription_capacity = messages.max(1);
        self
    }

    /// Upper bound on a received message (default
    /// [`DEFAULT_MAX_INBOUND_MESSAGE`]); the server's own `max_payload`
    /// applies too.
    pub fn max_inbound_message(mut self, bytes: usize) -> Self {
        self.max_inbound_message = bytes.max(1024);
        self
    }

    /// The prefix of reply subjects (default `_INBOX`).
    pub fn inbox_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.inbox_prefix = prefix.into();
        self
    }

    /// The clock used for reconnect backoff (default: system time).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The random source of request tokens, generated message ids and
    /// backoff jitter (default: the OS CSPRNG).
    pub fn random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    pub(crate) fn settings(self) -> Result<Settings, NetError> {
        if self.host.trim().is_empty() {
            return Err(NetError::not_configured("NATS server host"));
        }
        if self.auth.sends_secret() && self.tls.is_none() && !self.allow_auth_without_tls {
            return Err(NatsError::AuthRequiresTls.into());
        }
        super::proto::check_subject(&self.inbox_prefix, false)
            .map_err(|r| NatsError::invalid(format!("inbox prefix: {r}")))?;
        if let Some(name) = &self.name
            && name.chars().any(char::is_control)
        {
            return Err(NatsError::invalid("a connection name without control characters").into());
        }
        let tls = match &self.tls {
            Some(options) => Some(Arc::new(options.client_config(&[])?)),
            None => None,
        };
        let scheme = if tls.is_some() { "tls" } else { "nats" };
        let host_part = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let target = format!("{scheme}://{host_part}:{}", self.port);
        let server_name = self.server_name.unwrap_or_else(|| self.host.clone());
        Ok(Settings {
            host: self.host,
            port: self.port,
            tls,
            tls_first: self.tls_first,
            server_name,
            auth: self.auth,
            name: self.name,
            echo: self.echo,
            timeouts: self.timeouts,
            ping_interval: self.ping_interval,
            max_pings_outstanding: self.max_pings_outstanding,
            reconnect: self.reconnect,
            subscription_capacity: self.subscription_capacity,
            max_inbound_message: self.max_inbound_message,
            inbox_prefix: self.inbox_prefix,
            clock: self.clock,
            random: self.random,
            target,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() -> Result<(), NetError> {
        let b = NatsClientBuilder::from_url("nats://127.0.0.1")?;
        assert_eq!((b.host.as_str(), b.port), ("127.0.0.1", 4222));
        let b = NatsClientBuilder::from_url("tls://u:p%40ss@nats.example:4443")?;
        assert!(b.tls.is_some());
        assert!(
            matches!(&b.auth, Auth::UserPassword { user, password } if user == "u" && password.as_str() == "p@ss")
        );
        let b = NatsClientBuilder::from_url("tls://s3cr3t@nats.example")?;
        assert!(matches!(&b.auth, Auth::Token(t) if t.as_str() == "s3cr3t"));
        assert!(!format!("{b:?}").contains("s3cr3t"));
        for bad in ["http://h", "nats://", "nats://h/x", "nats://h?a=1"] {
            assert!(NatsClientBuilder::from_url(bad).is_err(), "{bad}");
        }
        let err = NatsClientBuilder::from_url("nats://tok@h")
            .and_then(NatsClientBuilder::settings)
            .err();
        assert!(matches!(
            err.as_ref().and_then(NetError::as_nats),
            Some(NatsError::AuthRequiresTls)
        ));
        Ok(())
    }
}
