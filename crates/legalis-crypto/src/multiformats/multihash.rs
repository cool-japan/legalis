//! Multihash: `varint(hash code) || varint(length) || digest`.

use subtle::ConstantTimeEq;

use super::multicodec::Multicodec;
use super::varint::{encode_varint, read_varint};
use crate::error::{CryptoError, Result};
use crate::hash::{HashAlgorithm, PrefixedDigest, digest};

/// Largest payload of an identity multihash this crate builds or accepts
/// (an identity "hash" is the data itself, so it is bounded explicitly).
pub const MAX_IDENTITY_LEN: usize = 128;

/// A multihash over one of this crate's secure digests, or (only when asked
/// for) an identity multihash.
///
/// | Algorithm | Code | Length |
/// |---|---|---|
/// | SHA-256 | `0x12` sha2-256 | 32 |
/// | SHA-512 | `0x13` sha2-512 | 64 |
/// | SHA3-256 | `0x16` sha3-256 | 32 |
/// | Keccak-256 | `0x1b` keccak-256 | 32 |
/// | BLAKE3 | `0x1e` blake3 | 32 |
///
/// Parsing is strict: minimal varints, the full output length of the
/// algorithm (truncated multihashes are refused with
/// [`CryptoError::Unsupported`]), no trailing bytes. The legacy codes
/// (`sha1`, `md5`, `ripemd-160`) and every other code are
/// [`CryptoError::Unsupported`]. The identity code (`0x00`) carries data
/// instead of a digest, so verifying it proves nothing about integrity:
/// [`Multihash::from_bytes`] refuses it, and
/// [`Multihash::from_bytes_allowing_identity`] accepts it up to
/// [`MAX_IDENTITY_LEN`] bytes.
///
/// # Example
///
/// ```
/// use legalis_crypto::multiformats::Multihash;
/// use legalis_crypto::HashAlgorithm;
///
/// let mh = Multihash::compute(HashAlgorithm::Sha256, b"hello")?;
/// assert_eq!(&mh.to_bytes()[..2], [0x12, 0x20]);
/// mh.verify(b"hello")?;
/// assert!(mh.verify(b"hullo").is_err());
/// assert_eq!(Multihash::from_bytes(&mh.to_bytes())?, mh);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone)]
pub struct Multihash {
    algorithm: Option<HashAlgorithm>,
    digest: Vec<u8>,
}

fn code_of(alg: HashAlgorithm) -> Multicodec {
    match alg {
        HashAlgorithm::Sha256 => Multicodec::Sha2_256,
        HashAlgorithm::Sha512 => Multicodec::Sha2_512,
        HashAlgorithm::Sha3_256 => Multicodec::Sha3_256,
        HashAlgorithm::Keccak256 => Multicodec::Keccak256,
        HashAlgorithm::Blake3 => Multicodec::Blake3,
    }
}

fn algorithm_of(code: u64) -> Result<HashAlgorithm> {
    HashAlgorithm::ALL
        .into_iter()
        .find(|a| code_of(*a).code() == code)
        .ok_or_else(|| match Multicodec::from_code(code) {
            Ok(Multicodec::Sha1 | Multicodec::Md5 | Multicodec::Ripemd160) => {
                CryptoError::unsupported_of(
                    crate::error::UnsupportedKind::Multihash,
                    format!("legacy multihash 0x{code:x} (not accepted as an integrity check)"),
                )
            }
            _ => CryptoError::unsupported_of(
                crate::error::UnsupportedKind::Multihash,
                format!("multihash code 0x{code:x}"),
            ),
        })
}

impl Multihash {
    /// The multihash of `data` under `algorithm`.
    ///
    /// # Errors
    ///
    /// Never for the current algorithms (each has a multihash code); the
    /// `Result` leaves room for algorithms without one.
    pub fn compute(algorithm: HashAlgorithm, data: &[u8]) -> Result<Self> {
        Self::from_digest(&digest(algorithm, data)?)
    }

    /// Wraps an existing digest.
    ///
    /// # Errors
    ///
    /// As for [`Multihash::compute`].
    pub fn from_digest(d: &PrefixedDigest) -> Result<Self> {
        Ok(Self {
            algorithm: Some(d.algorithm()),
            digest: d.as_bytes().to_vec(),
        })
    }

