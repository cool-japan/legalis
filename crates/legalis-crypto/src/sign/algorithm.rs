//! Signature algorithm identifiers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{CryptoError, Result};

/// Ed25519 public key length.
pub(crate) const ED25519_PUBLIC_LEN: usize = 32;
/// Ed25519 seed (secret key) length.
pub(crate) const ED25519_SEED_LEN: usize = 32;
/// Ed25519 signature length.
pub(crate) const ED25519_SIG_LEN: usize = 64;
/// ML-DSA-65 public key length (FIPS 204, Table 2).
pub(crate) const MLDSA65_PUBLIC_LEN: usize = 1952;
/// ML-DSA-65 signature length (FIPS 204, Table 2).
pub(crate) const MLDSA65_SIG_LEN: usize = 3309;
/// ML-DSA-87 public key length (FIPS 204, Table 2).
pub(crate) const MLDSA87_PUBLIC_LEN: usize = 2592;
/// ML-DSA-87 signature length (FIPS 204, Table 2).
pub(crate) const MLDSA87_SIG_LEN: usize = 4627;
/// ML-DSA seed `ξ` length, every parameter set (FIPS 204, Algorithm 1).
pub(crate) const MLDSA_SEED_LEN: usize = 32;

/// The ML-DSA parameter set of an algorithm's post-quantum component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MlDsaLevel {
    /// ML-DSA-65, NIST category 3.
    L65,
    /// ML-DSA-87, NIST category 5.
    L87,
}

impl MlDsaLevel {
    /// Encoded public key length.
    pub(crate) const fn public_len(self) -> usize {
        match self {
            MlDsaLevel::L65 => MLDSA65_PUBLIC_LEN,
            MlDsaLevel::L87 => MLDSA87_PUBLIC_LEN,
        }
    }

    /// Encoded signature length.
    pub(crate) const fn signature_len(self) -> usize {
        match self {
            MlDsaLevel::L65 => MLDSA65_SIG_LEN,
            MlDsaLevel::L87 => MLDSA87_SIG_LEN,
        }
    }

    /// The parameter-set name used in error messages.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            MlDsaLevel::L65 => "ML-DSA-65",
            MlDsaLevel::L87 => "ML-DSA-87",
        }
    }
}

/// The signature algorithms of the [`crate::sign`] module.
///
/// | Algorithm | Id | Public key | Secret seed | Signature | Post-quantum |
/// |---|---|---|---|---|---|
/// | Ed25519 (RFC 8032) | `0x01` | 32 | 32 | 64 | no |
/// | ML-DSA-65 (FIPS 204) | `0x02` | 1952 | 32 | 3309 | yes |
/// | Ed25519 + ML-DSA-65 hybrid (default) | `0x03` | 1984 | 64 | 3373 | yes |
/// | ML-DSA-87 (FIPS 204) | `0x04` | 2592 | 32 | 4627 | yes |
/// | Ed25519 + ML-DSA-87 hybrid | `0x05` | 2624 | 64 | 4691 | yes |
///
/// **Default: the hybrid.** A hybrid signature is valid only when *both*
/// component signatures verify, so it stays secure while either Ed25519
/// (classical) or ML-DSA-65 (lattice, post-quantum) is unbroken. Ed25519
/// alone is available by explicit choice for interoperability; ML-DSA-65
/// alone for deployments that have retired classical signatures.
///
/// **Why ML-DSA-65.** It is NIST security category 3, the same category as
/// ML-KEM-768 used by [`crate::kem`], so the signature and encryption layers
/// have matching post-quantum strength. ML-DSA-44 (category 2) leaves less
/// margin against lattice cryptanalysis for records that must stay
/// verifiable for decades; ML-DSA-87 (category 5) costs 40% more signature
/// bytes for a margin no other component of the system matches.
///
/// **ML-DSA-87 by explicit choice.** For deployments bound to CNSA 2.0 or
/// another category-5 policy, ML-DSA-87 alone (`0x04`) and the Ed25519 +
/// ML-DSA-87 hybrid (`0x05`) are available. They use the same encodings,
/// transcript and FIPS 204 context as the category-3 algorithms; only the
/// algorithm byte and the material lengths differ. The default does not
/// change. ML-DSA-87 needs a deep stack (about 768 KiB in a debug build), so
/// its key generation, signing and verification run on a dedicated worker
/// thread with a 2 MiB stack.
///
/// # Example
///
/// ```
/// use legalis_crypto::sign::SignatureAlgorithm;
///
/// assert_eq!(SignatureAlgorithm::default(), SignatureAlgorithm::Ed25519MlDsa65);
/// assert!(SignatureAlgorithm::default().is_post_quantum());
/// assert_eq!("ed25519".parse::<SignatureAlgorithm>()?, SignatureAlgorithm::Ed25519);
/// assert_eq!(SignatureAlgorithm::MlDsa65.signature_len(), 3309);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[non_exhaustive]
pub enum SignatureAlgorithm {
    /// Ed25519, RFC 8032 (pure, not prehashed). Classical only.
    #[serde(rename = "ed25519")]
    Ed25519,
    /// ML-DSA-65, FIPS 204 (hedged signing). Post-quantum only.
    #[serde(rename = "ml-dsa-65")]
    MlDsa65,
    /// Ed25519 and ML-DSA-65 over the same message; both must verify.
    #[default]
    #[serde(rename = "ed25519+ml-dsa-65")]
    Ed25519MlDsa65,
    /// ML-DSA-87, FIPS 204 (hedged signing), NIST category 5. Post-quantum
    /// only.
    #[serde(rename = "ml-dsa-87")]
    MlDsa87,
    /// Ed25519 and ML-DSA-87 over the same message; both must verify.
    #[serde(rename = "ed25519+ml-dsa-87")]
    Ed25519MlDsa87,
}

