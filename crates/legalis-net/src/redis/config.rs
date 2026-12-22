//! Settings of the Redis client: protocol version, credentials, timeouts
//! and URL parsing.

use std::fmt;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::error::NetError;
use crate::redact::REDACTED;

/// The default Redis port.
pub const DEFAULT_PORT: u16 = 6379;

/// Which RESP version a connection speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Protocol {
    /// RESP2, which every Redis server speaks (the default). Credentials
    /// are sent with `AUTH`.
    #[default]
    Resp2,
    /// RESP3 through `HELLO 3`; a server that refuses it fails the
    /// connection with [`super::RedisError::Resp3Unsupported`].
    Resp3,
    /// RESP3 when the server accepts `HELLO 3`, otherwise RESP2.
    PreferResp3,
}

/// The negotiated protocol of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NegotiatedProtocol {
    /// RESP2.
    Resp2,
    /// RESP3.
    Resp3,
}

/// A password, optionally with an ACL user name (Redis 6+). Zeroised on
/// drop; never shown by `Debug`.
///
/// ```
/// use legalis_net::redis::RedisCredentials;
///
/// let c = RedisCredentials::user("cache", "s3cret")?;
/// assert_eq!(c.username(), Some("cache"));
/// assert!(!format!("{c:?}").contains("s3cret"));
/// assert!(RedisCredentials::password("").is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct RedisCredentials {
    username: Option<String>,
    password: Zeroizing<String>,
}

impl RedisCredentials {
    /// The password of the `default` user (`requirepass`).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for an empty password.
    pub fn password(password: impl Into<String>) -> Result<Self, NetError> {
        let password = Zeroizing::new(password.into());
        if password.is_empty() {
            return Err(NetError::invalid_request("an empty Redis password"));
        }
        Ok(Self {
            username: None,
            password,
        })
    }

    /// An ACL user and its password.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for an empty user name or password.
    pub fn user(
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<Self, NetError> {
        let username = username.into();
        if username.is_empty() {
            return Err(NetError::invalid_request("an empty Redis user name"));
        }
        let mut credentials = Self::password(password)?;
        credentials.username = Some(username);
        Ok(credentials)
    }

    /// The ACL user name, if any.
    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    pub(crate) fn secret(&self) -> &str {
        &self.password
    }
}

impl fmt::Debug for RedisCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedisCredentials")
            .field("username", &self.username)
            .field("password", &REDACTED)
            .finish()
    }
}

/// Limits for connecting, the TLS handshake, the connection handshake
/// (`HELLO` / `AUTH` / `SELECT`) and each command with its reply.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::redis::RedisTimeouts;
///
/// let t = RedisTimeouts::new().operation(Duration::from_millis(250));
/// assert_eq!(t.operation_timeout(), Duration::from_millis(250));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RedisTimeouts {
    connect: Duration,
    tls_handshake: Duration,
    operation: Duration,
}

impl Default for RedisTimeouts {
    fn default() -> Self {
        Self::new()
    }
}

impl RedisTimeouts {
    /// 5 s to connect, 5 s for the TLS handshake, 5 s per command (also
    /// used for the connection handshake).
    pub fn new() -> Self {
        Self {
            connect: Duration::from_secs(5),
            tls_handshake: Duration::from_secs(5),
            operation: Duration::from_secs(5),
        }
    }

