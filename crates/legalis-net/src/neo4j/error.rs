//! Errors of the Neo4j client.

use crate::error::NetError;

/// Why a Neo4j request failed (carried by [`NetError::Neo4j`]).
///
/// Errors reported by the server keep their status code
/// (`Neo.<Classification>.<Category>.<Title>`) and are grouped by
/// classification. Transport failures, timeouts and HTTP statuses without
/// a Neo4j error body stay the generic [`NetError`] variants. No variant
/// carries a password or token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Neo4jError {
    /// Authentication or authorization failed (`Neo.ClientError.Security.*`,
    /// or HTTP 401/403).
    #[error("Neo4j authentication failed: {code}: {message}")]
    #[non_exhaustive]
    Auth {
        /// The Neo4j status code.
        code: String,
        /// The server's message.
        message: String,
    },

    /// The request was wrong (`Neo.ClientError.*`: syntax, constraint,
    /// unknown transaction, ...). Retrying the same request will fail
    /// again.
    #[error("Neo4j client error: {code}: {message}")]
    #[non_exhaustive]
    Client {
        /// The Neo4j status code.
        code: String,
        /// The server's message.
        message: String,
    },

    /// A temporary failure (`Neo.TransientError.*`: deadlock, leader
    /// switch, memory pressure); the whole transaction may be retried.
    #[error("Neo4j transient error: {code}: {message}")]
    #[non_exhaustive]
    Transient {
        /// The Neo4j status code.
        code: String,
        /// The server's message.
        message: String,
    },

    /// The database failed (`Neo.DatabaseError.*` or an unknown
    /// classification).
    #[error("Neo4j database error: {code}: {message}")]
    #[non_exhaustive]
    Database {
        /// The Neo4j status code.
        code: String,
        /// The server's message.
        message: String,
    },

    /// The transaction was committed, rolled back or closed by an earlier
    /// error; nothing was sent.
    #[error("the Neo4j transaction is closed")]
    TransactionClosed,

    /// A response, or a row value, did not have the expected shape.
    #[error("invalid Neo4j response: {reason}")]
    #[non_exhaustive]
    InvalidResponse {
        /// What was wrong.
        reason: String,
    },
}

impl Neo4jError {
    /// The error for a Neo4j status `code` and `message`.
    pub fn from_code(code: &str, message: &str) -> Self {
        let code_owned = code.chars().take(128).collect::<String>();
        let message = message.chars().take(1024).collect::<String>();
        if code.starts_with("Neo.ClientError.Security.") {
            Self::Auth {
                code: code_owned,
                message,
            }
        } else if code.starts_with("Neo.ClientError.") {
            Self::Client {
                code: code_owned,
                message,
            }
        } else if code.starts_with("Neo.TransientError.") {
            Self::Transient {
                code: code_owned,
                message,
            }
        } else {
            Self::Database {
                code: code_owned,
                message,
            }
        }
    }

    /// The Neo4j status code, when the server sent one.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Auth { code, .. }
            | Self::Client { code, .. }
            | Self::Transient { code, .. }
            | Self::Database { code, .. } => Some(code),
            _ => None,
        }
    }

    /// Whether retrying the whole transaction may succeed.
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Transient { .. })
    }

    /// Whether the credentials were refused.
    pub fn is_auth(&self) -> bool {
        matches!(self, Self::Auth { .. })
    }
}

impl From<Neo4jError> for NetError {
    fn from(error: Neo4jError) -> Self {
        NetError::Neo4j(Box::new(error))
    }
}

pub(crate) fn invalid_response(reason: impl Into<String>) -> NetError {
    Neo4jError::InvalidResponse {
        reason: reason.into(),
    }
    .into()
}
