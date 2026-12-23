//! Settings of the Kafka client: bootstrap servers, TLS, SASL, timeouts,
//! limits, retries, and the injected clock and randomness.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use super::error::KafkaError;
use super::sasl::SaslCredentials;
use crate::error::NetError;
use crate::http::{Clock, OsRandom, RandomSource, RetryPolicy, SystemClock};
use crate::tls::TlsOptions;

/// The default Kafka port.
pub const DEFAULT_PORT: u16 = 9092;
/// Default upper bound on a request frame (the broker's own default
/// `socket.request.max.bytes` is 100 MiB; produce batches are limited
/// separately).
pub const DEFAULT_MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
/// Default upper bound on a response frame.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
/// Default for how long cached metadata is used before it is refreshed.
pub const DEFAULT_METADATA_MAX_AGE: Duration = Duration::from_secs(300);

/// Limits for connecting, the TLS handshake, the connection handshake
/// (ApiVersions and SASL), each request, and the wait for a group
/// coordinator.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::kafka::KafkaTimeouts;
///
/// let t = KafkaTimeouts::new().request(Duration::from_secs(10));
/// assert_eq!(t.request_timeout(), Duration::from_secs(10));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct KafkaTimeouts {
    connect: Duration,
    tls_handshake: Duration,
    handshake: Duration,
    request: Duration,
    coordinator: Duration,
}

/// Default for how long a group operation waits for its coordinator: the
/// Java client's `default.api.timeout.ms` (60 s).
pub const DEFAULT_COORDINATOR_TIMEOUT: Duration = Duration::from_secs(60);

impl Default for KafkaTimeouts {
    fn default() -> Self {
        Self::new()
    }
}

impl KafkaTimeouts {
    /// 10 s to connect, 10 s for TLS, 10 s for ApiVersions and SASL, 30 s
    /// per request (a fetch adds its `max_wait`), and
    /// [`DEFAULT_COORDINATOR_TIMEOUT`] for a group coordinator.
    pub fn new() -> Self {
        Self {
            connect: Duration::from_secs(10),
            tls_handshake: Duration::from_secs(10),
            handshake: Duration::from_secs(10),
            request: Duration::from_secs(30),
            coordinator: DEFAULT_COORDINATOR_TIMEOUT,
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

    /// Limit for ApiVersions and the SASL exchange.
    pub fn handshake(mut self, limit: Duration) -> Self {
        self.handshake = limit;
        self
    }

    /// Limit for one request and its response.
    pub fn request(mut self, limit: Duration) -> Self {
        self.request = limit;
        self
    }

    /// How long a group operation waits for its coordinator, measured on
    /// the injected clock from the operation's start. Until then
    /// `FindCoordinator` and group requests answered with
    /// `COORDINATOR_LOAD_IN_PROGRESS`, `COORDINATOR_NOT_AVAILABLE` or
    /// `NOT_COORDINATOR` (a broker that is starting, or a coordinator that
    /// moved) are retried with the retry policy's backoff, regardless of
    /// its attempt count; afterwards the operation fails with
    /// [`NetError::Timeout`] (scope [`crate::TimeoutScope::Operation`]).
    pub fn coordinator(mut self, limit: Duration) -> Self {
        self.coordinator = limit;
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

    /// The handshake limit.
    pub fn handshake_timeout(&self) -> Duration {
        self.handshake
    }

    /// The request limit.
    pub fn request_timeout(&self) -> Duration {
        self.request
    }

    /// The coordinator wait limit.
    pub fn coordinator_timeout(&self) -> Duration {
        self.coordinator
    }
}

/// A `host:port` pair.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct BrokerAddress {
    pub(crate) host: String,
    pub(crate) port: u16,
}

impl BrokerAddress {
    pub(crate) fn parse(text: &str) -> Result<Self, NetError> {
        let text = text.trim();
        let bad = |reason: &str| NetError::InvalidUrl {
            url: text.to_string(),
            reason: reason.to_string(),
        };
        let (host, port) = if let Some(rest) = text.strip_prefix('[') {
            let (host, after) = rest.split_once(']').ok_or_else(|| bad("unclosed '['"))?;
            match after.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None if after.is_empty() => (host, None),
                None => return Err(bad("garbage after the IPv6 address")),
            }
        } else {
            match text.rsplit_once(':') {
                Some((host, port)) if !host.contains(':') => (host, Some(port)),
                Some(_) => return Err(bad("IPv6 addresses need brackets")),
                None => (text, None),
            }
        };
        if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c == '/') {
            return Err(bad("not a host name"));
        }
        let port = match port {
            Some(p) => p.parse::<u16>().map_err(|_| bad("not a port number"))?,
            None => DEFAULT_PORT,
        };
        if port == 0 {
            return Err(bad("port 0"));
        }
        Ok(Self {
            host: host.to_string(),
            port,
        })
    }

