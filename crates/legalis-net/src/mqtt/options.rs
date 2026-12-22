//! Settings of the MQTT client: broker, TLS, protocol version, session,
//! keep-alive, will, credentials, limits, reconnection and URL parsing.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use zeroize::Zeroizing;

use super::error::MqttError;
use super::topic::{MAX_TOPIC, check_topic};
use super::types::{ProtocolVersion, Will};
use crate::error::NetError;
use crate::http::{Clock, OsRandom, RandomSource, RetryPolicy, SystemClock};
use crate::redact::REDACTED;
use crate::tls::TlsOptions;

/// The default MQTT port.
pub const DEFAULT_PORT: u16 = 1883;
/// The default MQTT-over-TLS port.
pub const DEFAULT_TLS_PORT: u16 = 8883;
/// Default keep-alive interval.
pub const DEFAULT_KEEP_ALIVE: Duration = Duration::from_secs(30);
/// Default limit on a received packet.
pub const DEFAULT_MAX_PACKET_SIZE: u32 = 16 * 1024 * 1024;
/// Default limit on a packet sent to an MQTT 3.1.1 broker, which cannot
/// announce its own (an MQTT 5 broker's announced Maximum Packet Size
/// applies instead). Brokers close the connection on a packet above their
/// limit; this default stays below common broker defaults. Change it with
/// [`MqttClientBuilder::max_outbound_packet_size`].
pub const DEFAULT_V311_MAX_OUTBOUND_PACKET_SIZE: u32 = 1024 * 1024;
/// Default number of QoS 1 / 2 publishes awaiting acknowledgement at once
/// (the broker's Receive Maximum lowers it).
pub const DEFAULT_MAX_INFLIGHT: u16 = 64;
/// Default capacity of a subscription's queue, in messages.
pub const DEFAULT_SUBSCRIPTION_CAPACITY: usize = 4096;

/// Limits for connecting, the TLS handshake, the `CONNECT` / `CONNACK`
/// exchange, and the default wait for an acknowledgement.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::mqtt::MqttTimeouts;
///
/// let t = MqttTimeouts::new().operation(Duration::from_secs(2));
/// assert_eq!(t.operation_timeout(), Duration::from_secs(2));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MqttTimeouts {
    connect: Duration,
    tls_handshake: Duration,
    handshake: Duration,
    operation: Duration,
}

impl Default for MqttTimeouts {
    fn default() -> Self {
        Self::new()
    }
}

impl MqttTimeouts {
    /// 5 s to connect, 5 s for TLS, 5 s for `CONNACK`, 10 s per
    /// acknowledged operation.
    pub fn new() -> Self {
        Self {
            connect: Duration::from_secs(5),
            tls_handshake: Duration::from_secs(5),
            handshake: Duration::from_secs(5),
            operation: Duration::from_secs(10),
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

    /// Limit for `CONNECT` / `CONNACK`, and for writing to the socket.
    pub fn handshake(mut self, limit: Duration) -> Self {
        self.handshake = limit;
        self
    }

    /// How long publish, subscribe and unsubscribe wait for their
    /// acknowledgement.
    pub fn operation(mut self, limit: Duration) -> Self {
        self.operation = limit;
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

    /// The acknowledgement limit.
    pub fn operation_timeout(&self) -> Duration {
        self.operation
    }
}

/// Everything the connection and the driver need.
#[derive(Clone)]
pub(crate) struct Settings {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: Option<Arc<rustls::ClientConfig>>,
    pub(crate) server_name: String,
    pub(crate) version: ProtocolVersion,
    pub(crate) client_id: String,
    pub(crate) clean_start: bool,
    pub(crate) session_expiry: Duration,
    pub(crate) keep_alive: Duration,
    pub(crate) will: Option<Will>,
    pub(crate) username: Option<String>,
    pub(crate) password: Option<Zeroizing<Vec<u8>>>,
    pub(crate) max_packet_size: u32,
    pub(crate) max_outbound_packet_size: Option<u32>,
    pub(crate) max_inflight: u16,
    pub(crate) timeouts: MqttTimeouts,
    pub(crate) reconnect: RetryPolicy,
    pub(crate) subscription_capacity: usize,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) random: Arc<dyn RandomSource>,
    pub(crate) target: String,
}

/// Builder for [`super::MqttClient`].
#[derive(Clone)]
pub struct MqttClientBuilder {
    host: String,
    port: u16,
    tls: Option<TlsOptions>,
    server_name: Option<String>,
    version: ProtocolVersion,
    client_id: Option<String>,
    clean_start: bool,
    session_expiry: Duration,
    keep_alive: Duration,
    will: Option<Will>,
    username: Option<String>,
    password: Option<Zeroizing<Vec<u8>>>,
    allow_auth_without_tls: bool,
    max_packet_size: u32,
    max_outbound_packet_size: Option<u32>,
    max_inflight: u16,
    timeouts: MqttTimeouts,
    reconnect: RetryPolicy,
    subscription_capacity: usize,
    clock: Arc<dyn Clock>,
    random: Arc<dyn RandomSource>,
}

impl fmt::Debug for MqttClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttClientBuilder")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls.is_some())
            .field("version", &self.version)
            .field("client_id", &self.client_id)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| REDACTED))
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