    /// The same limit everywhere.
    pub fn uniform(limit: Duration) -> Self {
        Self {
            connect: limit,
            tls_handshake: limit,
            operation: limit,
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

    /// Default deadline of one call (command or pipeline), covering the
    /// wait for the connection, connecting, every attempt and the replies.
    pub fn operation(mut self, limit: Duration) -> Self {
        self.operation = limit;
        self
    }

    /// The connect limit.
    pub fn connect_timeout(&self) -> Duration {
        self.connect
    }

    /// The handshake limit.
    pub fn tls_handshake_timeout(&self) -> Duration {
        self.tls_handshake
    }

    /// The per-command limit.
    pub fn operation_timeout(&self) -> Duration {
        self.operation
    }
}

/// What a `redis://` or `rediss://` URL says.
#[derive(Clone)]
pub(crate) struct ParsedUrl {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: bool,
    pub(crate) credentials: Option<RedisCredentials>,
    pub(crate) database: u32,
    pub(crate) protocol: Option<Protocol>,
}

fn url_error(url: &str, reason: impl Into<String>) -> NetError {
    NetError::InvalidUrl {
        url: crate::redact::redact_url(url),
        reason: reason.into(),
    }
}

/// Percent-decode a URL component.
pub(crate) fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let value = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Parse `redis://[[user]:password@]host[:port][/db][?protocol=resp3]`
/// (`rediss://` for TLS).
pub(crate) fn parse_url(url: &str) -> Result<ParsedUrl, NetError> {
    let parsed = reqwest::Url::parse(url).map_err(|e| url_error(url, e.to_string()))?;
    let tls = match parsed.scheme() {
        "redis" => false,
        "rediss" => true,
        other => {
            return Err(url_error(
                url,
                format!("scheme {other:?} is not redis or rediss"),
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
    let port = parsed.port().unwrap_or(DEFAULT_PORT);
    let decode = |part: &str, what: &str| {
        percent_decode(part).ok_or_else(|| url_error(url, format!("malformed {what}")))
    };
    let credentials = match (parsed.username(), parsed.password()) {
        (_, None) if parsed.username().is_empty() => None,
        (_, None) => {
            return Err(url_error(
                url,
                "a user name without a password (write redis://user:password@host)",
            ));
        }
        ("", Some(password)) => Some(RedisCredentials::password(decode(password, "password")?)?),
        (user, Some(password)) => Some(RedisCredentials::user(
            decode(user, "user name")?,
            decode(password, "password")?,
        )?),
    };
    let path = parsed.path().trim_start_matches('/');
    let database = if path.is_empty() {
        0
    } else {
        path.parse::<u32>()
            .map_err(|_| url_error(url, "the path must be a database number"))?
    };
    let mut protocol = None;
    for (key, value) in parsed.query_pairs() {
        match (key.as_ref(), value.as_ref()) {
            ("protocol", "resp2" | "2") => protocol = Some(Protocol::Resp2),
            ("protocol", "resp3" | "3") => protocol = Some(Protocol::Resp3),
            (other, _) => {
                return Err(url_error(
                    url,
                    format!("unsupported URL parameter {other:?}"),
                ));
            }
        }
    }
    Ok(ParsedUrl {
        host,
        port,
        tls,
        credentials,
        database,
        protocol,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() -> Result<(), NetError> {
        let p = parse_url("redis://127.0.0.1")?;
        assert_eq!(
            (p.host.as_str(), p.port, p.tls, p.database),
            ("127.0.0.1", 6379, false, 0)
        );
        assert!(p.credentials.is_none());
        let p = parse_url("rediss://cache:p%40ss@redis.example:6380/3?protocol=resp3")?;
        assert!(p.tls);
        assert_eq!(p.database, 3);
        assert_eq!(p.protocol, Some(Protocol::Resp3));
        let c = p
            .credentials
            .ok_or(NetError::not_configured("credentials"))?;
        assert_eq!(c.username(), Some("cache"));
        assert_eq!(c.secret(), "p@ss");
        let p = parse_url("redis://:pw@[::1]:7000/")?;
        assert_eq!((p.host.as_str(), p.port), ("::1", 7000));
        assert_eq!(p.credentials.map(|c| c.username().is_none()), Some(true));
        for bad in [
            "http://h",
            "redis://",
            "redis://h/x",
            "redis://u@h",
            "redis://h?x=1",
            "redis://:%zz@h",
        ] {
            let err = parse_url(bad).err();
            assert!(err.is_some(), "{bad} accepted");
            assert!(!format!("{err:?}").contains("pw"), "{bad}");
        }
        // An empty password is no password.
        assert!(parse_url("redis://:@h")?.credentials.is_none());
        let err = parse_url("redis://:topsecret@h/x")
            .err()
            .map(|e| e.to_string());
        assert!(err.is_some_and(|e| !e.contains("topsecret")));
        Ok(())
    }
}
