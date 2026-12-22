//! Errors of the OpenTimestamps client.

use crate::error::NetError;

/// Failures specific to OpenTimestamps: malformed or oversized proofs,
/// calendars that refuse or misbehave, and block-header sources that
/// return something other than a valid header for the requested height.
///
/// Carried by [`NetError::OpenTimestamps`]. Transport failures, timeouts
/// and HTTP status errors stay the generic [`NetError`] variants. A proof
/// whose attestation does not match the block is not an error: it is
/// reported as [`super::VerificationStatus::Invalid`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OtsError {
    /// The proof (or a calendar answer) is not a well-formed OpenTimestamps
    /// serialization: bad magic, unknown operation, truncated input,
    /// non-minimal integer, trailing bytes, repeated operation or
    /// attestation, ...
    #[error("malformed OpenTimestamps proof: {reason}")]
    #[non_exhaustive]
    Malformed {
        /// What was wrong.
        reason: String,
    },

    /// The proof exceeds one of this client's limits (size, depth, node
    /// count, message length, ...).
    #[error("OpenTimestamps limit exceeded: {what} (limit {limit})")]
    #[non_exhaustive]
    LimitExceeded {
        /// Which limit.
        what: String,
        /// The limit.
        limit: u64,
    },

    /// The proof uses something this client does not provide (a major
    /// version other than 1, a file hash other than SHA-1, RIPEMD-160 or
    /// SHA-256, ...).
    #[error("unsupported OpenTimestamps feature: {what}")]
    #[non_exhaustive]
    Unsupported {
        /// What is not supported.
        what: String,
    },

    /// The document (or digest) given for verification is not the one the
    /// proof is for.
    #[error("the proof is for a different document digest")]
    DigestMismatch,

    /// A pending attestation names a calendar that is not on the
    /// configured allow list, so it was not contacted.
    #[error("calendar {uri} is not on the allow list")]
    #[non_exhaustive]
    CalendarNotAllowed {
        /// The calendar URI from the proof.
        uri: String,
    },

    /// Fewer calendars than required accepted a submission.
    #[error("{succeeded} of the required {required} calendars accepted the digest: {failures:?}")]
    #[non_exhaustive]
    InsufficientCalendars {
        /// Calendars that had to succeed.
        required: usize,
        /// Calendars that succeeded.
        succeeded: usize,
        /// One redacted line per failed calendar.
        failures: Vec<String>,
    },

    /// A block-header source returned something that is not a valid header
    /// for the requested height (wrong length, hash mismatch, insufficient
    /// proof of work, malformed reply).
    #[error("block-header source {source_name} misbehaved: {reason}")]
    #[non_exhaustive]
    HeaderSource {
        /// The source, as configured (URLs redacted).
        source_name: String,
        /// What was wrong.
        reason: String,
    },

    /// Several block-header sources were configured and they returned
    /// different headers for the same height.
    #[error("block-header sources disagree at height {height}: {sources:?}")]
    #[non_exhaustive]
    SourcesDisagree {
        /// The block height.
        height: u32,
        /// `name: block hash` for each source.
        sources: Vec<String>,
    },
}

impl From<OtsError> for NetError {
    fn from(error: OtsError) -> Self {
        NetError::OpenTimestamps(Box::new(error))
    }
}

pub(crate) fn malformed(reason: impl Into<String>) -> NetError {
    OtsError::Malformed {
        reason: reason.into(),
    }
    .into()
}

pub(crate) fn limit(what: impl Into<String>, limit: u64) -> NetError {
    OtsError::LimitExceeded {
        what: what.into(),
        limit,
    }
    .into()
}

pub(crate) fn unsupported(what: impl Into<String>) -> NetError {
    OtsError::Unsupported { what: what.into() }.into()
}

pub(crate) fn header_source(source_name: &str, reason: impl Into<String>) -> NetError {
    OtsError::HeaderSource {
        source_name: source_name.to_string(),
        reason: reason.into(),
    }
    .into()
}