    /// An identity multihash carrying `data` itself (for inline CIDs).
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] above [`MAX_IDENTITY_LEN`] bytes.
    pub fn identity(data: &[u8]) -> Result<Self> {
        if data.len() > MAX_IDENTITY_LEN {
            return Err(CryptoError::limit(format!(
                "identity multihash longer than {MAX_IDENTITY_LEN} bytes"
            )));
        }
        Ok(Self {
            algorithm: None,
            digest: data.to_vec(),
        })
    }

    /// Parses a multihash; identity multihashes are refused.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad varints, a length that does not
    /// match the bytes, or trailing bytes; [`CryptoError::Unsupported`] for
    /// identity, legacy, truncated or unknown multihashes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::parse_exact(bytes, false)
    }

    /// As [`Multihash::from_bytes`], also accepting identity multihashes of
    /// up to [`MAX_IDENTITY_LEN`] bytes.
    ///
    /// # Errors
    ///
    /// As for [`Multihash::from_bytes`].
    pub fn from_bytes_allowing_identity(bytes: &[u8]) -> Result<Self> {
        Self::parse_exact(bytes, true)
    }

    fn parse_exact(bytes: &[u8], allow_identity: bool) -> Result<Self> {
        let mut pos = 0;
        let mh = Self::read(bytes, &mut pos, allow_identity)?;
        if pos != bytes.len() {
            return Err(CryptoError::malformed("multihash", "trailing bytes"));
        }
        Ok(mh)
    }

    /// Reads a multihash at `*pos`, advancing it.
    pub(crate) fn read(bytes: &[u8], pos: &mut usize, allow_identity: bool) -> Result<Self> {
        let code = read_varint(bytes, pos)?;
        let len = read_varint(bytes, pos)?;
        let algorithm = if code == Multicodec::Identity.code() {
            if !allow_identity {
                return Err(CryptoError::unsupported_of(
                    crate::error::UnsupportedKind::Multihash,
                    "identity multihash (it carries data, not a digest)",
                ));
            }
            if len > MAX_IDENTITY_LEN as u64 {
                return Err(CryptoError::limit(format!(
                    "identity multihash longer than {MAX_IDENTITY_LEN} bytes"
                )));
            }
            None
        } else {
            let alg = algorithm_of(code)?;
            if len != alg.output_len() as u64 {
                return Err(CryptoError::unsupported_of(
                    crate::error::UnsupportedKind::Multihash,
                    format!(
                        "{alg} multihash of {len} bytes (only the full {} bytes are accepted)",
                        alg.output_len()
                    ),
                ));
            }
            Some(alg)
        };
        let len = usize::try_from(len)
            .map_err(|_| CryptoError::malformed("multihash", "length out of range"))?;
        let end = pos
            .checked_add(len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| CryptoError::malformed("multihash", "digest truncated"))?;
        let digest = bytes[*pos..end].to_vec();
        *pos = end;
        Ok(Self { algorithm, digest })
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.digest.len() + 4);
        self.write(&mut out);
        out
    }

    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        // Both values are far below 2^63: codes are table constants and
        // lengths are at most 64 (or MAX_IDENTITY_LEN).
        let _ = encode_varint(self.code(), out);
        let _ = encode_varint(self.digest.len() as u64, out);
        out.extend_from_slice(&self.digest);
    }

    /// The hash code.
    #[must_use]
    pub fn code(&self) -> u64 {
        match self.algorithm {
            Some(alg) => code_of(alg).code(),
            None => Multicodec::Identity.code(),
        }
    }

    /// The algorithm, or `None` for an identity multihash.
    #[must_use]
    pub fn algorithm(&self) -> Option<HashAlgorithm> {
        self.algorithm
    }

    /// `true` for an identity multihash.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.algorithm.is_none()
    }

    /// The digest (for identity: the data).
    #[must_use]
    pub fn digest(&self) -> &[u8] {
        &self.digest
    }

    /// The digest as a [`PrefixedDigest`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for an identity multihash.
    pub fn to_prefixed_digest(&self) -> Result<PrefixedDigest> {
        match self.algorithm {
            Some(alg) => PrefixedDigest::new(alg, self.digest.clone()),
            None => Err(CryptoError::unsupported_of(
                crate::error::UnsupportedKind::Multihash,
                "an identity multihash has no digest",
            )),
        }
    }

    /// Checks that `data` hashes to this multihash (constant-time
    /// comparison). For an identity multihash, `data` must equal the
    /// carried bytes.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] on mismatch.
    pub fn verify(&self, data: &[u8]) -> Result<()> {
        let fresh = match self.algorithm {
            Some(alg) => digest(alg, data)?.as_bytes().to_vec(),
            None => data.to_vec(),
        };
        if fresh.len() == self.digest.len() && bool::from(fresh.ct_eq(&self.digest)) {
            Ok(())
        } else {
            Err(CryptoError::verification("multihash"))
        }
    }
}

