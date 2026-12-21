//! Hash algorithm identifiers and one-shot hashing.

use std::fmt;
use std::str::FromStr;

use oxicrypto_hash::{Blake3, Sha3_256, Sha256, Sha512};
use serde::{Deserialize, Serialize};

use super::Digest;
use crate::error::{CryptoError, Result};

/// The hash algorithms offered by this crate.
///
/// The string names (used in [`super::PrefixedDigest`] and in serde) are
/// stable and lowercase: `sha256`, `sha512`, `sha3-256`, `keccak256`,
/// `blake3`.
///
/// # Example
///
/// ```
/// use legalis_crypto::HashAlgorithm;
///
/// let alg: HashAlgorithm = "sha3-256".parse()?;
/// assert_eq!(alg, HashAlgorithm::Sha3_256);
/// assert_eq!(alg.output_len(), 32);
/// assert!("md5".parse::<HashAlgorithm>().is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[non_exhaustive]
pub enum HashAlgorithm {
    /// SHA-256 (FIPS 180-4).
    #[serde(rename = "sha256")]
    Sha256,
    /// SHA-512 (FIPS 180-4).
    #[serde(rename = "sha512")]
    Sha512,
    /// SHA3-256 (FIPS 202).
    #[serde(rename = "sha3-256")]
    Sha3_256,
    /// Keccak-256 as used by Ethereum: the original Keccak submission's
    /// padding (`0x01`), which differs from FIPS 202 SHA3-256 (`0x06`).
    #[serde(rename = "keccak256")]
    Keccak256,
    /// BLAKE3 with its default 32-byte output.
    #[serde(rename = "blake3")]
    Blake3,
}

impl HashAlgorithm {
    /// Every algorithm, in a stable order.
    pub const ALL: [HashAlgorithm; 5] = [
        HashAlgorithm::Sha256,
        HashAlgorithm::Sha512,
        HashAlgorithm::Sha3_256,
        HashAlgorithm::Keccak256,
        HashAlgorithm::Blake3,
    ];

    /// The stable lowercase name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            HashAlgorithm::Sha256 => "sha256",
            HashAlgorithm::Sha512 => "sha512",
            HashAlgorithm::Sha3_256 => "sha3-256",
            HashAlgorithm::Keccak256 => "keccak256",
            HashAlgorithm::Blake3 => "blake3",
        }
    }

    /// Digest length in bytes.
    #[must_use]
    pub const fn output_len(self) -> usize {
        match self {
            HashAlgorithm::Sha512 => 64,
            HashAlgorithm::Sha256
            | HashAlgorithm::Sha3_256
            | HashAlgorithm::Keccak256
            | HashAlgorithm::Blake3 => 32,
        }
    }
}

impl fmt::Display for HashAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for HashAlgorithm {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        HashAlgorithm::ALL
            .into_iter()
            .find(|a| a.name() == s)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: s.to_owned().into(),
            })
    }
}

/// SHA-256 of `data`.
///
/// ```
/// assert_eq!(legalis_crypto::hash::sha256(b"abc").to_hex(),
///     "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
/// ```
#[must_use]
pub fn sha256(data: &[u8]) -> Digest<32> {
    Digest::from_bytes(Sha256.hash_fixed(data))
}

/// SHA-512 of `data`.
#[must_use]
pub fn sha512(data: &[u8]) -> Digest<64> {
    Digest::from_bytes(Sha512.hash_fixed(data))
}

/// SHA3-256 (FIPS 202) of `data`.
#[must_use]
pub fn sha3_256(data: &[u8]) -> Digest<32> {
    Digest::from_bytes(Sha3_256.hash_fixed(data))
}

/// Keccak-256 (the Ethereum variant, not SHA3-256) of `data`.
///
/// ```
/// // The function selector of ERC-20 `transfer(address,uint256)`.
/// let d = legalis_crypto::hash::keccak256(b"transfer(address,uint256)");
/// assert_eq!(&d.to_hex()[..8], "a9059cbb");
/// ```
#[must_use]
pub fn keccak256(data: &[u8]) -> Digest<32> {
    use sha3::Digest as _;
    let out: [u8; 32] = sha3::Keccak256::digest(data).into();
    Digest::from_bytes(out)
}

/// BLAKE3 (32-byte output) of `data`.
#[must_use]
pub fn blake3(data: &[u8]) -> Digest<32> {
    Digest::from_bytes(Blake3.hash_fixed(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for alg in HashAlgorithm::ALL {
            assert_eq!(alg.name().parse::<HashAlgorithm>().unwrap(), alg);
            let json = serde_json::to_string(&alg).unwrap();
            assert_eq!(json, format!("\"{}\"", alg.name()));
            assert_eq!(serde_json::from_str::<HashAlgorithm>(&json).unwrap(), alg);
        }
        assert!(
            "SHA256"
                .parse::<HashAlgorithm>()
                .unwrap_err()
                .is_unsupported()
        );
    }
}
