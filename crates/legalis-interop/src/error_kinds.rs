//! What an [`InteropError`] means, beyond its variant.
//!
//! The variants of [`InteropError`] are those of 0.1.6. Conditions that came
//! later are carried inside them and are asked for with predicates:
//!
//! * A capability that is absent at run time
//!   ([`BackendError`]: not configured, or not supported by this build) and
//!   an error of the network layer travel as the source of
//!   [`InteropError::IoError`], so nothing of them is lost.
//! * A field that the target format requires and the input does not have is
//!   an [`InteropError::ValidationError`] made by
//!   [`InteropError::missing_field`].
//!
//! ```
//! use legalis_core::backend::BackendError;
//! use legalis_interop::InteropError;
//!
//! let error = InteropError::from(BackendError::not_configured("webhook endpoint"));
//! assert!(error.is_not_configured());
//! assert_eq!(error.to_string(), "IO error: not configured: webhook endpoint");
//!
//! let error = InteropError::missing_field("reporting entity LEI");
//! assert_eq!(error.missing_field_name(), Some("reporting entity LEI"));
//! ```

use crate::InteropError;
use legalis_core::backend::BackendError;
use std::io;

const MISSING_FIELD: &str = "missing required field: ";

impl From<BackendError> for InteropError {
    fn from(error: BackendError) -> Self {
        let kind = if error.is_unsupported() {
            io::ErrorKind::Unsupported
        } else {
            io::ErrorKind::Other
        };
        Self::IoError(io::Error::new(kind, error))
    }
}

#[cfg(feature = "net")]
impl From<legalis_net::NetError> for InteropError {
    fn from(error: legalis_net::NetError) -> Self {
        match &error {
            legalis_net::NetError::NotConfigured { what, .. } => {
                BackendError::not_configured(what.clone()).into()
            }
            _ => Self::IoError(io::Error::other(error)),
        }
    }
}

impl InteropError {
    /// The target format requires `field`, and the input does not have it.
    /// Exporters return this instead of inventing a value.
    pub fn missing_field(field: impl std::fmt::Display) -> Self {
        Self::ValidationError(format!("{MISSING_FIELD}{field}"))
    }

    /// The field named by [`Self::missing_field`].
    #[must_use]
    pub fn missing_field_name(&self) -> Option<&str> {
        match self {
            Self::ValidationError(message) => message.strip_prefix(MISSING_FIELD),
            _ => None,
        }
    }

    /// The absent capability behind this error, if that is what it reports.
    #[must_use]
    pub fn backend_error(&self) -> Option<&BackendError> {
        self.io_source()
    }

    /// Whether something has to be configured first (an endpoint, a
    /// credential, a file); the same call works once it is.
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        self.backend_error()
            .is_some_and(BackendError::is_not_configured)
    }

    /// Whether this build cannot do what was asked (a cargo feature is off,
    /// or native code would be needed).
    #[must_use]
    pub fn is_unsupported_by_build(&self) -> bool {
        self.backend_error()
            .is_some_and(BackendError::is_unsupported)
    }

    /// The error of the network layer behind this error.
    #[cfg(feature = "net")]
    #[must_use]
    pub fn net_error(&self) -> Option<&legalis_net::NetError> {
        self.io_source()
    }

    /// Whether the request may have been carried out although no answer
    /// says so. Such a request is neither delivered nor failed; it may be
    /// repeated only if the receiver recognises the repetition.
    #[must_use]
    pub fn is_outcome_unknown(&self) -> bool {
        #[cfg(feature = "net")]
        {
            self.net_error()
                .is_some_and(legalis_net::NetError::is_outcome_unknown)
        }
        #[cfg(not(feature = "net"))]
        {
            false
        }
    }

    fn io_source<E: std::error::Error + 'static>(&self) -> Option<&E> {
        match self {
            Self::IoError(error) => error.get_ref()?.downcast_ref(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_capabilities_keep_their_type() {
        let absent = BackendError::not_configured("model path");
        let error = InteropError::from(absent.clone());
        assert_eq!(error.backend_error(), Some(&absent));
        assert!(error.is_not_configured() && !error.is_unsupported_by_build());
        let error = InteropError::from(BackendError::unsupported("GPU"));
        assert!(error.is_unsupported_by_build() && !error.is_not_configured());
        let plain = InteropError::from(io::Error::from(io::ErrorKind::NotFound));
        assert!(plain.backend_error().is_none());
        assert!(!plain.is_outcome_unknown());
        assert!(
            InteropError::ParseError("x".into())
                .backend_error()
                .is_none()
        );
        assert!(
            InteropError::ValidationError("other".into())
                .missing_field_name()
                .is_none()
        );
    }

    #[cfg(feature = "net")]
    #[test]
    fn network_errors_keep_their_meaning() {
        let error = InteropError::from(legalis_net::NetError::not_configured("endpoint"));
        assert!(error.is_not_configured());
        let too_short = legalis_net::webhook::WebhookSecret::new(b"short".to_vec());
        let error = too_short.map(|_| ()).map_err(InteropError::from);
        let error = error.expect_err("a short secret is refused");
        assert!(error.net_error().is_some());
        assert!(!error.is_not_configured() && !error.is_outcome_unknown());
    }
}
