//! The error type of the integrations of this crate (directory services,
//! single sign-on, key services, network peers, models, databases) and its
//! bridge to [`RegistryError`].
//!
//! [`RegistryError`] existed in 0.1.6 and is not `#[non_exhaustive]`, so a
//! patch release cannot give it new variants. New code returns
//! [`ServiceError`] instead; where an old entry point must keep returning a
//! [`RegistryError`], the conversion puts the stable text of the
//! [`ServiceError`] into [`RegistryError::InvalidOperation`], and
//! [`RegistryError::backend_error`] / [`RegistryError::is_not_configured`] /
//! [`RegistryError::is_unsupported`] recover the kind from it.
//!
//! The rule for every integration of this crate: an absent capability is
//! [`ServiceError::NotConfigured`] (an endpoint, a credential, a model, a key
//! is missing: configure it and the same call does the real work) or
//! [`ServiceError::Unsupported`] (it cannot exist in a Pure Rust build, e.g.
//! PKCS#11 hardware, or its cargo feature is off). Neither is ever replaced by
//! a placeholder result or a silent fall-back to a local substitute.

use legalis_core::backend::BackendError;
use thiserror::Error;

use crate::RegistryError;

/// Result type of the integrations of this crate.
pub type ServiceResult<T> = Result<T, ServiceError>;

/// An error of an integration of this crate.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServiceError {
    /// The capability exists in this build but is not configured (missing
    /// endpoint, credential, key, model path, ...).
    #[error("not configured: {what}")]
    NotConfigured {
        /// What is missing, e.g. `"LDAP service account"`.
        what: String,
    },
    /// The capability cannot be provided by this build (hardware, native
    /// code, or a cargo feature that is switched off).
    #[error("unsupported: {what}")]
    Unsupported {
        /// What is not supported, naming what would provide it.
        what: String,
    },
    /// The input is malformed or violates a documented limit.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// Authentication or authorization was refused (wrong password, invalid
    /// token, untrusted signer, peer not allowed).
    #[error("refused: {0}")]
    Refused(String),
    /// Stored or received data failed an integrity check (broken chain,
    /// wrong digest, tampered envelope).
    #[error("integrity check failed: {0}")]
    Integrity(String),
    /// State could not be written durably (a one-time key reservation, a
    /// checkpoint); the operation that needed it was not performed.
    #[error("persistence failed: {0}")]
    Persistence(String),
    /// A remote operation may or may not have taken effect (the request was
    /// sent but no acknowledgement arrived). Never retried automatically for
    /// a non-idempotent operation, and never reported as delivered.
    ///
    /// `From<legalis_net::NetError>` cannot recognise it (each messaging
    /// protocol has its own outcome-unknown error behind its own feature):
    /// code that talks to a message broker maps that error to this variant
    /// explicitly.
    #[error("outcome unknown: {0}")]
    OutcomeUnknown(String),
    /// A fault inside this crate (a worker thread could not start, an
    /// operation panicked). Not an absent capability.
    #[error("internal error: {0}")]
    Internal(String),
    /// A network operation failed.
    #[error("network: {0}")]
    Network(Box<legalis_net::NetError>),
    /// A cryptographic operation failed.
    #[error("cryptography: {0}")]
    Crypto(Box<legalis_crypto::CryptoError>),
    /// An operation of the registry itself failed.
    #[error(transparent)]
    Registry(Box<RegistryError>),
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

    /// Whether the capability is not configured (directly, or as reported by
    /// legalis-net / legalis-crypto).
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        self.backend_error()
            .is_some_and(|backend| backend.is_not_configured())
    }

    /// Whether the capability is not supported by this build.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        self.backend_error()
            .is_some_and(|backend| backend.is_unsupported())
    }

    /// Whether a remote operation may or may not have taken effect.
    #[must_use]
    pub fn is_outcome_unknown(&self) -> bool {
        match self {
            Self::OutcomeUnknown(_) => true,
            Self::Registry(err) => err.is_outcome_unknown(),
            _ => false,
        }
    }

    /// The absent capability this error reports, if it reports one.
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
            Self::Registry(err) => err.backend_error(),
            _ => None,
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

