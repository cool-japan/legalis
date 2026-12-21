//! Errors of the object-storage facade.

use crate::error::NetError;

/// Why an object-storage operation failed (carried by [`NetError::Blob`]).
///
/// Transport failures, timeouts and size-limit violations of the requests
/// this crate sends itself stay the generic [`NetError`] variants. Messages
/// from the backend libraries are shortened and scrubbed of signatures and
/// tokens; no variant carries a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BlobError {
    /// The object does not exist.
    #[error("object {key:?} not found")]
    #[non_exhaustive]
    NotFound {
        /// The key.
        key: String,
    },

    /// A conditional put found the object already there.
    #[error("object {key:?} already exists")]
    #[non_exhaustive]
    AlreadyExists {
        /// The key.
        key: String,
    },

    /// The store refused the credentials or the signature (HTTP 401/403).
    #[error("{backend}: access denied: {reason}")]
    #[non_exhaustive]
    AccessDenied {
        /// The backend (`s3`, `azure`, `gcs`).
        backend: &'static str,
        /// The store's error code or message.
        reason: String,
    },

    /// The backend cannot do this operation; nothing was sent.
    #[error("{backend} does not support {operation}")]
    #[non_exhaustive]
    Unsupported {
        /// The backend.
        backend: &'static str,
        /// The operation.
        operation: &'static str,
    },

    /// The key is empty or too long; nothing was sent.
    #[error("invalid object key: {reason}")]
    #[non_exhaustive]
    InvalidKey {
        /// What was wrong.
        reason: String,
    },

    /// A response did not have the expected shape (missing
    /// `Content-Length`, bad `Content-Range`, ...).
    #[error("invalid object-store response: {reason}")]
    #[non_exhaustive]
    InvalidResponse {
        /// What was wrong.
        reason: String,
    },

    /// The backend library reported another failure.
    #[error("{backend}: {reason}")]
    #[non_exhaustive]
    Backend {
        /// The backend.
        backend: &'static str,
        /// The scrubbed message.
        reason: String,
    },
}

impl From<BlobError> for NetError {
    fn from(error: BlobError) -> Self {
        NetError::Blob(Box::new(error))
    }
}

/// Shorten a backend message and cut it at anything that looks like a
/// credential.
#[cfg_attr(
    not(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs")),
    allow(dead_code)
)]
pub(crate) fn scrub(message: &str) -> String {
    const MARKERS: &[&str] = &[
        "Signature=",
        "signature=",
        "X-Amz-Signature",
        "x-amz-security-token",
        "X-Amz-Security-Token",
        "Bearer ",
        "SharedKey ",
        "access_token",
        "sig=",
        "AccountKey=",
    ];
    let cut = MARKERS
        .iter()
        .filter_map(|m| message.find(m))
        .min()
        .unwrap_or(message.len());
    let mut text: String = message[..cut].chars().take(300).collect();
    if cut < message.len() || text.len() < message[..cut].len() {
        text.push_str(" [...]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::scrub;

    #[test]
    fn scrubbing_cuts_at_credentials() {
        assert_eq!(scrub("plain"), "plain");
        let shown = scrub("HTTP PUT failed: Authorization: AWS4 Credential=x, Signature=abcdef");
        assert!(!shown.contains("abcdef"), "{shown}");
        assert!(scrub(&"x".repeat(1000)).len() < 320);
    }
}
