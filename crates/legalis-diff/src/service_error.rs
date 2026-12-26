//! The error type of the integrations of this crate (key material, object
//! storage, caches, ledgers, time-stamp authorities, models, identity
//! providers) and its bridge to [`DiffError`].
//!
//! [`DiffError`] existed in 0.1.6 and is not `#[non_exhaustive]`, so a patch
//! release cannot give it new variants. New code returns [`ServiceError`];
//! where an entry point keeps returning a [`DiffError`], the conversion puts
//! the stable text of the [`ServiceError`] into
//! [`DiffError::UnsupportedOperation`], and [`DiffError::backend_error`],
//! [`DiffError::is_not_configured`], [`DiffError::is_unsupported`] and
//! [`DiffError::is_outcome_unknown`] recover the kind from it.
//!
//! The rule for every integration: an absent capability is
//! [`ServiceError::NotConfigured`] (an endpoint, a credential, a model, a key
//! is missing: configure it and the same call does the real work) or
//! [`ServiceError::Unsupported`] (it cannot exist in this build, for example a
//! GPU driver, or its cargo feature is off). Neither is ever replaced by a
//! placeholder result or by a silent fall-back to a local substitute.

use crate::DiffError;
use legalis_core::backend::BackendError;
use thiserror::Error;

/// Result type of the integrations of this crate.
pub type ServiceResult<T> = Result<T, ServiceError>;

const OUTCOME_UNKNOWN_PREFIX: &str = "outcome unknown: ";
const PENDING_PREFIX: &str = "pending: ";

/// An error of an integration of this crate.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServiceError {
    /// The capability exists in this build but is not configured.
    #[error("not configured: {what}")]
    NotConfigured {
        /// What is missing, for example `"Ethereum JSON-RPC endpoint"`.
        what: String,
    },
    /// The capability cannot be provided by this build.
    #[error("unsupported: {what}")]
    Unsupported {
        /// What is not supported, naming what would provide it.
        what: String,
    },
    /// The input is malformed or violates a documented limit.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// Authentication or authorization was refused (invalid token, untrusted
    /// signer, wrong key).
    #[error("refused: {0}")]
    Refused(String),
    /// Stored or received data failed an integrity check.
    #[error("integrity check failed: {0}")]
    Integrity(String),
    /// State could not be written durably; the operation that needed it was
    /// not performed.
    #[error("persistence failed: {0}")]
    Persistence(String),
    /// A remote operation may or may not have taken effect. Never retried
    /// automatically for a non-idempotent operation, and never reported as
    /// done or as plainly failed.
    #[error("outcome unknown: {0}")]
    OutcomeUnknown(String),
    /// Something that was needed earlier could not be obtained at that time;
    /// the text says what and why. Trying again may help.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// An external command could not be started or did not end with success.
    #[error("command failed: {0}")]
    CommandFailed(String),
    /// The operation was started and is not finished; nothing went wrong.
    /// Call again later.
    #[error("pending: {0}")]
    Pending(String),
    /// A fault inside this crate (a worker thread could not start).
    #[error("internal error: {0}")]
    Internal(String),
    /// A network operation failed.
    #[error("network: {0}")]
    Network(Box<legalis_net::NetError>),
    /// A cryptographic operation failed.
    #[error("cryptography: {0}")]
    Crypto(Box<legalis_crypto::CryptoError>),
    /// A diff operation failed.
    #[error(transparent)]
    Diff(Box<DiffError>),
}

impl ServiceError {
    /// Shorthand for [`ServiceError::NotConfigured`].
    pub fn not_configured(what: impl Into<String>) -> Self {
        Self::NotConfigured { what: what.into() }
    }

    /// Shorthand for [`ServiceError::Unsupported`].
    pub fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported { what: what.into() }
    }

    /// Shorthand for [`ServiceError::InvalidInput`].
    pub fn invalid(what: impl Into<String>) -> Self {
        Self::InvalidInput(what.into())
    }

    /// The absent capability this error reports, if it reports one (directly,
    /// or as reported by legalis-net or legalis-crypto).
    #[must_use]
    pub fn backend_error(&self) -> Option<BackendError> {
        match self {
            Self::NotConfigured { what } => Some(BackendError::not_configured(what.clone())),
            Self::Unsupported { what } => Some(BackendError::unsupported(what.clone())),
            Self::Network(err) => match err.as_ref() {
                legalis_net::NetError::NotConfigured { what, .. } => {
                    Some(BackendError::not_configured(what.clone()))
                }
                _ => None,
            },
            Self::Crypto(err) => BackendError::from_crypto(err),
            Self::Diff(err) => err.backend_error(),
            _ => None,
        }
    }

    /// Whether the capability is not configured.
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        self.backend_error().is_some_and(|b| b.is_not_configured())
    }

    /// Whether the capability is not supported by this build.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        self.backend_error().is_some_and(|b| b.is_unsupported())
    }

    /// Whether the operation was started and is not finished.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        match self {
            Self::Pending(_) => true,
            Self::Diff(err) => err.is_pending(),
            _ => false,
        }
    }

    /// Whether the operation may have taken effect although it failed. Do not
    /// repeat it blindly.
    #[must_use]
    pub fn is_outcome_unknown(&self) -> bool {
        match self {
            Self::OutcomeUnknown(_) => true,
            Self::Network(err) => err.is_outcome_unknown(),
            Self::Crypto(err) => err.is_outcome_unknown(),
            Self::Diff(err) => err.is_outcome_unknown(),
            _ => false,
        }
    }
}

