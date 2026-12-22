//! Kinesis errors.

use crate::error::NetError;

/// A Kinesis failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum KinesisError {
    /// The service refused the request (`__type` of the JSON error body,
    /// for example `ResourceNotFoundException`, `AccessDeniedException`,
    /// `ValidationException`).
    #[error("Kinesis refused the request with HTTP {status} {code}: {message}")]
    Service {
        /// The HTTP status.
        status: u16,
        /// The error type, without the `namespace#` prefix.
        code: String,
        /// The error message.
        message: String,
    },
    /// The request is invalid and was not sent.
    #[error("invalid Kinesis request: {reason}")]
    InvalidRequest {
        /// Why.
        reason: String,
    },
    /// The request may or may not have been applied (the connection broke
    /// after it was sent, or the service answered with an internal error),
    /// and retrying could write the records twice. Enable
    /// [`super::KinesisClientBuilder::retry_ambiguous`] to retry anyway.
    #[error("the outcome of the Kinesis request to stream {stream} is unknown: {reason}")]
    OutcomeUnknown {
        /// The stream.
        stream: String,
        /// What happened.
        reason: String,
    },
    /// A record was refused, by the service or after the retries for
    /// throttling ran out (`ProvisionedThroughputExceededException`,
    /// `InternalFailure`, `KMSAccessDeniedException`, ...).
    #[error("Kinesis refused the record: {code}: {message}")]
    RecordFailed {
        /// The per-record error code.
        code: String,
        /// The per-record error message.
        message: String,
    },
    /// A record of [`super::KinesisClient::put_records`] was not sent,
    /// because an earlier request of the same call failed as a whole. It
    /// was not written; sending it again cannot create a duplicate.
    #[error("the Kinesis record was not sent: {reason}")]
    NotSent {
        /// The failure that stopped the call.
        reason: String,
    },
    /// The request carrying this record failed with an error that is not
    /// specific to Kinesis (a transport failure after the retries, an
    /// expired credential provider, ...).
    #[error("the Kinesis request failed: {reason}")]
    RequestFailed {
        /// The failure.
        reason: String,
    },
    /// The service's answer could not be understood.
    #[error("malformed Kinesis response: {reason}")]
    MalformedResponse {
        /// Why.
        reason: String,
    },
}

impl KinesisError {
    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidRequest {
            reason: reason.into(),
        }
    }

    pub(crate) fn malformed(reason: impl Into<String>) -> Self {
        Self::MalformedResponse {
            reason: reason.into(),
        }
    }

    /// The service or per-record error code, when there is one.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Service { code, .. } | Self::RecordFailed { code, .. } => Some(code),
            _ => None,
        }
    }
}

impl From<KinesisError> for NetError {
    fn from(error: KinesisError) -> Self {
        NetError::Kinesis(Box::new(error))
    }
}
