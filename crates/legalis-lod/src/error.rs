//! Constructors and predicates of [`LodError`] for the conditions a caller
//! has to tell apart from bad input.
//!
//! `LodError` is an exhaustive enum of 0.1.6, so it gets no new variant in a
//! patch release. A capability that has no credential, endpoint or model
//! configured is reported as [`LodError::MissingMetadata`] and one that this
//! build cannot perform as [`LodError::SerializationError`], as are requests
//! whose outcome is unknown or not final yet; each has a fixed prefix that
//! the predicates recognise.

use crate::types::LodError;
use legalis_core::backend::BackendError;

const NOT_CONFIGURED: &str = "not configured: ";
const UNSUPPORTED: &str = "unsupported: ";
const OUTCOME_UNKNOWN: &str = "outcome unknown: ";
const PENDING: &str = "pending: ";

impl LodError {
    /// Something the caller has to supply at run time is absent; `what`
    /// names it.
    #[must_use]
    pub fn not_configured(what: impl std::fmt::Display) -> Self {
        Self::MissingMetadata(format!("{NOT_CONFIGURED}{what}"))
    }

    /// This build cannot do what was asked; `what` names it.
    #[must_use]
    pub fn unsupported(what: impl std::fmt::Display) -> Self {
        Self::SerializationError(format!("{UNSUPPORTED}{what}"))
    }

    /// A request may or may not have been carried out; `what` says which.
    #[must_use]
    pub fn outcome_unknown(what: impl std::fmt::Display) -> Self {
        Self::SerializationError(format!("{OUTCOME_UNKNOWN}{what}"))
    }

    /// Something is not final yet; asking again later may succeed.
    #[must_use]
    pub fn pending(what: impl std::fmt::Display) -> Self {
        Self::SerializationError(format!("{PENDING}{what}"))
    }

    /// Whether this is an error of [`LodError::outcome_unknown`].
    #[must_use]
    pub fn is_outcome_unknown(&self) -> bool {
        matches!(self, Self::SerializationError(text) if text.starts_with(OUTCOME_UNKNOWN))
    }

    /// Whether this is an error of [`LodError::pending`].
    #[must_use]
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::SerializationError(text) if text.starts_with(PENDING))
    }

    /// Whether this is an error of [`LodError::not_configured`].
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        matches!(self, Self::MissingMetadata(text) if text.starts_with(NOT_CONFIGURED))
    }

    /// Whether this is an error of [`LodError::unsupported`].
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::SerializationError(text) if text.starts_with(UNSUPPORTED))
    }
}

impl From<BackendError> for LodError {
    fn from(error: BackendError) -> Self {
        let what = error.what().to_string();
        if error.is_not_configured() {
            Self::not_configured(what)
        } else if error.is_unsupported() {
            Self::unsupported(what)
        } else {
            Self::SerializationError(error.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicates_tell_the_conditions_apart() {
        let missing = LodError::not_configured("an IPFS node");
        assert!(missing.is_not_configured() && !missing.is_unsupported());
        assert!(missing.to_string().contains("an IPFS node"));
        let cannot = LodError::unsupported("SERVICE");
        assert!(cannot.is_unsupported() && !cannot.is_not_configured());
        let unknown = LodError::outcome_unknown("sent");
        assert!(unknown.is_outcome_unknown() && !unknown.is_pending() && !unknown.is_unsupported());
        let pending = LodError::pending("not mined");
        assert!(pending.is_pending() && !pending.is_outcome_unknown());
        let plain = LodError::SerializationError("x".to_string());
        assert!(!plain.is_unsupported() && !plain.is_not_configured());
        let from_core = LodError::from(BackendError::not_configured("a model"));
        assert!(from_core.is_not_configured());
    }
}