impl From<RegistryError> for ServiceError {
    fn from(err: RegistryError) -> Self {
        Self::Registry(Box::new(err))
    }
}

impl From<ServiceError> for RegistryError {
    /// Carries the error into [`RegistryError::InvalidOperation`]. An absent
    /// capability keeps the stable `not configured: ` / `unsupported: ` text
    /// of [`BackendError`], so [`RegistryError::backend_error`] recovers it.
    fn from(err: ServiceError) -> Self {
        match err {
            ServiceError::Registry(inner) => *inner,
            other => match other.backend_error() {
                Some(backend) => RegistryError::InvalidOperation(backend.to_string()),
                None => RegistryError::InvalidOperation(other.to_string()),
            },
        }
    }
}

impl RegistryError {
    /// The absent capability this error reports, if it is one (an error
    /// converted from [`ServiceError::NotConfigured`] or
    /// [`ServiceError::Unsupported`]).
    #[must_use]
    pub fn backend_error(&self) -> Option<BackendError> {
        match self {
            RegistryError::InvalidOperation(message) => BackendError::parse_message(message),
            _ => None,
        }
    }

    /// Whether this error reports a capability that is not configured.
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        self.backend_error()
            .is_some_and(|backend| backend.is_not_configured())
    }

    /// Whether this error reports a capability this build does not support.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        self.backend_error()
            .is_some_and(|backend| backend.is_unsupported())
    }

    /// Whether this error reports a remote operation whose outcome is
    /// unknown (converted from [`ServiceError::OutcomeUnknown`], whose
    /// `outcome unknown: ` text it keeps).
    #[must_use]
    pub fn is_outcome_unknown(&self) -> bool {
        matches!(self, RegistryError::InvalidOperation(message) if message.starts_with(OUTCOME_UNKNOWN_PREFIX))
    }
}

const OUTCOME_UNKNOWN_PREFIX: &str = "outcome unknown: ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_capabilities_survive_the_registry_error_bridge() {
        let not_configured: RegistryError = ServiceError::not_configured("LDAP endpoint").into();
        assert!(not_configured.is_not_configured());
        assert!(!not_configured.is_unsupported());
        assert_eq!(
            not_configured.backend_error().map(|b| b.what().to_string()),
            Some("LDAP endpoint".to_string())
        );

        let unsupported: RegistryError =
            ServiceError::unsupported("PKCS#11 hardware module").into();
        assert!(unsupported.is_unsupported());

        let net: ServiceError = legalis_net::NetError::not_configured("SMTP relay").into();
        assert!(net.is_not_configured());
        let bridged: RegistryError = net.into();
        assert!(bridged.is_not_configured());

        let plain: RegistryError = ServiceError::Refused("bad password".into()).into();
        assert!(plain.backend_error().is_none());
        assert!(matches!(plain, RegistryError::InvalidOperation(m) if m.contains("bad password")));

        let backend: ServiceError = BackendError::unsupported("GPU").into();
        assert!(backend.is_unsupported());

        let unknown = ServiceError::OutcomeUnknown("kafka produce".into());
        assert!(unknown.is_outcome_unknown());
        let bridged: RegistryError = unknown.into();
        assert!(bridged.is_outcome_unknown());
        assert!(!bridged.is_not_configured());
        let back: ServiceError = bridged.into();
        assert!(back.is_outcome_unknown());

        let internal = ServiceError::Internal("thread".into());
        assert!(!internal.is_unsupported() && !internal.is_not_configured());
    }

    #[test]
    fn registry_errors_round_trip_unchanged() {
        let err: ServiceError = RegistryError::DuplicateId("a".into()).into();
        let back: RegistryError = err.into();
        assert!(matches!(back, RegistryError::DuplicateId(id) if id == "a"));
    }
}