    pub(crate) fn target(&self, tls: bool) -> String {
        let scheme = if tls { "kafka+ssl" } else { "kafka" };
        if self.host.contains(':') {
            format!("{scheme}://[{}]:{}", self.host, self.port)
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }
}

/// Everything the client needs, validated.
#[derive(Clone)]
pub(crate) struct Settings {
    pub(crate) bootstrap: Vec<BrokerAddress>,
    pub(crate) client_id: String,
    pub(crate) tls: Option<Arc<rustls::ClientConfig>>,
    pub(crate) server_name: Option<String>,
    pub(crate) sasl: Option<SaslCredentials>,
    pub(crate) timeouts: KafkaTimeouts,
    pub(crate) max_request_bytes: usize,
    pub(crate) max_response_bytes: usize,
    pub(crate) metadata_max_age: Duration,
    pub(crate) allow_auto_topic_creation: bool,
    pub(crate) retry: RetryPolicy,
    pub(crate) max_connections_per_broker: usize,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) random: Arc<dyn RandomSource>,
}

/// Builder for [`super::KafkaClient`].
#[derive(Clone)]
pub struct KafkaClientBuilder {
    bootstrap: Vec<String>,
    client_id: String,
    tls: Option<TlsOptions>,
    server_name: Option<String>,
    sasl: Option<SaslCredentials>,
    allow_sasl_without_tls: bool,
    timeouts: KafkaTimeouts,
    max_request_bytes: usize,
    max_response_bytes: usize,
    metadata_max_age: Duration,
    allow_auto_topic_creation: bool,
    retry: RetryPolicy,
    max_connections_per_broker: usize,
    clock: Arc<dyn Clock>,
    random: Arc<dyn RandomSource>,
}

impl fmt::Debug for KafkaClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KafkaClientBuilder")
            .field("bootstrap", &self.bootstrap)
            .field("client_id", &self.client_id)
            .field("tls", &self.tls.is_some())
            .field("sasl", &self.sasl)
            .finish_non_exhaustive()
    }
}

impl KafkaClientBuilder {
    pub(crate) fn new(bootstrap: Vec<String>) -> Self {
        Self {
            bootstrap,
            client_id: "legalis-net".to_string(),
            tls: None,
            server_name: None,
            sasl: None,
            allow_sasl_without_tls: false,
            timeouts: KafkaTimeouts::new(),
            max_request_bytes: DEFAULT_MAX_REQUEST_BYTES,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            metadata_max_age: DEFAULT_METADATA_MAX_AGE,
            allow_auto_topic_creation: false,
            retry: RetryPolicy::new()
                .max_attempts(6)
                .initial_backoff(Duration::from_millis(100))
                .max_backoff(Duration::from_secs(2))
                .max_elapsed(Duration::from_secs(60)),
            max_connections_per_broker: 4,
            clock: Arc::new(SystemClock),
            random: Arc::new(OsRandom),
        }
    }

    /// The client id sent with every request (default `legalis-net`).
    pub fn client_id(mut self, id: impl Into<String>) -> Self {
        self.client_id = id.into();
        self
    }

    /// Connect to every broker with TLS, trusting the roots in `options`
    /// (hybrid post-quantum key exchange first, as everywhere in this
    /// crate).
    pub fn tls(mut self, options: TlsOptions) -> Self {
        self.tls = Some(options);
        self
    }

    /// The name every broker certificate must match, instead of the host
    /// name the broker advertises.
    pub fn tls_server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// Authenticate every connection with SASL.
    pub fn sasl(mut self, credentials: SaslCredentials) -> Self {
        self.sasl = Some(credentials);
        self
    }

    /// Allow SASL on connections without TLS. Off by default: PLAIN would
    /// send the password in clear text, and a recorded SCRAM exchange
    /// allows an offline guessing attack on the password.
    pub fn allow_sasl_without_tls(mut self, allow: bool) -> Self {
        self.allow_sasl_without_tls = allow;
        self
    }

