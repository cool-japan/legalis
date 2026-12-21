//! Syslog-specific failures, carried in [`NetError::Syslog`].

use crate::error::NetError;

/// A syslog message that cannot be sent as built.
///
/// Transport failures and timeouts are reported as
/// [`NetError::Transport`] and [`NetError::Timeout`].
///
/// ```
/// use legalis_net::NetError;
/// use legalis_net::syslog::{SdElement, SyslogError};
///
/// let err = SdElement::new("has space").err().ok_or("must be refused")?;
/// assert!(matches!(
///     &err,
///     NetError::Syslog(e) if matches!(**e, SyslogError::InvalidField { field: "SD-ID", .. })
/// ));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SyslogError {
    /// A header field or structured-data name violates RFC 5424 (wrong
    /// characters or too long).
    #[error("invalid syslog {field}: {reason}")]
    #[non_exhaustive]
    InvalidField {
        /// The field, e.g. `"APP-NAME"`.
        field: &'static str,
        /// What is wrong with it.
        reason: String,
    },

    /// The formatted message is larger than the transport allows; it was
    /// not sent (and not truncated).
    #[error("syslog message of {size} bytes exceeds the transport limit of {limit} bytes")]
    #[non_exhaustive]
    MessageTooLarge {
        /// The message size in bytes.
        size: u64,
        /// The limit in bytes.
        limit: u64,
    },
}

impl From<SyslogError> for NetError {
    fn from(err: SyslogError) -> Self {
        NetError::Syslog(Box::new(err))
    }
}
