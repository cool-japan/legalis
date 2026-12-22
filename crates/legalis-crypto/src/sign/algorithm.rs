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

/// An SLH-DSA (FIPS 205) parameter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlhDsaSet {
    Sha2_128s,
    Sha2_128f,
    Sha2_192s,
    Sha2_192f,
    Sha2_256s,
    Sha2_256f,
    Shake128s,
    Shake128f,
    Shake192s,
    Shake192f,
    Shake256s,
    Shake256f,
}

impl SlhDsaSet {
    /// The security parameter `n` in bytes (FIPS 205, Table 2).
    pub(crate) const fn n(self) -> usize {
        match self {
            SlhDsaSet::Sha2_128s
            | SlhDsaSet::Sha2_128f
            | SlhDsaSet::Shake128s
            | SlhDsaSet::Shake128f => 16,
            SlhDsaSet::Sha2_192s
            | SlhDsaSet::Sha2_192f
            | SlhDsaSet::Shake192s
            | SlhDsaSet::Shake192f => 24,
            SlhDsaSet::Sha2_256s
            | SlhDsaSet::Sha2_256f
            | SlhDsaSet::Shake256s
            | SlhDsaSet::Shake256f => 32,
        }
    }

    /// Signature length in bytes (FIPS 205, Table 2).
    pub(crate) const fn signature_len(self) -> usize {
        match self {
            SlhDsaSet::Sha2_128s | SlhDsaSet::Shake128s => 7856,
            SlhDsaSet::Sha2_128f | SlhDsaSet::Shake128f => 17088,
            SlhDsaSet::Sha2_192s | SlhDsaSet::Shake192s => 16224,
            SlhDsaSet::Sha2_192f | SlhDsaSet::Shake192f => 35664,
            SlhDsaSet::Sha2_256s | SlhDsaSet::Shake256s => 29792,
            SlhDsaSet::Sha2_256f | SlhDsaSet::Shake256f => 49856,
        }
    }

    /// The FIPS 205 name, as in NIST's ACVP files.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            SlhDsaSet::Sha2_128s => "SLH-DSA-SHA2-128s",
            SlhDsaSet::Sha2_128f => "SLH-DSA-SHA2-128f",
            SlhDsaSet::Sha2_192s => "SLH-DSA-SHA2-192s",
            SlhDsaSet::Sha2_192f => "SLH-DSA-SHA2-192f",
            SlhDsaSet::Sha2_256s => "SLH-DSA-SHA2-256s",
            SlhDsaSet::Sha2_256f => "SLH-DSA-SHA2-256f",
            SlhDsaSet::Shake128s => "SLH-DSA-SHAKE-128s",
            SlhDsaSet::Shake128f => "SLH-DSA-SHAKE-128f",
            SlhDsaSet::Shake192s => "SLH-DSA-SHAKE-192s",
            SlhDsaSet::Shake192f => "SLH-DSA-SHAKE-192f",
            SlhDsaSet::Shake256s => "SLH-DSA-SHAKE-256s",
            SlhDsaSet::Shake256f => "SLH-DSA-SHAKE-256f",
        }
    }
}

/// One component algorithm of a [`SignatureAlgorithm`]. A hybrid has
/// several; verification requires every one of them, and an algorithm
/// always has at least one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Component {
    /// Ed25519 (RFC 8032).
    Ed25519,
    /// ML-DSA (FIPS 204).
    MlDsa(MlDsaLevel),
    /// SLH-DSA (FIPS 205).
    SlhDsa(SlhDsaSet),
}

impl Component {
    /// Encoded public key length.
    pub(crate) const fn public_len(self) -> usize {
        match self {
            Component::Ed25519 => ED25519_PUBLIC_LEN,
            Component::MlDsa(level) => level.public_len(),
            Component::SlhDsa(set) => 2 * set.n(),
        }
    }

    /// Secret length: a 32-byte seed for Ed25519 and ML-DSA; the FIPS 205
    /// private key `SK.seed || SK.prf || PK.seed || PK.root` (4n) for
    /// SLH-DSA.
    pub(crate) const fn secret_len(self) -> usize {
        match self {
            Component::Ed25519 => ED25519_SEED_LEN,
            Component::MlDsa(_) => MLDSA_SEED_LEN,
            Component::SlhDsa(set) => 4 * set.n(),
        }
    }

