//! Key-encapsulation algorithm identifiers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{CryptoError, Result};

/// X25519 public key / ciphertext / scalar length.
pub(crate) const X25519_LEN: usize = 32;
/// ML-KEM-768 encapsulation key length (FIPS 203, Table 3).
pub(crate) const MLKEM768_PUBLIC_LEN: usize = 1184;
/// ML-KEM-768 ciphertext length (FIPS 203, Table 3).
pub(crate) const MLKEM768_CIPHERTEXT_LEN: usize = 1088;
/// ML-KEM seed `d || z` length (FIPS 203, Algorithm 19).
pub(crate) const MLKEM_SEED_LEN: usize = 64;

/// The key-encapsulation algorithms of the [`crate::kem`] module.
///
/// | Algorithm | Id | Public key | Secret | Ciphertext | Post-quantum |
/// |---|---|---|---|---|---|
/// | X25519 (RFC 7748) | `0x01` | 32 | 32 | 32 | no |
/// | ML-KEM-768 (FIPS 203) | `0x02` | 1184 | 64 (seed `d‖z`) | 1088 | yes |
/// | X25519 + ML-KEM-768 hybrid (default) | `0x03` | 1216 | 96 | 1120 | yes |
///
/// **Default: the hybrid.** The shared secret is derived from both
/// component secrets (see [`crate::kem`] for the combiner), so it stays
/// secret while either X25519 or ML-KEM-768 is unbroken. X25519 alone is
/// available by explicit choice; ML-KEM-768 alone for deployments that
/// have retired classical algorithms.
///
/// **Why ML-KEM-768.** NIST security category 3, matching ML-DSA-65 in
/// [`crate::sign`]; it is also the parameter set of the deployed
/// X25519MLKEM768 TLS hybrid. ML-KEM-512 (category 1) leaves too little
/// margin for data that must stay confidential for decades.
///
/// # Example
///
/// ```
/// use legalis_crypto::kem::KemAlgorithm;
///
/// assert_eq!(KemAlgorithm::default(), KemAlgorithm::X25519MlKem768);
/// assert_eq!(KemAlgorithm::MlKem768.ciphertext_len(), 1088);
/// assert_eq!("x25519".parse::<KemAlgorithm>()?, KemAlgorithm::X25519);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[non_exhaustive]
pub enum KemAlgorithm {
    /// X25519 Diffie-Hellman with an ephemeral sender key. Classical only.
    #[serde(rename = "x25519")]
    X25519,
    /// ML-KEM-768, FIPS 203. Post-quantum only.
    #[serde(rename = "ml-kem-768")]
    MlKem768,
    /// X25519 and ML-KEM-768 combined; the default.
    #[default]
    #[serde(rename = "x25519+ml-kem-768")]
    X25519MlKem768,
}

impl KemAlgorithm {
    /// Every algorithm, in a stable order.
    pub const ALL: [KemAlgorithm; 3] = [
        KemAlgorithm::X25519,
        KemAlgorithm::MlKem768,
        KemAlgorithm::X25519MlKem768,
    ];

    /// The identifying byte in encoded keys and sealed boxes.
    #[must_use]
    pub const fn id(self) -> u8 {
        match self {
            KemAlgorithm::X25519 => 0x01,
            KemAlgorithm::MlKem768 => 0x02,
            KemAlgorithm::X25519MlKem768 => 0x03,
        }
    }

    /// Looks an algorithm up by its identifying byte.
    ///
    /// # Errors
    ///
    /// [`CryptoError::UnsupportedAlgorithm`] for an unknown byte.
    pub fn from_id(id: u8) -> Result<Self> {
        KemAlgorithm::ALL
            .into_iter()
            .find(|a| a.id() == id)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: format!("KEM algorithm id 0x{id:02x}").into(),
            })
    }

    /// The stable lowercase name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            KemAlgorithm::X25519 => "x25519",
            KemAlgorithm::MlKem768 => "ml-kem-768",
            KemAlgorithm::X25519MlKem768 => "x25519+ml-kem-768",
        }
    }

    /// Length of the raw public key material.
    #[must_use]
    pub const fn public_key_len(self) -> usize {
        match self {
            KemAlgorithm::X25519 => X25519_LEN,
            KemAlgorithm::MlKem768 => MLKEM768_PUBLIC_LEN,
            KemAlgorithm::X25519MlKem768 => X25519_LEN + MLKEM768_PUBLIC_LEN,
        }
    }

    /// Length of the raw secret material.
    #[must_use]
    pub const fn secret_len(self) -> usize {
        match self {
            KemAlgorithm::X25519 => X25519_LEN,
            KemAlgorithm::MlKem768 => MLKEM_SEED_LEN,
            KemAlgorithm::X25519MlKem768 => X25519_LEN + MLKEM_SEED_LEN,
        }
    }

    /// Length of the KEM ciphertext.
    #[must_use]
    pub const fn ciphertext_len(self) -> usize {
        match self {
            KemAlgorithm::X25519 => X25519_LEN,
            KemAlgorithm::MlKem768 => MLKEM768_CIPHERTEXT_LEN,
            KemAlgorithm::X25519MlKem768 => X25519_LEN + MLKEM768_CIPHERTEXT_LEN,
        }
    }

    /// `true` when the algorithm resists a quantum adversary.
    #[must_use]
    pub const fn is_post_quantum(self) -> bool {
        !matches!(self, KemAlgorithm::X25519)
    }

    /// `true` for the classical + post-quantum hybrid.
    #[must_use]
    pub const fn is_hybrid(self) -> bool {
        matches!(self, KemAlgorithm::X25519MlKem768)
    }

    pub(crate) const fn has_x25519(self) -> bool {
        matches!(self, KemAlgorithm::X25519 | KemAlgorithm::X25519MlKem768)
    }

    pub(crate) const fn has_mlkem(self) -> bool {
        matches!(self, KemAlgorithm::MlKem768 | KemAlgorithm::X25519MlKem768)
    }
}

impl fmt::Display for KemAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for KemAlgorithm {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        KemAlgorithm::ALL
            .into_iter()
            .find(|a| a.name() == s)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: s.to_owned().into(),
            })
    }
}
