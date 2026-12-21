//! AEAD algorithm identifiers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{CryptoError, Result};

/// The AEAD algorithms an [`super::Envelope`] can carry.
///
/// | Algorithm | Envelope id | Key | Nonce | Tag | Max plaintext |
/// |---|---|---|---|---|---|
/// | XChaCha20-Poly1305 (default) | `0x01` | 32 | 24 | 16 | 2^38 − 64 bytes |
/// | AES-256-GCM | `0x02` | 32 | 12 | 16 | 2^36 − 32 bytes |
///
/// **Choosing.** XChaCha20-Poly1305 is the default: its 192-bit random
/// nonces make nonce reuse negligible at any realistic number of messages
/// per key. AES-256-GCM is offered for interoperability only. With random
/// 96-bit nonces, NIST SP 800-38D §8.3 limits one key to 2^32 encryptions;
/// this crate enforces the per-message size limit but cannot count
/// encryptions across processes, so rotate AES-256-GCM keys (see
/// [`super::KeyRing`]) well before that bound.
///
/// # Example
///
/// ```
/// use legalis_crypto::aead::AeadAlgorithm;
///
/// assert_eq!(AeadAlgorithm::default(), AeadAlgorithm::XChaCha20Poly1305);
/// assert_eq!(AeadAlgorithm::Aes256Gcm.nonce_len(), 12);
/// assert_eq!("aes-256-gcm".parse::<AeadAlgorithm>()?, AeadAlgorithm::Aes256Gcm);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[non_exhaustive]
pub enum AeadAlgorithm {
    /// XChaCha20-Poly1305 (draft-irtf-cfrg-xchacha), 24-byte nonces.
    #[default]
    #[serde(rename = "xchacha20-poly1305")]
    XChaCha20Poly1305,
    /// AES-256-GCM (NIST SP 800-38D), 12-byte nonces.
    #[serde(rename = "aes-256-gcm")]
    Aes256Gcm,
}

/// Every AEAD algorithm uses 32-byte keys.
pub const KEY_LEN: usize = 32;
/// Every AEAD algorithm here appends a 16-byte tag.
pub const TAG_LEN: usize = 16;

impl AeadAlgorithm {
    /// Every algorithm, in a stable order.
    pub const ALL: [AeadAlgorithm; 2] =
        [AeadAlgorithm::XChaCha20Poly1305, AeadAlgorithm::Aes256Gcm];

    /// The byte that identifies the algorithm inside an envelope.
    #[must_use]
    pub const fn id(self) -> u8 {
        match self {
            AeadAlgorithm::XChaCha20Poly1305 => 0x01,
            AeadAlgorithm::Aes256Gcm => 0x02,
        }
    }

    /// Looks an algorithm up by its envelope byte.
    ///
    /// # Errors
    ///
    /// [`CryptoError::UnsupportedAlgorithm`] for an unknown byte.
    pub fn from_id(id: u8) -> Result<Self> {
        AeadAlgorithm::ALL
            .into_iter()
            .find(|a| a.id() == id)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: format!("AEAD id 0x{id:02x}").into(),
            })
    }

    /// The stable lowercase name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            AeadAlgorithm::XChaCha20Poly1305 => "xchacha20-poly1305",
            AeadAlgorithm::Aes256Gcm => "aes-256-gcm",
        }
    }

    /// Nonce length in bytes.
    #[must_use]
    pub const fn nonce_len(self) -> usize {
        match self {
            AeadAlgorithm::XChaCha20Poly1305 => 24,
            AeadAlgorithm::Aes256Gcm => 12,
        }
    }

    /// Largest plaintext accepted in one message, in bytes.
    #[must_use]
    pub const fn max_plaintext_len(self) -> u64 {
        match self {
            AeadAlgorithm::XChaCha20Poly1305 => (1 << 38) - 64,
            AeadAlgorithm::Aes256Gcm => (1 << 36) - 32,
        }
    }
}

impl fmt::Display for AeadAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for AeadAlgorithm {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        AeadAlgorithm::ALL
            .into_iter()
            .find(|a| a.name() == s)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: s.to_owned().into(),
            })
    }
}
