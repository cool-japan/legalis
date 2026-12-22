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
/// ML-KEM-1024 encapsulation key length (FIPS 203, Table 3).
pub(crate) const MLKEM1024_PUBLIC_LEN: usize = 1568;
/// ML-KEM-1024 ciphertext length (FIPS 203, Table 3).
pub(crate) const MLKEM1024_CIPHERTEXT_LEN: usize = 1568;
/// ML-KEM seed `d || z` length (FIPS 203, Algorithm 19).
pub(crate) const MLKEM_SEED_LEN: usize = 64;

/// The ML-KEM parameter set of an algorithm's post-quantum component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MlKemLevel {
    /// ML-KEM-768, NIST category 3.
    L768,
    /// ML-KEM-1024, NIST category 5.
    L1024,
}

impl MlKemLevel {
    /// Encapsulation key length.
    pub(crate) const fn public_len(self) -> usize {
        match self {
            MlKemLevel::L768 => MLKEM768_PUBLIC_LEN,
            MlKemLevel::L1024 => MLKEM1024_PUBLIC_LEN,
        }
    }

    /// Ciphertext length.
    pub(crate) const fn ciphertext_len(self) -> usize {
        match self {
            MlKemLevel::L768 => MLKEM768_CIPHERTEXT_LEN,
            MlKemLevel::L1024 => MLKEM1024_CIPHERTEXT_LEN,
        }
    }

    /// The parameter-set name used in error messages.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            MlKemLevel::L768 => "ML-KEM-768",
            MlKemLevel::L1024 => "ML-KEM-1024",
        }
    }
}

/// The key-encapsulation algorithms of the [`crate::kem`] module.
///
/// | Algorithm | Id | Public key | Secret | Ciphertext | Post-quantum |
/// |---|---|---|---|---|---|
/// | X25519 (RFC 7748) | `0x01` | 32 | 32 | 32 | no |
/// | ML-KEM-768 (FIPS 203) | `0x02` | 1184 | 64 (seed `d‖z`) | 1088 | yes |
/// | X25519 + ML-KEM-768 hybrid (default) | `0x03` | 1216 | 96 | 1120 | yes |
/// | ML-KEM-1024 (FIPS 203) | `0x04` | 1568 | 64 (seed `d‖z`) | 1568 | yes |
/// | X25519 + ML-KEM-1024 hybrid | `0x05` | 1600 | 96 | 1600 | yes |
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
/// **ML-KEM-1024 by explicit choice.** For CNSA 2.0 or another category-5
/// policy, ML-KEM-1024 alone (`0x04`) and the X25519 + ML-KEM-1024 hybrid
/// (`0x05`) use the same encodings and the same combiner (which binds the
/// algorithm name); only the algorithm byte and the lengths differ. The
/// default does not change.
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
    /// ML-KEM-1024, FIPS 203, NIST category 5. Post-quantum only.
    #[serde(rename = "ml-kem-1024")]
    MlKem1024,
    /// X25519 and ML-KEM-1024 combined.
    #[serde(rename = "x25519+ml-kem-1024")]
    X25519MlKem1024,
}

impl KemAlgorithm {
    /// Every algorithm, in a stable order.
    pub const ALL: [KemAlgorithm; 5] = [
        KemAlgorithm::X25519,
        KemAlgorithm::MlKem768,
        KemAlgorithm::X25519MlKem768,
        KemAlgorithm::MlKem1024,
        KemAlgorithm::X25519MlKem1024,
    ];

    /// The identifying byte in encoded keys and sealed boxes.
    #[must_use]
    pub const fn id(self) -> u8 {
        match self {
            KemAlgorithm::X25519 => 0x01,
            KemAlgorithm::MlKem768 => 0x02,
            KemAlgorithm::X25519MlKem768 => 0x03,
            KemAlgorithm::MlKem1024 => 0x04,
            KemAlgorithm::X25519MlKem1024 => 0x05,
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
            KemAlgorithm::MlKem1024 => "ml-kem-1024",
            KemAlgorithm::X25519MlKem1024 => "x25519+ml-kem-1024",
        }
    }

    /// Length of the raw public key material.
    #[must_use]
    pub const fn public_key_len(self) -> usize {
        let x = if self.has_x25519() { X25519_LEN } else { 0 };
        match self.mlkem_level() {
            Some(level) => x + level.public_len(),
            None => x,
        }
    }

    /// Length of the raw secret material.
    #[must_use]
    pub const fn secret_len(self) -> usize {
        let x = if self.has_x25519() { X25519_LEN } else { 0 };
        match self.mlkem_level() {
            Some(_) => x + MLKEM_SEED_LEN,
            None => x,
        }
    }

    /// Length of the KEM ciphertext.
    #[must_use]
    pub const fn ciphertext_len(self) -> usize {
        let x = if self.has_x25519() { X25519_LEN } else { 0 };
        match self.mlkem_level() {
            Some(level) => x + level.ciphertext_len(),
            None => x,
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
        matches!(
            self,
            KemAlgorithm::X25519MlKem768 | KemAlgorithm::X25519MlKem1024
        )
    }

    pub(crate) const fn has_x25519(self) -> bool {
        matches!(
            self,
            KemAlgorithm::X25519 | KemAlgorithm::X25519MlKem768 | KemAlgorithm::X25519MlKem1024
        )
    }

    /// The ML-KEM parameter set of the post-quantum component, if any.
    pub(crate) const fn mlkem_level(self) -> Option<MlKemLevel> {
        match self {
            KemAlgorithm::X25519 => None,
            KemAlgorithm::MlKem768 | KemAlgorithm::X25519MlKem768 => Some(MlKemLevel::L768),
            KemAlgorithm::MlKem1024 | KemAlgorithm::X25519MlKem1024 => Some(MlKemLevel::L1024),
        }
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
