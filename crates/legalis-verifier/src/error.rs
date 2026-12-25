//! The error type of this crate's new, fallible entry points.
//!
//! Functions added in 0.1.7 that can fail return [`VerifierError`]. A
//! capability that is absent at run time is never replaced by a placeholder
//! result:
//!
//! * [`VerifierError::NotConfigured`]: it exists in this build but needs
//!   something that was not supplied (credentials, an endpoint, a key, a
//!   trust anchor, the path of an external program);
//! * [`VerifierError::Unsupported`]: it cannot exist in this build (a cargo
//!   feature is off, it needs hardware or native code, or the scheme is
//!   known to be broken);
//! * [`VerifierError::ProverNotInstalled`]: an external proof assistant was
//!   not found.
//!
//! Errors of the foundations (legalis-core's
//! [`BackendError`], legalis-crypto's
//! [`CryptoError`](legalis_crypto::CryptoError)) convert with `?`.

use legalis_core::backend::BackendError;

/// An error of a fallible entry point of this crate.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifierError {
    /// The capability exists but has not been configured.
    #[error("not configured: {what}")]
    NotConfigured {
        /// What is missing.
        what: String,
    },
    /// The capability cannot be provided by this build.
    #[error("unsupported: {what}")]
    Unsupported {
        /// What is not supported.
        what: String,
    },
    /// An external proof assistant was not found.
    #[error("prover not installed: {prover} ({detail})")]
    ProverNotInstalled {
        /// The prover (`coqc`, `isabelle`, ...).
        prover: String,
        /// Where it was looked for.
        detail: String,
    },
    /// An external program ran longer than its time limit and was stopped.
    #[error("timed out after {millis} ms: {what}")]
    Timeout {
        /// What was running.
        what: String,
        /// The limit in milliseconds.
        millis: u64,
    },
    /// The input cannot be processed.
    #[error("invalid input: {reason}")]
    InvalidInput {
        /// Why.
        reason: String,
    },
    /// A cryptographic operation failed (also: a signature does not verify).
    #[error("cryptography: {0}")]
    Crypto(String),
    /// A network operation failed. `outcome_unknown` is true when the peer
    /// may have acted on the request (never treat that as success or retry a
    /// non-idempotent request blindly).
    #[error("network: {message}")]
    Network {
        /// The error.
        message: String,
        /// Whether the peer may have received and acted on the request.
        outcome_unknown: bool,
    },
    /// An operating-system or file error.
    #[error("i/o: {0}")]
    Io(String),
}

impl VerifierError {
    /// Shorthand for [`VerifierError::NotConfigured`].
    pub fn not_configured(what: impl Into<String>) -> Self {
        Self::NotConfigured { what: what.into() }
    }

    /// Shorthand for [`VerifierError::Unsupported`].
    pub fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported { what: what.into() }
    }

    /// Shorthand for [`VerifierError::InvalidInput`].
    pub fn invalid_input(reason: impl Into<String>) -> Self {
        Self::InvalidInput {
            reason: reason.into(),
        }
    }

    /// Whether this is [`VerifierError::NotConfigured`].
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        matches!(self, Self::NotConfigured { .. })
    }

    /// Whether this is [`VerifierError::Unsupported`].
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported { .. })
    }
}

impl From<BackendError> for VerifierError {
    fn from(err: BackendError) -> Self {
        if err.is_not_configured() {
            Self::NotConfigured {
                what: err.what().to_string(),
            }
        } else {
            Self::Unsupported {
                what: err.what().to_string(),
            }
        }
    }
}

impl From<legalis_crypto::CryptoError> for VerifierError {
    fn from(err: legalis_crypto::CryptoError) -> Self {
        Self::Crypto(err.to_string())
    }
}

impl From<legalis_core::digest::DigestError> for VerifierError {
    fn from(err: legalis_core::digest::DigestError) -> Self {
        Self::InvalidInput {
            reason: err.to_string(),
        }
    }
}

#[cfg(any(
    feature = "timestamp",
    feature = "opentimestamps",
    feature = "tee-attestation"
))]
impl From<legalis_net::NetError> for VerifierError {
    /// A missing configuration stays [`VerifierError::NotConfigured`];
    /// everything else is [`VerifierError::Network`], with
    /// `outcome_unknown` from
    /// [`NetError::is_outcome_unknown`](legalis_net::NetError::is_outcome_unknown).
    fn from(err: legalis_net::NetError) -> Self {
        if err.is_not_configured() {
            Self::NotConfigured {
                what: err.to_string(),
            }
        } else {
            Self::Network {
                message: err.to_string(),
                outcome_unknown: err.is_outcome_unknown(),
            }
        }
    }
}

impl From<std::io::Error> for VerifierError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_errors_keep_their_kind() {
        let e: VerifierError = BackendError::not_configured("TSA endpoint").into();
        assert!(e.is_not_configured());
        assert_eq!(e.to_string(), "not configured: TSA endpoint");
        let e: VerifierError = BackendError::unsupported("SGX enclave").into();
        assert!(e.is_unsupported());
    }
}
