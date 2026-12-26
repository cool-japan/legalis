//! Constructors and predicates for [`ChainError`].
//!
//! `ChainError` keeps the four variants of 0.1.6. What needs a finer kind
//! travels inside an existing variant with a stable message prefix (the
//! messages of [`BackendError`]) and is recovered with the predicates here.

use legalis_core::backend::BackendError;

use super::types_19::{ChainError, TargetPlatform};

impl ChainError {
    /// Something the caller has to supply is missing (a verifying key, an
    /// endpoint, an address): a [`ChainError::GenerationError`] whose message
    /// starts with `not configured: `.
    #[must_use]
    pub fn not_configured(what: impl Into<String>) -> Self {
        BackendError::not_configured(what).into()
    }

    /// Something this crate cannot generate at all (for example a STARK
    /// verifier): a [`ChainError::GenerationError`] whose message starts with
    /// `unsupported: `.
    #[must_use]
    pub fn unsupported(what: impl Into<String>) -> Self {
        BackendError::unsupported(what).into()
    }

    /// Whether this error was made by [`ChainError::not_configured`].
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        self.backend().is_some_and(|e| e.is_not_configured())
    }

    /// Whether the request can never be satisfied by this build: an error of
    /// [`ChainError::unsupported`], [`ChainError::UnsupportedCondition`] or
    /// [`ChainError::UnsupportedEffect`].
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedCondition(_) | Self::UnsupportedEffect(_)
        ) || self.backend().is_some_and(|e| e.is_unsupported())
    }

    fn backend(&self) -> Option<BackendError> {
        match self {
            Self::GenerationError(message) => BackendError::parse_message(message),
            _ => None,
        }
    }

    /// The refusal of a condition that `target` has no check for.
    pub(crate) fn condition(variant: &str, target: &str, reason: &str) -> Self {
        Self::UnsupportedCondition(format!(
            "{variant} condition cannot be checked by a {target} contract: {reason}"
        ))
    }

    /// The refusal of a generator that has no template for `platform`.
    pub(crate) fn no_template(what: &str, platform: TargetPlatform) -> Self {
        Self::unsupported(format!("{what} for {platform:?}"))
    }
}

impl From<BackendError> for ChainError {
    fn from(error: BackendError) -> Self {
        Self::GenerationError(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_survive_the_message() {
        let missing = ChainError::not_configured("verifying key");
        assert!(missing.is_not_configured() && !missing.is_unsupported());
        let never = ChainError::unsupported("STARK verifier");
        assert!(never.is_unsupported() && !never.is_not_configured());
        let plain = ChainError::GenerationError("other".to_string());
        assert!(!plain.is_unsupported() && !plain.is_not_configured());
        assert!(ChainError::condition("Custom", "Move", "why").is_unsupported());
    }
}