impl MqttClientBuilder {
    pub(crate) fn new(host: String, port: u16) -> Self {
        Self {
            host,
            port,
            tls: None,
            server_name: None,
            version: ProtocolVersion::V5,
            client_id: None,
            clean_start: true,
            session_expiry: Duration::ZERO,
            keep_alive: DEFAULT_KEEP_ALIVE,
            will: None,
            username: None,
            password: None,
            allow_auth_without_tls: false,
            max_packet_size: DEFAULT_MAX_PACKET_SIZE,
            max_outbound_packet_size: None,
            max_inflight: DEFAULT_MAX_INFLIGHT,
            timeouts: MqttTimeouts::new(),
            reconnect: RetryPolicy::new()
                .max_attempts(60)
                .initial_backoff(Duration::from_millis(250))
                .max_backoff(Duration::from_secs(10))
                .no_max_elapsed(),
            subscription_capacity: DEFAULT_SUBSCRIPTION_CAPACITY,
            clock: Arc::new(SystemClock),
            random: Arc::new(OsRandom),
        }
    }

    /// Configure from `mqtt://[user[:password]@]host[:port][?client_id=..]`;
    /// `mqtts://` enables TLS with the default [`TlsOptions`] (port 8883
    /// by default).
    pub(crate) fn from_url(url: &str) -> Result<Self, NetError> {
        let parsed = reqwest::Url::parse(url).map_err(|e| url_error(url, e.to_string()))?;
        let (tls, default_port) = match parsed.scheme() {
            "mqtt" | "tcp" => (false, DEFAULT_PORT),
            "mqtts" | "ssl" => (true, DEFAULT_TLS_PORT),
            other => {
                return Err(url_error(
                    url,
                    format!("scheme {other:?} is not mqtt or mqtts"),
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
        if !matches!(parsed.path(), "" | "/") {
            return Err(url_error(url, "an MQTT URL has no path"));
        }
        let mut builder = Self::new(host, parsed.port().unwrap_or(default_port));
        if tls {
            builder = builder.tls(TlsOptions::new());
        }
        for (key, value) in parsed.query_pairs() {
            match key.as_ref() {
                "client_id" => builder = builder.client_id(value.into_owned()),
                other => return Err(url_error(url, format!("unknown query parameter {other:?}"))),
            }
        }
        let decode =
            |s: &str| percent_decode(s).ok_or_else(|| url_error(url, "malformed user info"));
        match (parsed.username(), parsed.password()) {
            ("", None) => {}
            (user, None) => builder = builder.username(decode(user)?),
            (user, Some(password)) => {
                builder = builder.username(decode(user)?).password(decode(password)?);
            }
        }
        Ok(builder)
    }

    /// Connect with TLS (MQTT over TLS, usually port 8883).
    pub fn tls(mut self, options: TlsOptions) -> Self {
        self.tls = Some(options);
        self
    }

    /// The name the broker certificate must match (default: the host).
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// The protocol version (default [`ProtocolVersion::V5`]).
    pub fn version(mut self, version: ProtocolVersion) -> Self {
        self.version = version;
        self
    }

    /// The client identifier (default: `legalis-` and 16 random
    /// characters). Needed to resume a session after a reconnect.
    pub fn client_id(mut self, id: impl Into<String>) -> Self {
        self.client_id = Some(id.into());
        self
    }

    /// Start a new session on the first connection (default true). With
    /// `false` the broker resumes a stored session for this client id.
    /// MQTT 3.1.1 keeps a session only when this is `false`; MQTT 5 keeps
    /// one only with a [`Self::session_expiry`] above zero.
    pub fn clean_start(mut self, clean: bool) -> Self {
        self.clean_start = clean;
        self
    }

    /// MQTT 5: how long the broker keeps the session after a disconnect
    /// (default zero: not kept). A session is what lets a reconnect resume
    /// subscriptions and unacknowledged messages.
    pub fn session_expiry(mut self, expiry: Duration) -> Self {
        self.session_expiry = expiry;
        self
    }

    /// Keep-alive interval (default [`DEFAULT_KEEP_ALIVE`]; whole seconds,
    /// at most 65,535; zero disables keep-alive). The broker may override
    /// it (MQTT 5 Server Keep Alive).
    pub fn keep_alive(mut self, interval: Duration) -> Self {
        self.keep_alive = interval;
        self
    }

    /// The will message.
    pub fn will(mut self, will: Will) -> Self {
        self.will = Some(will);
        self
    }

    /// A user name.
    pub fn username(mut self, username: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self
    }

    /// A password (MQTT 3.1.1 requires a user name with it).
    pub fn password(mut self, password: impl Into<Vec<u8>>) -> Self {
        self.password = Some(Zeroizing::new(password.into()));
        self
    }

    /// Allow a user name or password on a connection without TLS. Off by
    /// default: they would cross the network in clear text.
    pub fn allow_auth_without_tls(mut self, allow: bool) -> Self {
        self.allow_auth_without_tls = allow;
        self
    }

    /// The largest packet accepted from the broker (default
    /// [`DEFAULT_MAX_PACKET_SIZE`]); MQTT 5 announces it to the broker,
    /// which then does not send larger ones.
    pub fn max_packet_size(mut self, bytes: u32) -> Self {
        self.max_packet_size = bytes.max(64);
        self
    }

    /// The largest packet this client sends (checked before sending; a
    /// larger publish fails with [`super::MqttError::PacketTooLarge`]).
    /// The broker's announced Maximum Packet Size (MQTT 5) applies as
    /// well. Default: [`DEFAULT_V311_MAX_OUTBOUND_PACKET_SIZE`] for MQTT
    /// 3.1.1, whose brokers cannot announce a limit and close the
    /// connection instead; no limit of the client's own for MQTT 5.
    pub fn max_outbound_packet_size(mut self, bytes: u32) -> Self {
        self.max_outbound_packet_size = Some(bytes.max(64));
        self
    }

    /// QoS 1 / 2 publishes awaiting acknowledgement at once (default
    /// [`DEFAULT_MAX_INFLIGHT`]); further ones wait their turn.
    pub fn max_inflight(mut self, count: u16) -> Self {
        self.max_inflight = count.max(1);
        self
    }

    /// Connect and acknowledgement limits.
    pub fn timeouts(mut self, timeouts: MqttTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Reconnection attempts and backoff after a lost connection (default:
    /// 60 attempts, 250 ms to 10 s with jitter).
    pub fn reconnect_policy(mut self, policy: RetryPolicy) -> Self {
        self.reconnect = policy;
        self
    }

    /// Messages a subscription holds (default
    /// [`DEFAULT_SUBSCRIPTION_CAPACITY`]). A full queue drops QoS 0
    /// messages (counted) and makes QoS 1 / 2 messages wait, which stops
    /// reading from the broker until there is room.
    pub fn subscription_capacity(mut self, messages: usize) -> Self {
        self.subscription_capacity = messages.max(1);
        self
    }

    /// The clock used for reconnect backoff.
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The random source of generated client ids and backoff jitter.
    pub fn random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    fn generated_id(&self) -> Result<String, NetError> {
        const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let mut id = String::from("legalis-");
        while id.len() < 24 {
            let mut value = self.random.next_u64().ok_or_else(|| NetError::Crypto {
                reason: "the random source failed".into(),
            })?;
            for _ in 0..8 {
                if id.len() == 24 {
                    break;
                }
                id.push(char::from(DIGITS[usize::try_from(value % 36).unwrap_or(0)]));
                value /= 36;
            }
        }
        Ok(id)
    }

    pub(crate) fn settings(self) -> Result<Settings, NetError> {
        if self.host.trim().is_empty() {
            return Err(NetError::not_configured("MQTT broker host"));
        }
        let has_credentials = self.username.is_some() || self.password.is_some();
        if has_credentials && self.tls.is_none() && !self.allow_auth_without_tls {
            return Err(MqttError::AuthRequiresTls.into());
        }
        if self.version == ProtocolVersion::V311
            && self.password.is_some()
            && self.username.is_none()
        {
            return Err(MqttError::invalid("MQTT 3.1.1 needs a user name with a password").into());
        }
        let client_id = match self.client_id.clone() {
            Some(id) => id,
            None => self.generated_id()?,
        };
        if client_id.is_empty() && !self.clean_start {
            return Err(MqttError::invalid("resuming a session needs a client id").into());
        }
        if client_id.len() > MAX_TOPIC || client_id.chars().any(|c| c == '\u{0}' || c.is_control())
        {
            return Err(MqttError::invalid(
                "a client id of at most 65,535 bytes without control characters",
            )
            .into());
        }
        if self.keep_alive.as_secs() > u64::from(u16::MAX) {
            return Err(MqttError::invalid("keep-alive above 65,535 s").into());
        }
        if self.version == ProtocolVersion::V311 && !self.session_expiry.is_zero() {
            return Err(MqttError::invalid("session expiry is an MQTT 5 setting").into());
        }
        if let Some(will) = &self.will {
            check_topic(&will.topic).map_err(MqttError::invalid)?;
            if will.payload.len() > usize::from(u16::MAX) {
                return Err(MqttError::invalid("a will payload longer than 65,535 bytes").into());
            }
            if will
                .properties
                .fields()
                .iter()
                .any(|f| f.len() > usize::from(u16::MAX))
            {
                return Err(MqttError::invalid("a will property longer than 65,535 bytes").into());
            }
        }
        for field in [
            self.username.as_deref().map(str::as_bytes),
            self.password.as_deref().map(Vec::as_slice),
        ]
        .into_iter()
        .flatten()
        {
            if field.len() > usize::from(u16::MAX) {
                return Err(
                    MqttError::invalid("a user name or password longer than 65,535 bytes").into(),
                );
            }
        }
        if let Some(u) = &self.username
            && u.contains('\u{0}')
        {
            return Err(MqttError::invalid("a user name containing U+0000").into());
        }
        let tls = match &self.tls {
            Some(options) => Some(Arc::new(options.client_config(&[])?)),
            None => None,
        };
        let scheme = if tls.is_some() { "mqtts" } else { "mqtt" };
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
            server_name,
            version: self.version,
            client_id,
            clean_start: self.clean_start,
            session_expiry: self.session_expiry,
            keep_alive: self.keep_alive,
            will: self.will,
            username: self.username,
            password: self.password,
            max_packet_size: self.max_packet_size,
            max_outbound_packet_size: self.max_outbound_packet_size,
            max_inflight: self.max_inflight,
            timeouts: self.timeouts,
            reconnect: self.reconnect,
            subscription_capacity: self.subscription_capacity,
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
    fn urls_and_validation() -> Result<(), NetError> {
        let b = MqttClientBuilder::from_url("mqtt://127.0.0.1?client_id=twin-1")?;
        assert_eq!((b.host.as_str(), b.port), ("127.0.0.1", 1883));
        assert_eq!(b.client_id.as_deref(), Some("twin-1"));
        let b = MqttClientBuilder::from_url("mqtts://u:p%40ss@broker.example")?;
        assert_eq!(b.port, 8883);
        assert!(b.tls.is_some());
        assert_eq!(b.password.as_deref().map(Vec::as_slice), Some(&b"p@ss"[..]));
        assert!(!format!("{b:?}").contains("p@ss"));
        for bad in ["http://h", "mqtt://", "mqtt://h/x", "mqtt://h?x=1"] {
            assert!(MqttClientBuilder::from_url(bad).is_err(), "{bad}");
        }
        let err = MqttClientBuilder::from_url("mqtt://u:p@h")?
            .settings()
            .err();
        assert!(matches!(
            err.as_ref().and_then(NetError::as_mqtt),
            Some(MqttError::AuthRequiresTls)
        ));
        let err = MqttClientBuilder::new("h".into(), 1)
            .client_id("")
            .clean_start(false)
            .settings()
            .err();
        assert!(err.is_some());
        let s = MqttClientBuilder::new("h".into(), 1).settings()?;
        assert!(s.client_id.starts_with("legalis-") && s.client_id.len() == 24);
        Ok(())
    }
}
