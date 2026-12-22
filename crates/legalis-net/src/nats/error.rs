//! NATS-specific failures, carried in [`NetError::Nats`].

use crate::error::NetError;

/// A NATS error: a refusal by the server, a JetStream API error, or a
/// request refused before anything was sent.
///
/// Transport failures, timeouts and malformed frames are reported as
/// [`NetError::Transport`], [`NetError::Timeout`] and
/// [`NetError::Protocol`]. Credentials never appear in messages.
///
/// ```
/// use legalis_net::NetError;
/// use legalis_net::nats::NatsError;
///
/// fn retryable(err: &NetError) -> bool {
///     match err.as_nats() {
///         Some(NatsError::NoResponders { .. }) => true,
///         Some(_) => false,
///         None => err.is_timeout(),
///     }
/// }
/// let err: NetError = NatsError::Closed.into();
/// assert!(!retryable(&err));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NatsError {
    /// The server refused the credentials (`-ERR 'Authorization
    /// Violation'`), or the server requires credentials and none are
    /// configured.
    #[error("NATS authentication failed: {message}")]
    #[non_exhaustive]
    AuthenticationFailed {
        /// The server's message.
        message: String,
    },

    /// Credentials are configured for a connection without TLS, and
    /// sending them in clear text was not allowed.
    #[error("NATS credentials would be sent without TLS (use TLS, or allow_auth_without_tls)")]
    AuthRequiresTls,

    /// TLS is configured but the server offers none (no `tls_required` or
    /// `tls_available` in its `INFO`). The client never falls back to
    /// plain text.
    #[error("the NATS server does not offer TLS")]
    TlsUnavailable,

    /// The server requires TLS and none is configured.
    #[error("the NATS server requires TLS but none is configured")]
    TlsRequired,

    /// NKey or JWT authentication is configured but the server sent no
    /// nonce to sign.
    #[error("the NATS server sent no nonce to sign")]
    NoNonce,

    /// The server reported an error (`-ERR '...'`) that ends the
    /// connection or refuses an operation.
    #[error("NATS server error: {message}")]
    #[non_exhaustive]
    Server {
        /// The server's message, without quotes.
        message: String,
    },

    /// The server refused a publish or subscription for lack of
    /// permission (`-ERR 'Permissions Violation ...'`). The connection
    /// stays open.
    #[error("NATS permissions violation: {message}")]
    #[non_exhaustive]
    PermissionViolation {
        /// The server's message.
        message: String,
    },

    /// A request found no subscriber (status 503).
    #[error("no responders for NATS request on {subject}")]
    #[non_exhaustive]
    NoResponders {
        /// The request subject.
        subject: String,
    },

    /// The message is larger than the server's `max_payload`; nothing was
    /// sent.
    #[error("NATS message of {size} bytes exceeds the server's max_payload of {limit} bytes")]
    #[non_exhaustive]
    PayloadTooLarge {
        /// Headers and payload, in bytes.
        size: u64,
        /// The server's limit.
        limit: u64,
    },

    /// Headers were given but the server does not support them (`headers`
    /// false in `INFO`, servers before 2.2).
    #[error("the NATS server does not support message headers")]
    HeadersUnsupported,

    /// A subject, queue group, header or other argument is not valid;
    /// nothing was sent.
    #[error("invalid NATS request: {reason}")]
    #[non_exhaustive]
    InvalidRequest {
        /// Why it was refused.
        reason: String,
    },

    /// The connection is closed (by [`super::NatsClient::close`], or after
    /// reconnection gave up).
    #[error("the NATS connection is closed")]
    Closed,

    /// The connection was lost while the operation waited for the server;
    /// a request's reply or a flush's `PONG` cannot arrive any more.
    #[error("the NATS connection was lost during {operation}")]
    #[non_exhaustive]
    Disconnected {
        /// What was waiting.
        operation: String,
    },

    /// The JetStream API answered with an error.
    #[error("JetStream error {code}/{err_code}: {description}")]
    #[non_exhaustive]
    JetStream {
        /// The HTTP-like status code (404, 503, ...).
        code: u16,
        /// The JetStream error code (10059 stream not found, ...).
        err_code: u32,
        /// The description.
        description: String,
    },

    /// No acknowledgement of a JetStream publish arrived within the
    /// attempts (timeouts, or the connection was lost). The message may or
    /// may not be stored. Publishing it again with
    /// [`super::jetstream::PublishOptions::message_id`]`(message_id)`
    /// within the stream's duplicate window stores it at most once.
    #[error("the outcome of the JetStream publish (message id {message_id}) is unknown: {reason}")]
    #[non_exhaustive]
    PublishOutcomeUnknown {
        /// The `Nats-Msg-Id` the message was sent with.
        message_id: String,
        /// The last failure.
        reason: String,
    },

    /// A JetStream reply did not have the expected shape.
    #[error("unexpected JetStream reply to {api}: {reason}")]
    #[non_exhaustive]
    UnexpectedReply {
        /// The API subject or operation.
        api: String,
        /// What was wrong.
        reason: String,
    },

    /// The client offers no implementation of this feature. Nothing was
    /// sent.
    #[error("not supported by this NATS client: {what}")]
    #[non_exhaustive]
    Unsupported {
        /// What is missing.
        what: String,
    },
}

impl NatsError {
    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidRequest {
            reason: reason.into(),
        }
    }

    pub(crate) fn disconnected(operation: impl Into<String>) -> Self {
        Self::Disconnected {
            operation: operation.into(),
        }
    }

    /// Classify a `-ERR` message: permission errors keep the connection,
    /// authorization errors and the rest end it.
    pub(crate) fn from_server(message: &str) -> Self {
        let message = message.trim().trim_matches('\'').to_string();
        let lower = message.to_ascii_lowercase();
        if lower.starts_with("permissions violation") {
            Self::PermissionViolation { message }
        } else if lower.contains("authorization violation")
            || lower.contains("authentication")
            || lower.contains("user authentication")
        {
            Self::AuthenticationFailed { message }
        } else {
            Self::Server { message }
        }
    }

    /// Whether the server keeps the connection open after this `-ERR`.
    pub(crate) fn keeps_connection(&self) -> bool {
        matches!(self, Self::PermissionViolation { .. })
            || matches!(self, Self::Server { message } if message.to_ascii_lowercase().starts_with("invalid"))
    }

    /// Whether this is an authentication failure.
    pub fn is_auth_failure(&self) -> bool {
        matches!(self, Self::AuthenticationFailed { .. })
    }
}

impl From<NatsError> for NetError {
    fn from(err: NatsError) -> Self {
        NetError::Nats(Box::new(err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_errors_are_classified() {
        assert!(matches!(
            NatsError::from_server(" 'Authorization Violation'"),
            NatsError::AuthenticationFailed { .. }
        ));
        let e = NatsError::from_server("'Permissions Violation for Publish to \"x\"'");
        assert!(matches!(e, NatsError::PermissionViolation { .. }));
        assert!(e.keeps_connection());
        let e = NatsError::from_server("'Invalid Subject'");
        assert!(e.keeps_connection());
        let e = NatsError::from_server("'Stale Connection'");
        assert!(!e.keeps_connection());
        assert_eq!(e.to_string(), "NATS server error: Stale Connection");
    }
}
