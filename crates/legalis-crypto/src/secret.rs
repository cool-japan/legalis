//! Zeroising containers for secret bytes.
//!
//! [`SecretBytes`] holds variable-length secret material (derived key
//! material, password-derived keys). Its memory is overwritten with zeros
//! when it is dropped, its `Debug` output is redacted, and it compares in
//! constant time.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::secret::SecretBytes;
//!
//! let s = SecretBytes::from_vec(vec![1, 2, 3]);
//! assert_eq!(s.len(), 3);
//! assert_eq!(format!("{s:?}"), "SecretBytes(3 bytes, redacted)");
//! assert_eq!(s.expose(), &[1, 2, 3]);
//! ```

use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Variable-length secret bytes, zeroised on drop.
///
/// The bytes are reachable only through [`SecretBytes::expose`], which makes
/// every read of secret material visible in review.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SecretBytes {
    bytes: Vec<u8>,
}

impl SecretBytes {
    /// Takes ownership of `bytes` as a secret.
    #[must_use]
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// Copies `bytes` into a new secret.
    #[must_use]
    pub fn from_slice(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.to_vec(),
        }
    }

    /// A secret of `len` zero bytes, to be filled in place.
    #[must_use]
    pub(crate) fn zeroed(len: usize) -> Self {
        Self {
            bytes: vec![0u8; len],
        }
    }

    /// Mutable access for in-place derivation.
    pub(crate) fn expose_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    /// Borrows the secret bytes. Do not log or persist the result.
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.bytes
    }

    /// Length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// `true` when the secret is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

impl std::fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretBytes({} bytes, redacted)", self.bytes.len())
    }
}

impl PartialEq for SecretBytes {
    /// Constant-time in the content; the length is not secret.
    fn eq(&self, other: &Self) -> bool {
        self.bytes.ct_eq(&other.bytes).into()
    }
}

impl Eq for SecretBytes {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_is_redacted() {
        let s = SecretBytes::from_slice(b"hunter2");
        let shown = format!("{s:?}");
        assert!(!shown.contains("hunter2"));
        assert!(!shown.contains("104")); // 'h'
    }

    #[test]
    fn equality_compares_content() {
        assert_eq!(
            SecretBytes::from_slice(b"ab"),
            SecretBytes::from_slice(b"ab")
        );
        assert_ne!(
            SecretBytes::from_slice(b"ab"),
            SecretBytes::from_slice(b"ac")
        );
        assert_ne!(
            SecretBytes::from_slice(b"ab"),
            SecretBytes::from_slice(b"abc")
        );
    }
}
