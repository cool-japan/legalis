//! memcached-specific failures, carried in [`NetError::Memcached`].

use crate::error::NetError;

/// A memcached error reply, or a request refused before anything was sent.
///
/// Transport failures, timeouts and malformed replies are reported as
/// [`NetError::Transport`], [`NetError::Timeout`] and
/// [`NetError::Protocol`]. Keys and credentials never appear in messages.
///
/// ```
/// use legalis_net::NetError;
/// use legalis_net::memcached::MemcachedError;
///
/// let err: NetError = MemcachedError::AuthRequiresTls.into();
/// assert!(matches!(&err, NetError::Memcached(e) if **e == MemcachedError::AuthRequiresTls));
/// assert!(err.to_string().contains("without TLS"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MemcachedError {
    /// The server answered `ERROR`: it does not know the command.
    #[error("the memcached server does not support the command")]
    UnknownCommand,

    /// The server answered `CLIENT_ERROR <message>`.
    #[error("memcached rejected the request: {message}")]
    #[non_exhaustive]
    ClientError {
        /// The server's message.
        message: String,
    },

    /// The server answered `SERVER_ERROR <message>`.
    #[error("memcached server error: {message}")]
    #[non_exhaustive]
    ServerError {
        /// The server's message.
        message: String,
    },

    /// The key is empty, longer than 250 bytes, or contains whitespace or
    /// control characters (which would let it smuggle in a command).
    #[error("invalid memcached key: {reason}")]
    #[non_exhaustive]
    InvalidKey {
        /// Why the key was refused (the key itself is not shown).
        reason: String,
    },

    /// The value is larger than the configured limit; nothing was sent.
    #[error("memcached value of {size} bytes exceeds the limit of {limit} bytes")]
    #[non_exhaustive]
    ValueTooLarge {
        /// The value size in bytes.
        size: u64,
        /// The limit in bytes.
        limit: u64,
    },

    /// The server refused the credentials (ASCII authentication, memcached
    /// started with `-Y`).
    #[error("memcached authentication failed: {message}")]
    #[non_exhaustive]
    AuthenticationFailed {
        /// The server's message.
        message: String,
    },

    /// The server requires authentication and no credentials are
    /// configured.
    #[error("the memcached server requires authentication but no credentials are configured")]
    AuthenticationRequired,

    /// Credentials are configured for a connection without TLS, and
    /// sending them in clear text was not allowed.
    #[error(
        "memcached credentials would be sent without TLS \
         (use TLS, or allow_auth_without_tls)"
    )]
    AuthRequiresTls,
}

impl MemcachedError {
    /// Whether this is an authentication failure (wrong or missing
    /// credentials).
    pub fn is_auth_failure(&self) -> bool {
        matches!(
            self,
            Self::AuthenticationFailed { .. } | Self::AuthenticationRequired
        )
    }
}

impl From<MemcachedError> for NetError {
    fn from(err: MemcachedError) -> Self {
        NetError::Memcached(Box::new(err))
    }
}
