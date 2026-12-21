//! Values, options and settings of the memcached client.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::NetError;
use crate::redact::REDACTED;

/// Expiration times up to this many seconds are relative; larger numbers
/// are absolute Unix times (memcached protocol, "Expiration times").
pub(crate) const RELATIVE_EXPIRY_LIMIT: u64 = 30 * 24 * 60 * 60;

/// An item read from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub(crate) value: Vec<u8>,
    pub(crate) flags: u32,
    pub(crate) cas: Option<u64>,
}

impl Item {
    /// The stored bytes.
    pub fn value(&self) -> &[u8] {
        &self.value
    }

    /// Consume the item, returning the stored bytes.
    pub fn into_value(self) -> Vec<u8> {
        self.value
    }

    /// The 32-bit client flags stored with the item.
    pub fn flags(&self) -> u32 {
        self.flags
    }

    /// The CAS token (only for `gets`).
    pub fn cas(&self) -> Option<u64> {
        self.cas
    }
}

/// When a stored item expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Expiry {
    /// Never (until evicted).
    #[default]
    Never,
    /// After this long. Durations over 30 days are sent as an absolute
    /// time computed from the client's clock, as the protocol requires; a
    /// zero duration expires the item immediately.
    After(Duration),
    /// At this time (a time in the past expires the item immediately).
    At(SystemTime),
}

impl Expiry {
    /// The protocol's `exptime` value.
    pub(crate) fn exptime(self, now: SystemTime) -> Result<i64, NetError> {
        let unix = |t: SystemTime| {
            t.duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .map_err(|_| NetError::invalid_request("expiry time before 1970"))
        };
        let to_i64 = |secs: u64| {
            i64::try_from(secs).map_err(|_| NetError::invalid_request("expiry time out of range"))
        };
        match self {
            Self::Never => Ok(0),
            Self::After(duration) if duration.is_zero() => Ok(-1),
            Self::After(duration) => {
                let secs = duration.as_secs() + u64::from(duration.subsec_nanos() > 0);
                if secs <= RELATIVE_EXPIRY_LIMIT {
                    to_i64(secs)
                } else {
                    let absolute = unix(now)?
                        .checked_add(secs)
                        .ok_or_else(|| NetError::invalid_request("expiry time out of range"))?;
                    to_i64(absolute)
                }
            }
            Self::At(time) => {
                if time <= now {
                    return Ok(-1);
                }
                let secs = unix(time)?;
                if secs <= RELATIVE_EXPIRY_LIMIT {
                    return Err(NetError::invalid_request(
                        "an absolute expiry this close to 1970 would be read as a relative one",
                    ));
                }
                to_i64(secs)
            }
        }
    }
}

/// Flags and expiry of a storage command.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::memcached::{Expiry, StoreOptions};
///
/// let options = StoreOptions::new()
///     .flags(1)
///     .expiry(Expiry::After(Duration::from_secs(300)));
/// assert_eq!(options.flags_value(), 1);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct StoreOptions {
    flags: u32,
    expiry: Expiry,
}

impl StoreOptions {
    /// Flags 0, no expiry.
    pub fn new() -> Self {
        Self::default()
    }

    /// The 32-bit client flags stored with the item.
    pub fn flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }

    /// When the item expires.
    pub fn expiry(mut self, expiry: Expiry) -> Self {
        self.expiry = expiry;
        self
    }

    /// The flags.
    pub fn flags_value(&self) -> u32 {
        self.flags
    }

    /// The expiry.
    pub fn expiry_value(&self) -> Expiry {
        self.expiry
    }
}

/// Result of a `cas` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CasOutcome {
    /// The item was stored.
    Stored,
    /// The item was modified since the token was read.
    Exists,
    /// The item does not exist (any more).
    NotFound,
}

/// Credentials for memcached's ASCII authentication (a server started with
/// `-Y <authfile>`). `Debug` never shows the password.
///
/// ```
/// use legalis_net::memcached::MemcachedCredentials;
///
/// let credentials = MemcachedCredentials::new("cache", "s3cret")?;
/// assert!(!format!("{credentials:?}").contains("s3cret"));
/// assert!(MemcachedCredentials::new("two words", "x").is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct MemcachedCredentials {
    username: String,
    password: String,
}

impl MemcachedCredentials {
    /// Credentials for `username`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] when the username is empty or contains
    /// whitespace or control characters, or the password is empty or
    /// contains control characters (the protocol sends them as one line).
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Result<Self, NetError> {
        let username = username.into();
        let password = password.into();
        if username.is_empty()
            || username
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(NetError::invalid_request(
                "a memcached username must be non-empty without whitespace or control characters",
            ));
        }
        if password.is_empty() || password.chars().any(char::is_control) {
            return Err(NetError::invalid_request(
                "a memcached password must be non-empty without control characters",
            ));
        }
        Ok(Self { username, password })
    }

    /// The username.
    pub fn username(&self) -> &str {
        &self.username
    }

    pub(crate) fn auth_line(&self) -> String {
        format!("{} {}", self.username, self.password)
    }
}

impl fmt::Debug for MemcachedCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemcachedCredentials")
            .field("username", &self.username)
            .field("password", &REDACTED)
            .finish()
    }
}

/// Limits for connecting, the TLS handshake and each operation (command
/// and complete reply).
///
/// ```
/// use std::time::Duration;
/// use legalis_net::memcached::MemcachedTimeouts;
///
/// let t = MemcachedTimeouts::new().operation(Duration::from_millis(250));
/// assert_eq!(t.operation_timeout(), Duration::from_millis(250));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MemcachedTimeouts {
    connect: Duration,
    tls_handshake: Duration,
    operation: Duration,
}

impl Default for MemcachedTimeouts {
    fn default() -> Self {
        Self::new()
    }
}

impl MemcachedTimeouts {
    /// 5 s to connect, 5 s for the handshake, 2 s per operation.
    pub fn new() -> Self {
        Self {
            connect: Duration::from_secs(5),
            tls_handshake: Duration::from_secs(5),
            operation: Duration::from_secs(2),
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

    /// Limit for one command and its complete reply.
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

    /// The per-operation limit.
    pub fn operation_timeout(&self) -> Duration {
        self.operation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exptime_encoding() -> Result<(), NetError> {
        let now = UNIX_EPOCH + Duration::from_secs(1_797_930_300);
        assert_eq!(Expiry::Never.exptime(now)?, 0);
        assert_eq!(Expiry::After(Duration::ZERO).exptime(now)?, -1);
        assert_eq!(Expiry::After(Duration::from_millis(1500)).exptime(now)?, 2);
        assert_eq!(
            Expiry::After(Duration::from_secs(RELATIVE_EXPIRY_LIMIT)).exptime(now)?,
            2_592_000
        );
        assert_eq!(
            Expiry::After(Duration::from_secs(RELATIVE_EXPIRY_LIMIT + 1)).exptime(now)?,
            1_797_930_300 + 2_592_001
        );
        assert_eq!(Expiry::At(now - Duration::from_secs(1)).exptime(now)?, -1);
        assert_eq!(
            Expiry::At(now + Duration::from_secs(10)).exptime(now)?,
            1_797_930_310
        );
        Ok(())
    }
}