impl SignatureAlgorithm {
    /// Every algorithm, in a stable order.
    pub const ALL: [SignatureAlgorithm; 5] = [
        SignatureAlgorithm::Ed25519,
        SignatureAlgorithm::MlDsa65,
        SignatureAlgorithm::Ed25519MlDsa65,
        SignatureAlgorithm::MlDsa87,
        SignatureAlgorithm::Ed25519MlDsa87,
    ];

    /// The byte that identifies the algorithm in encoded keys and signatures.
    #[must_use]
    pub const fn id(self) -> u8 {
        match self {
            SignatureAlgorithm::Ed25519 => 0x01,
            SignatureAlgorithm::MlDsa65 => 0x02,
            SignatureAlgorithm::Ed25519MlDsa65 => 0x03,
            SignatureAlgorithm::MlDsa87 => 0x04,
            SignatureAlgorithm::Ed25519MlDsa87 => 0x05,
        }
    }

    /// Looks an algorithm up by its identifying byte.
    ///
    /// # Errors
    ///
    /// [`CryptoError::UnsupportedAlgorithm`] for an unknown byte.
    pub fn from_id(id: u8) -> Result<Self> {
        SignatureAlgorithm::ALL
            .into_iter()
            .find(|a| a.id() == id)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: format!("signature algorithm id 0x{id:02x}").into(),
            })
    }

    /// The stable lowercase name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            SignatureAlgorithm::Ed25519 => "ed25519",
            SignatureAlgorithm::MlDsa65 => "ml-dsa-65",
            SignatureAlgorithm::Ed25519MlDsa65 => "ed25519+ml-dsa-65",
            SignatureAlgorithm::MlDsa87 => "ml-dsa-87",
            SignatureAlgorithm::Ed25519MlDsa87 => "ed25519+ml-dsa-87",
        }
    }

    /// Length of the raw public key material, in bytes.
    #[must_use]
    pub const fn public_key_len(self) -> usize {
        let ed = if self.has_ed25519() {
            ED25519_PUBLIC_LEN
        } else {
            0
        };
        match self.mldsa_level() {
            Some(level) => ed + level.public_len(),
            None => ed,
        }
    }

    /// Length of the secret seed material, in bytes.
    #[must_use]
    pub const fn secret_len(self) -> usize {
        let ed = if self.has_ed25519() {
            ED25519_SEED_LEN
        } else {
            0
        };
        match self.mldsa_level() {
            Some(_) => ed + MLDSA_SEED_LEN,
            None => ed,
        }
    }

    /// Length of the raw signature material, in bytes.
    #[must_use]
    pub const fn signature_len(self) -> usize {
        let ed = if self.has_ed25519() {
            ED25519_SIG_LEN
        } else {
            0
        };
        match self.mldsa_level() {
            Some(level) => ed + level.signature_len(),
            None => ed,
        }
    }

    /// `true` when the algorithm resists a quantum adversary.
    #[must_use]
    pub const fn is_post_quantum(self) -> bool {
        !matches!(self, SignatureAlgorithm::Ed25519)
    }

    /// `true` for a classical + post-quantum hybrid.
    #[must_use]
    pub const fn is_hybrid(self) -> bool {
        matches!(
            self,
            SignatureAlgorithm::Ed25519MlDsa65 | SignatureAlgorithm::Ed25519MlDsa87
        )
    }

    /// `true` when the algorithm has an Ed25519 component.
    pub(crate) const fn has_ed25519(self) -> bool {
        matches!(
            self,
            SignatureAlgorithm::Ed25519
                | SignatureAlgorithm::Ed25519MlDsa65
                | SignatureAlgorithm::Ed25519MlDsa87
        )
    }

    /// The ML-DSA parameter set of the post-quantum component, if any.
    pub(crate) const fn mldsa_level(self) -> Option<MlDsaLevel> {
        match self {
            SignatureAlgorithm::Ed25519 => None,
            SignatureAlgorithm::MlDsa65 | SignatureAlgorithm::Ed25519MlDsa65 => {
                Some(MlDsaLevel::L65)
            }
            SignatureAlgorithm::MlDsa87 | SignatureAlgorithm::Ed25519MlDsa87 => {
                Some(MlDsaLevel::L87)
            }
        }
    }
}

