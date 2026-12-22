//! Algorithm-tagged digests (`"sha256:<hex>"`).

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use subtle::ConstantTimeEq;

use super::{Digest, HashAlgorithm, Hasher};
use crate::encoding;
use crate::error::{CryptoError, Result};

/// A digest together with the algorithm that produced it.
///
/// The text form is `<algorithm name>:<lowercase hex>`, for example
/// `sha256:e3b0c442…`. Parsing is strict: the algorithm must be one of
/// [`HashAlgorithm`]'s names, the hex must be lowercase and exactly
/// `2 * output_len` digits, so each digest has exactly one text form.
/// This is the form every Legalis crate stores digests in, which is what
/// makes a later change of algorithm possible.
///
/// # Example
///
/// ```
/// use legalis_crypto::{hash, HashAlgorithm, PrefixedDigest};
///
/// let d = hash::digest(HashAlgorithm::Blake3, b"abc")?;
/// let text = d.to_string();
/// assert!(text.starts_with("blake3:"));
/// assert_eq!(text.parse::<PrefixedDigest>()?, d);
/// assert!(d.verify(b"abc").is_ok());
/// assert!(d.verify(b"abd").is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct PrefixedDigest {
    algorithm: HashAlgorithm,
    bytes: Vec<u8>,
}

impl PrefixedDigest {
    /// Wraps `bytes` produced by `algorithm`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the length does not match the
    /// algorithm's output length.
    pub fn new(algorithm: HashAlgorithm, bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() != algorithm.output_len() {
            return Err(CryptoError::malformed(
                "prefixed digest",
                format!(
                    "{} digest must be {} bytes, found {}",
                    algorithm,
                    algorithm.output_len(),
                    bytes.len()
                ),
            ));
        }
        Ok(Self { algorithm, bytes })
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> HashAlgorithm {
        self.algorithm
    }

    /// The raw digest bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Converts to a fixed-size [`Digest`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `N` is not the algorithm's length.
    pub fn to_digest<const N: usize>(&self) -> Result<Digest<N>> {
        Digest::from_slice(&self.bytes)
    }

    /// Recomputes the digest of `data` with the same algorithm and compares
    /// in constant time.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the digests differ.
    pub fn verify(&self, data: &[u8]) -> Result<()> {
        let fresh = super::digest(self.algorithm, data)?;
        if fresh == *self {
            Ok(())
        } else {
            Err(CryptoError::verification("digest"))
        }
    }

    /// Recomputes the digest of everything `reader` yields (a file or disk
    /// image, read in 64 KiB pieces) and compares in constant time.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Io`] when reading fails;
    /// [`CryptoError::VerificationFailed`] on mismatch.
    pub fn verify_reader(&self, reader: &mut dyn std::io::Read) -> Result<()> {
        let computed = super::digest_reader(self.algorithm, reader)?;
        if &computed == self {
            Ok(())
        } else {
            Err(CryptoError::verification("digest"))
        }
    }
}

/// Hashes `data` with `algorithm`, returning an algorithm-tagged digest.
///
/// # Errors
///
/// See [`Hasher::finalize`].
pub fn digest(algorithm: HashAlgorithm, data: &[u8]) -> Result<PrefixedDigest> {
    let mut h = Hasher::new(algorithm);
    h.update(data);
    h.finalize()
}

impl<const N: usize> Digest<N> {
    /// Tags this digest with `algorithm`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `N` is not the algorithm's length.
    pub fn with_algorithm(&self, algorithm: HashAlgorithm) -> Result<PrefixedDigest> {
        PrefixedDigest::new(algorithm, self.as_bytes().to_vec())
    }
}

impl PartialEq for PrefixedDigest {
    fn eq(&self, other: &Self) -> bool {
        self.algorithm == other.algorithm && bool::from(self.bytes.ct_eq(&other.bytes))
    }
}

impl Eq for PrefixedDigest {}

impl std::hash::Hash for PrefixedDigest {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.algorithm.hash(state);
        self.bytes.hash(state);
    }
}

impl fmt::Display for PrefixedDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}",
            self.algorithm,
            encoding::hex_encode(&self.bytes)
        )
    }
}

impl fmt::Debug for PrefixedDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PrefixedDigest({self})")
    }
}

impl FromStr for PrefixedDigest {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        let Some((alg, hex)) = s.split_once(':') else {
            return Err(CryptoError::malformed(
                "prefixed digest",
                "missing '<algorithm>:' prefix",
            ));
        };
        let algorithm: HashAlgorithm = alg.parse()?;
        if !encoding::is_lower_hex(hex) {
            return Err(CryptoError::malformed(
                "prefixed digest",
                "digest must be lowercase hex",
            ));
        }
        PrefixedDigest::new(algorithm, encoding::hex_decode(hex)?)
    }
}

impl Serialize for PrefixedDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PrefixedDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct PrefixedVisitor;

        impl Visitor<'_> for PrefixedVisitor {
            type Value = PrefixedDigest;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a digest string of the form \"<algorithm>:<hex>\"")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<PrefixedDigest, E> {
                v.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_str(PrefixedVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_is_strict() {
        let good = format!("sha256:{}", "ab".repeat(32));
        assert!(good.parse::<PrefixedDigest>().is_ok());
        assert!(
            format!("sha256:{}", "AB".repeat(32))
                .parse::<PrefixedDigest>()
                .is_err()
        );
        assert!(
            format!("sha256:{}", "ab".repeat(31))
                .parse::<PrefixedDigest>()
                .is_err()
        );
        assert!(
            format!("sha512:{}", "ab".repeat(32))
                .parse::<PrefixedDigest>()
                .is_err()
        );
        assert!("ab".repeat(32).parse::<PrefixedDigest>().is_err());
        let unknown = format!("md5:{}", "ab".repeat(16)).parse::<PrefixedDigest>();
        assert!(unknown.unwrap_err().is_unsupported());
    }

    #[test]
    fn serde_round_trip() {
        let d = digest(HashAlgorithm::Keccak256, b"x").unwrap();
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.starts_with("\"keccak256:"));
        assert_eq!(serde_json::from_str::<PrefixedDigest>(&json).unwrap(), d);
    }

    #[test]
    fn same_bytes_different_algorithm_are_unequal() {
        let a = PrefixedDigest::new(HashAlgorithm::Sha256, vec![0; 32]).unwrap();
        let b = PrefixedDigest::new(HashAlgorithm::Blake3, vec![0; 32]).unwrap();
        assert_ne!(a, b);
    }
}
