//! Redis-specific failures, carried in [`NetError::Redis`].

use std::fmt;

use crate::error::NetError;

/// An error reply from the server (`-ERR ...`, `-WRONGTYPE ...`, RESP3 blob
/// errors).
///
/// The first word of the message is the error code by Redis convention
/// (`ERR`, `WRONGTYPE`, `NOAUTH`, `MOVED`, ...).
///
/// ```
/// use legalis_net::redis::ServerError;
///
/// let err = ServerError::new("WRONGTYPE Operation against a key holding the wrong kind of value");
/// assert_eq!(err.code(), "WRONGTYPE");
/// assert!(err.message().starts_with("WRONGTYPE"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerError {
    message: String,
}

impl ServerError {
    /// An error reply with this full message (code first).
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// The error code: the first word of the message (`ERR`, `WRONGTYPE`,
    /// `NOAUTH`, ...), or the whole message when it has no space.
    pub fn code(&self) -> &str {
        self.message
            .split_once(' ')
            .map_or(self.message.as_str(), |(code, _)| code)
    }

    /// The full message, code included.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Whether the server reports a temporary condition that may clear by
    /// itself (`LOADING`, `BUSY`, `TRYAGAIN`, `MASTERDOWN`).
    pub fn is_transient(&self) -> bool {
        matches!(self.code(), "LOADING" | "BUSY" | "TRYAGAIN" | "MASTERDOWN")
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ServerError {}

/// A Redis error: a server error reply, a refused handshake, a reply of the
/// wrong shape for a typed helper, or a request refused before anything was
/// sent.
///
/// Transport failures, timeouts and malformed frames are reported as
/// [`NetError::Transport`], [`NetError::Timeout`] and
/// [`NetError::Protocol`]. Passwords never appear in messages.
///
/// ```
/// use legalis_net::NetError;
/// use legalis_net::redis::RedisError;
///
/// let err: NetError = RedisError::AuthRequiresTls.into();
/// assert!(err.as_redis().is_some_and(|e| *e == RedisError::AuthRequiresTls));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RedisError {
    /// The server answered the command with an error reply.
    #[error("Redis error reply: {0}")]
    Server(ServerError),

    /// The server refused the credentials (`WRONGPASS`, or a server
    /// without a password that was sent one).
    #[error("Redis authentication failed: {0}")]
    AuthenticationFailed(ServerError),

    /// The server requires authentication (`NOAUTH`) and no credentials
    /// are configured.
    #[error("the Redis server requires authentication but no credentials are configured")]
    AuthenticationRequired,

    /// Credentials are configured for a connection without TLS, and
    /// sending them in clear text was not allowed.
    #[error(
        "Redis credentials would be sent without TLS \
         (use TLS, or allow_auth_without_tls)"
    )]
    AuthRequiresTls,

    /// RESP3 was required and the server does not speak it (`HELLO`
    /// refused): the server predates Redis 6 or disables RESP3.
    #[error("the Redis server does not support RESP3: {0}")]
    Resp3Unsupported(ServerError),

    /// The connection broke after a command that is not safe to repeat had
    /// been sent, so it may or may not have been executed. It was not sent
    /// again. Read the state back before deciding to retry.
    #[error("the outcome of Redis {command} is unknown (connection lost after sending: {cause})")]
    #[non_exhaustive]
    OutcomeUnknown {
        /// The command name.
        command: String,
        /// What went wrong after sending.
        cause: String,
    },

    /// A typed helper received a reply of a shape the command never
    /// produces (for example a string where `INCR` returns an integer).
    #[error("unexpected Redis reply to {command}: {got}")]
    #[non_exhaustive]
    UnexpectedReply {
        /// The command name.
        command: String,
        /// A short description of what was received.
        got: String,
    },

    /// A client-side bound was reached (for example more keys than the
    /// caller allowed in [`super::RedisClient::scan_all`]).
    #[error("{what} exceed the limit of {limit}")]
    #[non_exhaustive]
    LimitExceeded {
        /// What was counted.
        what: String,
        /// The limit.
        limit: u64,
    },

    /// The command was refused before anything was sent (no arguments, an
    /// argument the helper does not allow, a pipeline that is empty, ...).
    #[error("invalid Redis request: {reason}")]
    #[non_exhaustive]
    InvalidRequest {
        /// Why it was refused.
        reason: String,
    },
}

impl RedisError {
    /// The server error reply inside [`RedisError::Server`],
    /// [`RedisError::AuthenticationFailed`] or
    /// [`RedisError::Resp3Unsupported`].
    pub fn server_error(&self) -> Option<&ServerError> {
        match self {
            Self::Server(e) | Self::AuthenticationFailed(e) | Self::Resp3Unsupported(e) => Some(e),
            _ => None,
        }
    }

    /// Whether this is an authentication failure (wrong or missing
    /// credentials).
    pub fn is_auth_failure(&self) -> bool {
        matches!(
            self,
            Self::AuthenticationFailed(_) | Self::AuthenticationRequired
        )
    }

    pub(crate) fn unexpected(command: &str, got: &super::Value) -> Self {
        Self::UnexpectedReply {
            command: command.to_string(),
            got: got.kind_name().to_string(),
        }
    }

    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidRequest {
            reason: reason.into(),
        }
    }
}

impl From<RedisError> for NetError {
    fn from(err: RedisError) -> Self {
        NetError::Redis(Box::new(err))
    }
}