impl From<BackendError> for ServiceError {
    fn from(err: BackendError) -> Self {
        if err.is_unsupported() {
            Self::unsupported(err.what())
        } else {
            Self::not_configured(err.what())
        }
    }
}

impl From<legalis_net::NetError> for ServiceError {
    fn from(err: legalis_net::NetError) -> Self {
        Self::Network(Box::new(err))
    }
}

impl From<legalis_crypto::CryptoError> for ServiceError {
    fn from(err: legalis_crypto::CryptoError) -> Self {
        Self::Crypto(Box::new(err))
    }
}

impl From<DiffError> for ServiceError {
    fn from(err: DiffError) -> Self {
        Self::Diff(Box::new(err))
    }
}

impl From<ServiceError> for DiffError {
    fn from(err: ServiceError) -> Self {
        if let ServiceError::Diff(inner) = err {
            return *inner;
        }
        if let Some(backend) = err.backend_error() {
            return backend.into();
        }
        if err.is_outcome_unknown() {
            let text = err.to_string();
            return DiffError::UnsupportedOperation(if text.starts_with(OUTCOME_UNKNOWN_PREFIX) {
                text
            } else {
                format!("{OUTCOME_UNKNOWN_PREFIX}{text}")
            });
        }
        match err {
            ServiceError::Refused(what) => DiffError::AuthenticationFailed(what),
            ServiceError::Integrity(what) => DiffError::ChainIntegrity(what),
            ServiceError::InvalidInput(what) => DiffError::InvalidComparison(what),
            ServiceError::Crypto(inner) => (*inner).into(),
            other => DiffError::UnsupportedOperation(other.to_string()),
        }
    }
}

impl From<BackendError> for DiffError {
    /// Keeps the stable `not configured: ` / `unsupported: ` text, so that
    /// [`DiffError::backend_error`] recovers the value.
    fn from(err: BackendError) -> Self {
        DiffError::UnsupportedOperation(err.to_string())
    }
}

impl From<legalis_crypto::CryptoError> for DiffError {
    fn from(err: legalis_crypto::CryptoError) -> Self {
        if let Some(backend) = BackendError::from_crypto(&err) {
            return backend.into();
        }
        if err.is_verification_failure() || err.is_key_not_found() || err.is_key_unusable() {
            DiffError::AuthenticationFailed(err.to_string())
        } else if err.is_malformed() {
            DiffError::SerializationError(err.to_string())
        } else {
            DiffError::UnsupportedOperation(err.to_string())
        }
    }
}

impl DiffError {
    /// The absent capability this error reports, if it is one.
    #[must_use]
    pub fn backend_error(&self) -> Option<BackendError> {
        match self {
            DiffError::UnsupportedOperation(message) => BackendError::parse_message(message),
            _ => None,
        }
    }

    /// Whether this error reports a capability that is not configured.
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        self.backend_error().is_some_and(|b| b.is_not_configured())
    }

    /// Whether this error reports a capability this build does not support.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        self.backend_error().is_some_and(|b| b.is_unsupported())
    }

    /// Whether this error reports a remote operation that may or may not have
    /// taken effect.
    #[must_use]
    pub fn is_outcome_unknown(&self) -> bool {
        matches!(self, DiffError::UnsupportedOperation(message)
            if message.starts_with(OUTCOME_UNKNOWN_PREFIX))
    }

    /// Whether this error reports an operation that was started and is not
    /// finished: call again later.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        matches!(self, DiffError::UnsupportedOperation(message)
            if message.starts_with(PENDING_PREFIX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_capabilities_survive_the_bridge() {
        let missing: DiffError = ServiceError::not_configured("Redis URL").into();
        assert!(missing.is_not_configured() && !missing.is_unsupported());
        assert_eq!(
            missing.backend_error().map(|b| b.what().to_string()),
            Some("Redis URL".to_string())
        );
        let gpu: DiffError = BackendError::unsupported("GPU device").into();
        assert!(gpu.is_unsupported());
        let net: ServiceError = legalis_net::NetError::not_configured("RPC endpoint").into();
        assert!(net.is_not_configured());
        assert!(DiffError::from(net).is_not_configured());
    }

    #[test]
    fn an_unknown_outcome_survives_the_bridge() {
        let bridged: DiffError = ServiceError::OutcomeUnknown("transaction sent".into()).into();
        assert!(bridged.is_outcome_unknown() && bridged.backend_error().is_none());
        assert!(ServiceError::from(bridged).is_outcome_unknown());
        let pending: DiffError = ServiceError::Pending("not mined".into()).into();
        assert!(pending.is_pending() && !pending.is_outcome_unknown());
        assert!(ServiceError::from(pending).is_pending());
    }

    #[test]
    fn other_errors_keep_their_meaning() {
        assert!(matches!(
            DiffError::from(ServiceError::Refused("bad key".into())),
            DiffError::AuthenticationFailed(_)
        ));
        let back: DiffError = ServiceError::from(DiffError::EmptyStatute("x".into())).into();
        assert!(matches!(back, DiffError::EmptyStatute(_)));
    }
}