    /// Connect, handshake and request limits.
    pub fn timeouts(mut self, timeouts: KafkaTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Upper bound on a request frame (default
    /// [`DEFAULT_MAX_REQUEST_BYTES`]).
    pub fn max_request_bytes(mut self, bytes: usize) -> Self {
        self.max_request_bytes = bytes.max(1024);
        self
    }

    /// Upper bound on a response frame (default
    /// [`DEFAULT_MAX_RESPONSE_BYTES`]); a longer frame is refused before it
    /// is read.
    pub fn max_response_bytes(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes.max(1024);
        self
    }

    /// How long cached metadata is used (default
    /// [`DEFAULT_METADATA_MAX_AGE`]). Metadata is also refreshed after any
    /// error that says it is stale.
    pub fn metadata_max_age(mut self, age: Duration) -> Self {
        self.metadata_max_age = age;
        self
    }

    /// Ask brokers to create unknown topics when metadata for them is
    /// requested (default off; the broker's `auto.create.topics.enable`
    /// must also allow it).
    pub fn allow_auto_topic_creation(mut self, allow: bool) -> Self {
        self.allow_auto_topic_creation = allow;
        self
    }

    /// Attempts and backoff for retriable broker errors and lost
    /// connections (default: 6 attempts, 100 ms to 2 s with jitter, at most
    /// 60 s). Only requests that are safe to repeat are retried; see the
    /// module documentation.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Idle connections kept per broker (default 4); more are opened when
    /// requests overlap.
    pub fn max_connections_per_broker(mut self, connections: usize) -> Self {
        self.max_connections_per_broker = connections.max(1);
        self
    }

    /// The clock for backoff pauses, heartbeats and record timestamps
    /// (default: system time).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The random source of SCRAM nonces, backoff jitter and partition
    /// choice for unkeyed records (default: the OS CSPRNG).
    pub fn random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    pub(crate) fn settings(self) -> Result<Settings, NetError> {
        if self.bootstrap.is_empty() {
            return Err(NetError::not_configured("Kafka bootstrap servers"));
        }
        let bootstrap = self
            .bootstrap
            .iter()
            .map(|b| BrokerAddress::parse(b))
            .collect::<Result<Vec<_>, _>>()?;
        if self.client_id.len() > 255 || self.client_id.chars().any(char::is_control) {
            return Err(
                KafkaError::invalid("a client id of at most 255 printable characters").into(),
            );
        }
        if let Some(sasl) = &self.sasl {
            sasl.validate().map_err(KafkaError::invalid)?;
            if self.tls.is_none() && !self.allow_sasl_without_tls {
                return Err(KafkaError::AuthRequiresTls.into());
            }
        }
        let tls = match &self.tls {
            Some(options) => Some(Arc::new(options.client_config(&[])?)),
            None => None,
        };
        Ok(Settings {
            bootstrap,
            client_id: self.client_id,
            tls,
            server_name: self.server_name,
            sasl: self.sasl,
            timeouts: self.timeouts,
            max_request_bytes: self.max_request_bytes,
            max_response_bytes: self.max_response_bytes,
            metadata_max_age: self.metadata_max_age,
            allow_auto_topic_creation: self.allow_auto_topic_creation,
            retry: self.retry,
            max_connections_per_broker: self.max_connections_per_broker,
            clock: self.clock,
            random: self.random,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_addresses_parse_strictly() -> Result<(), NetError> {
        assert_eq!(
            BrokerAddress::parse("kafka-1:19092")?,
            BrokerAddress {
                host: "kafka-1".into(),
                port: 19092
            }
        );
        assert_eq!(BrokerAddress::parse("h")?.port, 9092);
        assert_eq!(BrokerAddress::parse("[::1]:9093")?.host, "::1");
        for bad in ["", ":9092", "h:x", "h:0", "::1:9092", "h/x:1", "[::1"] {
            assert!(BrokerAddress::parse(bad).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn sasl_needs_tls_unless_allowed() {
        let err = KafkaClientBuilder::new(vec!["h:1".into()])
            .sasl(SaslCredentials::plain("u", "p"))
            .settings()
            .err();
        assert!(matches!(
            err.as_ref().and_then(NetError::as_kafka),
            Some(KafkaError::AuthRequiresTls)
        ));
        assert!(
            KafkaClientBuilder::new(vec!["h:1".into()])
                .sasl(SaslCredentials::plain("u", "p"))
                .allow_sasl_without_tls(true)
                .settings()
                .is_ok()
        );
        assert!(KafkaClientBuilder::new(vec![]).settings().is_err());
    }
}