    /// Signature length.
    pub(crate) const fn signature_len(self) -> usize {
        match self {
            Component::Ed25519 => ED25519_SIG_LEN,
            Component::MlDsa(level) => level.signature_len(),
            Component::SlhDsa(set) => set.signature_len(),
        }
    }
}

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
/// | Algorithm | Id | Public key | Secret | Signature | Post-quantum |
/// |---|---|---|---|---|---|
/// | Ed25519 (RFC 8032) | `0x01` | 32 | 32 | 64 | no |
/// | ML-DSA-65 (FIPS 204) | `0x02` | 1952 | 32 | 3309 | yes |
/// | Ed25519 + ML-DSA-65 hybrid (default) | `0x03` | 1984 | 64 | 3373 | yes |
/// | ML-DSA-87 (FIPS 204) | `0x04` | 2592 | 32 | 4627 | yes |
/// | Ed25519 + ML-DSA-87 hybrid | `0x05` | 2624 | 64 | 4691 | yes |
/// | SLH-DSA-SHA2-128s (FIPS 205) | `0x06` | 32 | 64 | 7856 | yes |
/// | SLH-DSA-SHA2-128f | `0x07` | 32 | 64 | 17088 | yes |
/// | SLH-DSA-SHA2-192s | `0x08` | 48 | 96 | 16224 | yes |
/// | SLH-DSA-SHA2-192f | `0x09` | 48 | 96 | 35664 | yes |
/// | SLH-DSA-SHA2-256s | `0x0a` | 64 | 128 | 29792 | yes |
/// | SLH-DSA-SHA2-256f | `0x0b` | 64 | 128 | 49856 | yes |
/// | SLH-DSA-SHAKE-128s | `0x0c` | 32 | 64 | 7856 | yes |
/// | SLH-DSA-SHAKE-128f | `0x0d` | 32 | 64 | 17088 | yes |
/// | SLH-DSA-SHAKE-192s | `0x0e` | 48 | 96 | 16224 | yes |
/// | SLH-DSA-SHAKE-192f | `0x0f` | 48 | 96 | 35664 | yes |
/// | SLH-DSA-SHAKE-256s | `0x10` | 64 | 128 | 29792 | yes |
/// | SLH-DSA-SHAKE-256f | `0x11` | 64 | 128 | 49856 | yes |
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
/// **SLH-DSA by explicit choice.** The stateless hash-based signatures of
/// FIPS 205 rest only on the security of SHA-2 or SHAKE, not on lattices,
/// which makes them the conservative choice for records that must stay
/// verifiable for decades (a root or archive key that signs rarely). They
/// are large and slow: the "s" (small) sets have the shorter signatures and
/// sign slowly, the "f" (fast) sets sign faster with longer signatures.
/// SLH-DSA signs the same transcript as the other algorithms with the FIPS
/// 205 context string `legalis-crypto/sign/v1` (the "pure", external
/// interface), hedged with fresh randomness (`opt_rand` from the CSPRNG).
/// The secret encoding is the FIPS 205 private key `SK.seed || SK.prf ||
/// PK.seed || PK.root`; parsing it recomputes `PK.root` and refuses a
/// mismatch.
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
/// assert_eq!(SignatureAlgorithm::SlhDsaSha2_128s.signature_len(), 7856);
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
    /// SLH-DSA-SHA2-128s, FIPS 205, NIST category 1.
    #[serde(rename = "slh-dsa-sha2-128s")]
    SlhDsaSha2_128s,
    /// SLH-DSA-SHA2-128f, FIPS 205, NIST category 1.
    #[serde(rename = "slh-dsa-sha2-128f")]
    SlhDsaSha2_128f,
    /// SLH-DSA-SHA2-192s, FIPS 205, NIST category 3.
    #[serde(rename = "slh-dsa-sha2-192s")]
    SlhDsaSha2_192s,
    /// SLH-DSA-SHA2-192f, FIPS 205, NIST category 3.
    #[serde(rename = "slh-dsa-sha2-192f")]
    SlhDsaSha2_192f,
    /// SLH-DSA-SHA2-256s, FIPS 205, NIST category 5.
    #[serde(rename = "slh-dsa-sha2-256s")]
    SlhDsaSha2_256s,
    /// SLH-DSA-SHA2-256f, FIPS 205, NIST category 5.
    #[serde(rename = "slh-dsa-sha2-256f")]
    SlhDsaSha2_256f,
    /// SLH-DSA-SHAKE-128s, FIPS 205, NIST category 1.
    #[serde(rename = "slh-dsa-shake-128s")]
    SlhDsaShake128s,
    /// SLH-DSA-SHAKE-128f, FIPS 205, NIST category 1.
    #[serde(rename = "slh-dsa-shake-128f")]
    SlhDsaShake128f,
    /// SLH-DSA-SHAKE-192s, FIPS 205, NIST category 3.
    #[serde(rename = "slh-dsa-shake-192s")]
    SlhDsaShake192s,
    /// SLH-DSA-SHAKE-192f, FIPS 205, NIST category 3.
    #[serde(rename = "slh-dsa-shake-192f")]
    SlhDsaShake192f,
    /// SLH-DSA-SHAKE-256s, FIPS 205, NIST category 5.
    #[serde(rename = "slh-dsa-shake-256s")]
    SlhDsaShake256s,
    /// SLH-DSA-SHAKE-256f, FIPS 205, NIST category 5.
    #[serde(rename = "slh-dsa-shake-256f")]
    SlhDsaShake256f,
}