impl PartialEq for Multihash {
    fn eq(&self, other: &Self) -> bool {
        self.algorithm == other.algorithm
            && self.digest.len() == other.digest.len()
            && bool::from(self.digest.ct_eq(&other.digest))
    }
}

impl Eq for Multihash {}

impl std::hash::Hash for Multihash {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.algorithm.hash(state);
        self.digest.hash(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::{hex_decode, hex_encode};
    use proptest::prelude::*;

    /// The multihash repository's `tests/values/test_cases.csv`: every
    /// full-length case of an algorithm this crate offers must match; the
    /// truncated and unsupported ones must be refused.
    #[test]
    fn multihash_repository_vectors() {
        let table = include_str!("../../tests/data/multihash_test_cases.csv");
        let mut matched = 0;
        for line in table.lines().skip(1) {
            let f: Vec<&str> = line.split(',').collect();
            // The input column is hashed as text (gen_multihashes.py pipes the
            // string itself into the multihash tool).
            let (name, bits, input, expected) = (f[0], f[1], f[2].as_bytes().to_vec(), f[3]);
            let alg = match name {
                "sha2-256" => Some(HashAlgorithm::Sha256),
                "sha2-512" => Some(HashAlgorithm::Sha512),
                _ => None,
            };
            let encoded = hex_decode(expected).unwrap();
            match alg {
                Some(alg) if bits.parse::<usize>().unwrap() == alg.output_len() * 8 => {
                    let mh = Multihash::compute(alg, &input).unwrap();
                    assert_eq!(hex_encode(&mh.to_bytes()), expected);
                    assert_eq!(Multihash::from_bytes(&encoded).unwrap(), mh);
                    mh.verify(&input).unwrap();
                    matched += 1;
                }
                _ => assert!(
                    Multihash::from_bytes(&encoded)
                        .unwrap_err()
                        .is_unsupported()
                ),
            }
        }
        assert!(matched >= 20, "{matched}");
    }

    #[test]
    fn identity_is_opt_in_and_bounded() {
        let id = Multihash::identity(b"inline").unwrap();
        let bytes = id.to_bytes();
        assert_eq!(&bytes[..2], [0x00, 6]);
        assert!(Multihash::from_bytes(&bytes).unwrap_err().is_unsupported());
        assert_eq!(Multihash::from_bytes_allowing_identity(&bytes).unwrap(), id);
        id.verify(b"inline").unwrap();
        assert!(id.verify(b"inlinE").is_err());
        assert!(Multihash::identity(&[0; MAX_IDENTITY_LEN + 1]).is_err());
        assert!(Multihash::from_bytes_allowing_identity(&[0x00, 0x81, 0x01]).is_err());
        assert!(
            Multihash::from_bytes(&[0x12, 0x20, 1, 2])
                .unwrap_err()
                .is_malformed()
        );
        let mut trailing = Multihash::compute(HashAlgorithm::Sha256, b"x")
            .unwrap()
            .to_bytes();
        trailing.push(0);
        assert!(Multihash::from_bytes(&trailing).unwrap_err().is_malformed());
    }

    proptest! {
        #[test]
        fn never_panics(raw in proptest::collection::vec(any::<u8>(), 0..80)) {
            if let Ok(mh) = Multihash::from_bytes_allowing_identity(&raw) {
                prop_assert_eq!(mh.to_bytes(), raw);
            }
        }
    }
}
