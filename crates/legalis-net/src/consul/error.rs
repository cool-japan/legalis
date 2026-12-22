//! Errors of the Consul client.

use crate::error::NetError;

/// A Consul agent refused a request, or its answer failed a local check.
///
/// Messages never contain the ACL token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConsulError {
    /// The ACL token is missing, unknown, or lacks the permission (403).
    /// Never retried.
    #[error("Consul denied access: {message}")]
    AccessDenied {
        /// The agent's message (for example `Permission denied`).
        message: String,
    },
    /// The service, check or key does not exist (404 where the API uses it
    /// for that; a missing KV key is `Ok(None)` instead).
    #[error("Consul has no {what}")]
    NotFound {
        /// What was looked for.
        what: String,
    },
    /// Any other refusal (after the retry policy, for retryable statuses).
    #[error("Consul answered HTTP {status}: {message}")]
    Status {
        /// The HTTP status.
        status: u16,
        /// The agent's message.
        message: String,
    },
    /// The answer is not what the API documents.
    #[error("malformed answer from Consul: {reason}")]
    MalformedResponse {
        /// What is wrong.
        reason: String,
    },
    /// The request was refused locally before sending.
    #[error("invalid Consul request: {reason}")]
    InvalidRequest {
        /// What is wrong.
        reason: String,
    },
}

impl ConsulError {
    pub(crate) fn invalid(reason: impl Into<String>) -> NetError {
        Self::InvalidRequest {
            reason: reason.into(),
        }
        .into()
    }

    pub(crate) fn malformed(reason: impl Into<String>) -> NetError {
        Self::MalformedResponse {
            reason: reason.into(),
        }
        .into()
    }
}

impl From<ConsulError> for NetError {
    fn from(error: ConsulError) -> Self {
        NetError::Consul(Box::new(error))
    }
}