macro_rules! algorithm_table {
    ($( $variant:ident => ($id:literal, $name:literal, $pq:literal, [$($comp:expr),+]), )*) => {
        impl SignatureAlgorithm {
            /// Every algorithm, in a stable order.
            pub const ALL: &'static [SignatureAlgorithm] = &[ $( SignatureAlgorithm::$variant, )* ];

            /// The byte that identifies the algorithm in encoded keys and
            /// signatures.
            #[must_use]
            pub const fn id(self) -> u8 {
                match self { $( SignatureAlgorithm::$variant => $id, )* }
            }

            /// The stable lowercase name.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self { $( SignatureAlgorithm::$variant => $name, )* }
            }

            /// `true` when the algorithm resists a quantum adversary. An
            /// explicit list: an algorithm is post-quantum only when it is
            /// written so here.
            #[must_use]
            pub const fn is_post_quantum(self) -> bool {
                match self { $( SignatureAlgorithm::$variant => $pq, )* }
            }

            /// The component algorithms, in encoding order.
            pub(crate) const fn components(self) -> &'static [Component] {
                match self { $( SignatureAlgorithm::$variant => &[$($comp),+], )* }
            }
        }
    };
}

algorithm_table! {
    Ed25519 => (0x01, "ed25519", false, [Component::Ed25519]),
    MlDsa65 => (0x02, "ml-dsa-65", true, [Component::MlDsa(MlDsaLevel::L65)]),
    Ed25519MlDsa65 => (0x03, "ed25519+ml-dsa-65", true,
        [Component::Ed25519, Component::MlDsa(MlDsaLevel::L65)]),
    MlDsa87 => (0x04, "ml-dsa-87", true, [Component::MlDsa(MlDsaLevel::L87)]),
    Ed25519MlDsa87 => (0x05, "ed25519+ml-dsa-87", true,
        [Component::Ed25519, Component::MlDsa(MlDsaLevel::L87)]),
    SlhDsaSha2_128s => (0x06, "slh-dsa-sha2-128s", true, [Component::SlhDsa(SlhDsaSet::Sha2_128s)]),
    SlhDsaSha2_128f => (0x07, "slh-dsa-sha2-128f", true, [Component::SlhDsa(SlhDsaSet::Sha2_128f)]),
    SlhDsaSha2_192s => (0x08, "slh-dsa-sha2-192s", true, [Component::SlhDsa(SlhDsaSet::Sha2_192s)]),
    SlhDsaSha2_192f => (0x09, "slh-dsa-sha2-192f", true, [Component::SlhDsa(SlhDsaSet::Sha2_192f)]),
    SlhDsaSha2_256s => (0x0a, "slh-dsa-sha2-256s", true, [Component::SlhDsa(SlhDsaSet::Sha2_256s)]),
    SlhDsaSha2_256f => (0x0b, "slh-dsa-sha2-256f", true, [Component::SlhDsa(SlhDsaSet::Sha2_256f)]),
    SlhDsaShake128s => (0x0c, "slh-dsa-shake-128s", true, [Component::SlhDsa(SlhDsaSet::Shake128s)]),
    SlhDsaShake128f => (0x0d, "slh-dsa-shake-128f", true, [Component::SlhDsa(SlhDsaSet::Shake128f)]),
    SlhDsaShake192s => (0x0e, "slh-dsa-shake-192s", true, [Component::SlhDsa(SlhDsaSet::Shake192s)]),
    SlhDsaShake192f => (0x0f, "slh-dsa-shake-192f", true, [Component::SlhDsa(SlhDsaSet::Shake192f)]),
    SlhDsaShake256s => (0x10, "slh-dsa-shake-256s", true, [Component::SlhDsa(SlhDsaSet::Shake256s)]),
    SlhDsaShake256f => (0x11, "slh-dsa-shake-256f", true, [Component::SlhDsa(SlhDsaSet::Shake256f)]),
}

