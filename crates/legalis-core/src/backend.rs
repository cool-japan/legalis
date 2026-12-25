//! One error convention for capabilities that are absent at run time.
//!
//! Some modules of this crate need something that is not always there: a
//! model file, an endpoint, credentials, an external binary, or a device
//! that a Pure Rust crate cannot drive (a hardware security module, a native
//! GPU driver, trusted-execution hardware). Such a module never pretends to
//! succeed. It returns a [`BackendError`]:
//!
//! * [`BackendError::NotConfigured`]: the capability exists in this build
//!   but has not been set up (no endpoint, no credentials, no model path).
//!   Configure it and the same call does the real work.
//! * [`BackendError::Unsupported`]: the capability cannot exist in this
//!   build (it needs native code or hardware, or a cargo feature that is
//!   off). A trait seam lets an application plug in its own implementation.
//!
//! Each module converts a `BackendError` into its own error type. For the
//! error types of 0.1.6 whose variants are fixed ([`ConditionError`],
//! [`EvaluationError`]) the conversion goes into their `Custom` variant with
//! the stable message of [`BackendError`]'s `Display`; [`BackendError::parse_message`]
//! recovers the kind from that message.
//!
//! # Example
//!
//! ```
//! use legalis_core::backend::BackendError;
//!
//! fn load_model(path: Option<&str>) -> Result<Vec<u8>, BackendError> {
//!     let path = path.ok_or_else(|| BackendError::not_configured("entailment model path"))?;
//!     Err(BackendError::unsupported(format!("model format of {path}")))
//! }
//!
//! let err = load_model(None).unwrap_err();
//! assert!(err.is_not_configured());
//! assert_eq!(err.what(), "entailment model path");
//! assert_eq!(err.to_string(), "not configured: entailment model path");
//! ```

use crate::{ConditionError, EvaluationError};

/// A capability that is absent at run time: not configured, or not
/// supported in this build.
#[derive(Debug, Clone, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum BackendError {
    /// The capability exists in this build but has not been configured.
    #[error("not configured: {what}")]
    NotConfigured {
        /// What is missing, e.g. `"oracle endpoint"` or `"model path"`.
        what: String,
    },
    /// The capability cannot be provided by this build (native code,
    /// hardware, or a cargo feature that is switched off).
    #[error("unsupported: {what}")]
    Unsupported {
        /// What is not supported, e.g. `"OpenCL device"`.
        what: String,
    },
}

const NOT_CONFIGURED_PREFIX: &str = "not configured: ";
const UNSUPPORTED_PREFIX: &str = "unsupported: ";

impl BackendError {
    /// Shorthand for [`BackendError::NotConfigured`].
    pub fn not_configured(what: impl Into<String>) -> Self {
        Self::NotConfigured { what: what.into() }
    }

    /// Shorthand for [`BackendError::Unsupported`].
    pub fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported { what: what.into() }
    }

    /// What is missing or unsupported.
    #[must_use]
    pub fn what(&self) -> &str {
        match self {
            Self::NotConfigured { what } | Self::Unsupported { what } => what,
        }
    }

    /// Whether this is [`BackendError::NotConfigured`].
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        matches!(self, Self::NotConfigured { .. })
    }

    /// Whether this is [`BackendError::Unsupported`].
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported { .. })
    }

    /// Recovers a `BackendError` from its `Display` text, as carried by the
    /// `Custom` variants of [`ConditionError`] and [`EvaluationError`].
    /// Returns `None` for any other message.
    #[must_use]
    pub fn parse_message(message: &str) -> Option<Self> {
        if let Some(what) = message.strip_prefix(NOT_CONFIGURED_PREFIX) {
            Some(Self::not_configured(what))
        } else {
            message
                .strip_prefix(UNSUPPORTED_PREFIX)
                .map(Self::unsupported)
        }
    }

    /// The `BackendError` carried by a legalis-crypto error, if it is one of
    /// "not configured" or "unsupported". Other crypto errors (malformed
    /// input, failed verification) are not absent capabilities and yield
    /// `None`.
    #[must_use]
    pub fn from_crypto(err: &legalis_crypto::CryptoError) -> Option<Self> {
        match err {
            legalis_crypto::CryptoError::NotConfigured { what } => {
                Some(Self::not_configured(what.to_string()))
            }
            legalis_crypto::CryptoError::Unsupported { what } => {
                Some(Self::unsupported(what.to_string()))
            }
            _ => None,
        }
    }

    /// The `BackendError` carried by a legalis-net error, if it reports a
    /// missing configuration. Transport failures are not absent
    /// capabilities and yield `None`.
    ///
    /// Needs feature `net`. A crate that uses legalis-net itself but not
    /// this crate's `net` feature gets the same mapping from
    /// `NetError::is_not_configured`: a [`Self::not_configured`] error if
    /// that is true, the crate's own network error otherwise.
    #[cfg(feature = "net")]
    #[must_use]
    pub fn from_net(err: &legalis_net::NetError) -> Option<Self> {
        match err {
            legalis_net::NetError::NotConfigured { what, .. } => {
                Some(Self::not_configured(what.clone()))
            }
            _ => None,
        }
    }
}

impl From<BackendError> for ConditionError {
    fn from(err: BackendError) -> Self {
        ConditionError::Custom {
            message: err.to_string(),
        }
    }
}

impl From<BackendError> for EvaluationError {
    fn from(err: BackendError) -> Self {
        EvaluationError::Custom {
            message: err.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_parse_round_trip() {
        for err in [
            BackendError::not_configured("oracle endpoint"),
            BackendError::unsupported("OpenCL device"),
        ] {
            let text = err.to_string();
            assert_eq!(BackendError::parse_message(&text), Some(err));
        }
        assert_eq!(BackendError::parse_message("something else"), None);
    }

    #[test]
    fn converts_into_fixed_error_types() {
        let c: ConditionError = BackendError::not_configured("model path").into();
        assert_eq!(
            c,
            ConditionError::Custom {
                message: "not configured: model path".to_string()
            }
        );
        let e: EvaluationError = BackendError::unsupported("GPU").into();
        match e {
            EvaluationError::Custom { message } => {
                assert_eq!(
                    BackendError::parse_message(&message),
                    Some(BackendError::unsupported("GPU"))
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn from_crypto_maps_only_absent_capabilities() {
        let nc = legalis_crypto::CryptoError::NotConfigured {
            what: "key store".into(),
        };
        assert_eq!(
            BackendError::from_crypto(&nc),
            Some(BackendError::not_configured("key store"))
        );
        let missing = legalis_crypto::CryptoError::KeyNotFound {
            key_id: "k1".to_string(),
        };
        assert_eq!(BackendError::from_crypto(&missing), None);
    }
}