impl fmt::Display for SignatureAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for SignatureAlgorithm {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        SignatureAlgorithm::ALL
            .into_iter()
            .find(|a| a.name() == s)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: s.to_owned().into(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_names_and_sizes() {
        for alg in SignatureAlgorithm::ALL {
            assert_eq!(SignatureAlgorithm::from_id(alg.id()).unwrap(), alg);
            assert_eq!(alg.name().parse::<SignatureAlgorithm>().unwrap(), alg);
            let json = serde_json::to_string(&alg).unwrap();
            assert_eq!(json, format!("\"{}\"", alg.name()));
        }
        assert!(SignatureAlgorithm::from_id(0).unwrap_err().is_unsupported());
        // 0x04 and 0x05 are ML-DSA-87 and its hybrid; 0x06 is the next free id.
        assert!(SignatureAlgorithm::from_id(6).unwrap_err().is_unsupported());
        assert!("rsa".parse::<SignatureAlgorithm>().is_err());
        // FIPS 204 Table 2 sizes for ML-DSA-65.
        assert_eq!(SignatureAlgorithm::MlDsa65.public_key_len(), 1952);
        assert_eq!(SignatureAlgorithm::MlDsa65.signature_len(), 3309);
        assert_eq!(SignatureAlgorithm::Ed25519MlDsa65.signature_len(), 3373);
        assert!(!SignatureAlgorithm::Ed25519.is_post_quantum());
        assert!(SignatureAlgorithm::Ed25519MlDsa65.is_hybrid());
        // FIPS 204 Table 2 sizes for ML-DSA-87.
        assert_eq!(SignatureAlgorithm::MlDsa87.public_key_len(), 2592);
        assert_eq!(SignatureAlgorithm::MlDsa87.signature_len(), 4627);
        assert_eq!(SignatureAlgorithm::MlDsa87.secret_len(), 32);
        assert_eq!(SignatureAlgorithm::Ed25519MlDsa87.public_key_len(), 2624);
        assert_eq!(SignatureAlgorithm::Ed25519MlDsa87.signature_len(), 4691);
        assert_eq!(SignatureAlgorithm::Ed25519MlDsa87.secret_len(), 64);
        assert!(SignatureAlgorithm::Ed25519MlDsa87.is_hybrid());
        assert!(SignatureAlgorithm::MlDsa87.is_post_quantum());
        assert_eq!(
            SignatureAlgorithm::from_id(4).unwrap(),
            SignatureAlgorithm::MlDsa87
        );
        assert_eq!(
            SignatureAlgorithm::from_id(5).unwrap(),
            SignatureAlgorithm::Ed25519MlDsa87
        );
    }
}
