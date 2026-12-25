//! The error conventions of this crate for absent capabilities, failed
//! cryptography and failed network operations.
//!
//! [`AuditError`] is a 0.1.6 enum whose variants are fixed, so capabilities
//! that are absent at run time travel in an existing variant with the stable
//! message of [`legalis_core::backend::BackendError`]:
//!
//! * `"not configured: <what>"` - the capability exists in this build but has
//!   not been set up (no endpoint, no credentials, no key);
//! * `"unsupported: <what>"` - the capability cannot exist in this build (it
//!   needs hardware, native code or a cargo feature that is off).
//!
//! Integrations (delivery, notifications, SIEM, ticketing, anchoring) report
//! them as [`AuditError::ExportError`]; storage back ends as
//! [`AuditError::StorageError`] (see [`AuditError::storage_backend`]).
//! [`AuditError::backend_error`] recovers the kind from either, and
//! [`AuditError::is_not_configured`] / [`AuditError::is_unsupported`] are the
//! predicates to branch on.
//!
//! A message operation whose result is not known (the request may or may not
//! have been delivered) is reported with the prefix `"outcome unknown: "`
//! ([`AuditError::outcome_unknown`], [`AuditError::is_outcome_unknown`]); it
//! is never turned into a success and never retried automatically.

use crate::AuditError;
use legalis_core::backend::BackendError;

const OUTCOME_UNKNOWN_PREFIX: &str = "outcome unknown: ";
const LEGACY_HASH_PREFIX: &str = "legacy hash: ";

impl AuditError {
    /// An integration that is not configured (no endpoint, credentials or
    /// key), as [`AuditError::ExportError`] with the message
    /// `"not configured: <what>"`.
    pub fn not_configured(what: impl Into<String>) -> Self {
        BackendError::not_configured(what).into()
    }

    /// A capability this build cannot provide, as
    /// [`AuditError::ExportError`] with the message `"unsupported: <what>"`.
    pub fn unsupported(what: impl Into<String>) -> Self {
        BackendError::unsupported(what).into()
    }

    /// An absent capability of a storage back end, as
    /// [`AuditError::StorageError`] with the stable [`BackendError`] message.
    pub fn storage_backend(err: BackendError) -> Self {
        AuditError::StorageError(err.to_string())
    }

    /// A delivery whose outcome is unknown: the receiver may or may not have
    /// accepted it. Reported as [`AuditError::ExportError`] with the prefix
    /// `"outcome unknown: "`.
    pub fn outcome_unknown(what: impl std::fmt::Display) -> Self {
        AuditError::ExportError(format!("{OUTCOME_UNKNOWN_PREFIX}{what}"))
    }

    /// The text carried by the string variants, if this is one.
    fn message(&self) -> Option<&str> {
        match self {
            AuditError::InvalidRecord(m)
            | AuditError::StorageError(m)
            | AuditError::TamperDetected(m)
            | AuditError::ExportError(m)
            | AuditError::QueryError(m) => Some(m),
            _ => None,
        }
    }

    /// The absent capability this error reports, if it is one.
    #[must_use]
    pub fn backend_error(&self) -> Option<BackendError> {
        self.message().and_then(BackendError::parse_message)
    }

    /// Whether this error reports a capability that is not configured.
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        self.backend_error()
            .is_some_and(|e| BackendError::is_not_configured(&e))
    }

    /// Whether this error reports a capability this build cannot provide.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        self.backend_error()
            .is_some_and(|e| BackendError::is_unsupported(&e))
    }

    /// Whether this error reports an operation whose outcome is unknown.
    #[must_use]
    pub fn is_outcome_unknown(&self) -> bool {
        matches!(self, AuditError::ExportError(m) if m.starts_with(OUTCOME_UNKNOWN_PREFIX))
    }

    /// A record whose hash was written by 0.1.6 (the 64-bit polynomial
    /// hash), as [`AuditError::InvalidRecord`] with the prefix
    /// `"legacy hash: "`.
    pub(crate) fn legacy_hash(what: impl std::fmt::Display) -> Self {
        AuditError::InvalidRecord(format!("{LEGACY_HASH_PREFIX}{what}"))
    }

    /// Whether this error reports a record that carries a 0.1.6 legacy hash
    /// (not tamper-evident). Such a chain can be checked read-only with
    /// [`crate::AuditTrail::verify_integrity_legacy_v016`] and re-sealed with
    /// [`crate::chain::migrate_chain`].
    #[must_use]
    pub fn is_legacy_hash(&self) -> bool {
        matches!(self, AuditError::InvalidRecord(m) if m.starts_with(LEGACY_HASH_PREFIX))
    }
}

impl From<BackendError> for AuditError {
    fn from(err: BackendError) -> Self {
        AuditError::ExportError(err.to_string())
    }
}

impl From<legalis_crypto::CryptoError> for AuditError {
    fn from(err: legalis_crypto::CryptoError) -> Self {
        use legalis_crypto::CryptoError as C;
        if let Some(backend) = BackendError::from_crypto(&err) {
            return backend.into();
        }
        match err {
            C::VerificationFailed { .. } | C::ChainBroken { .. } => {
                AuditError::TamperDetected(err.to_string())
            }
            other => AuditError::InvalidRecord(format!("cryptography: {other}")),
        }
    }
}

#[cfg(feature = "net")]
impl From<legalis_net::NetError> for AuditError {
    fn from(err: legalis_net::NetError) -> Self {
        if let legalis_net::NetError::NotConfigured { what, .. } = &err {
            return BackendError::not_configured(what.clone()).into();
        }
        AuditError::ExportError(format!("network: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_capabilities_round_trip_through_audit_error() {
        let e = AuditError::not_configured("SMTP relay");
        assert!(matches!(e, AuditError::ExportError(_)));
        assert!(e.is_not_configured());
        assert!(!e.is_unsupported());
        assert_eq!(e.to_string(), "Export error: not configured: SMTP relay");
        assert_eq!(
            e.backend_error(),
            Some(BackendError::not_configured("SMTP relay"))
        );

        let s = AuditError::storage_backend(BackendError::unsupported("hardware module"));
        assert!(matches!(s, AuditError::StorageError(_)));
        assert!(s.is_unsupported());

        let o = AuditError::outcome_unknown("kafka produce");
        assert!(o.is_outcome_unknown());
        assert!(!o.is_not_configured());

        assert!(!AuditError::StorageError("disk full".into()).is_not_configured());
        assert!(AuditError::legacy_hash("record 1").is_legacy_hash());
    }

    #[test]
    fn crypto_errors_map_to_tamper_or_backend() {
        let nc = legalis_crypto::CryptoError::NotConfigured {
            what: "signing key".into(),
        };
        assert!(AuditError::from(nc).is_not_configured());
        let broken = legalis_crypto::CryptoError::ChainBroken {
            index: 3,
            reason: "digest mismatch".into(),
        };
        assert!(matches!(
            AuditError::from(broken),
            AuditError::TamperDetected(_)
        ));
    }
}