const fn sum_lengths(components: &[Component], which: u8) -> usize {
    let mut total = 0;
    let mut i = 0;
    while i < components.len() {
        total += match which {
            0 => components[i].public_len(),
            1 => components[i].secret_len(),
            _ => components[i].signature_len(),
        };
        i += 1;
    }
    total
}

impl SignatureAlgorithm {
    /// Looks an algorithm up by its identifying byte.
    ///
    /// # Errors
    ///
    /// [`CryptoError::UnsupportedAlgorithm`] for an unknown byte.
    pub fn from_id(id: u8) -> Result<Self> {
        SignatureAlgorithm::ALL
            .iter()
            .copied()
            .find(|a| a.id() == id)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: format!("signature algorithm id 0x{id:02x}").into(),
            })
    }

    /// Length of the raw public key material, in bytes.
    #[must_use]
    pub const fn public_key_len(self) -> usize {
        sum_lengths(self.components(), 0)
    }

    /// Length of the secret material, in bytes.
    #[must_use]
    pub const fn secret_len(self) -> usize {
        sum_lengths(self.components(), 1)
    }

    /// Length of the raw signature material, in bytes.
    #[must_use]
    pub const fn signature_len(self) -> usize {
        sum_lengths(self.components(), 2)
    }

    /// `true` for a classical + post-quantum hybrid (more than one
    /// component).
    #[must_use]
    pub const fn is_hybrid(self) -> bool {
        self.components().len() > 1
    }

    /// `true` when the algorithm has an Ed25519 component.
    pub(crate) const fn has_ed25519(self) -> bool {
        let c = self.components();
        let mut i = 0;
        while i < c.len() {
            if matches!(c[i], Component::Ed25519) {
                return true;
            }
            i += 1;
        }
        false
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
            .iter()
            .copied()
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
        for &alg in SignatureAlgorithm::ALL {
            assert_eq!(SignatureAlgorithm::from_id(alg.id()).unwrap(), alg);
            assert!(!alg.components().is_empty());
            assert_eq!(alg.name().parse::<SignatureAlgorithm>().unwrap(), alg);
            let json = serde_json::to_string(&alg).unwrap();
            assert_eq!(json, format!("\"{}\"", alg.name()));
        }
        assert!(SignatureAlgorithm::from_id(0).unwrap_err().is_unsupported());
        // 0x04 and 0x05 are ML-DSA-87 and its hybrid, 0x06..=0x11 SLH-DSA;
        // 0x12 is the next free id.
        assert!(
            SignatureAlgorithm::from_id(0x12)
                .unwrap_err()
                .is_unsupported()
        );
        // Only Ed25519 is classical; the list is explicit.
        let classical: Vec<_> = SignatureAlgorithm::ALL
            .iter()
            .filter(|a| !a.is_post_quantum())
            .collect();
        assert_eq!(classical, [&SignatureAlgorithm::Ed25519]);
        // FIPS 205 Table 2 sizes.
        assert_eq!(SignatureAlgorithm::SlhDsaShake256f.signature_len(), 49856);
        assert_eq!(SignatureAlgorithm::SlhDsaSha2_192s.public_key_len(), 48);
        assert_eq!(SignatureAlgorithm::SlhDsaSha2_192s.secret_len(), 96);
        assert!(!SignatureAlgorithm::SlhDsaSha2_128s.is_hybrid());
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
