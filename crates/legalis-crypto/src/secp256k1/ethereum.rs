//! Ethereum addresses (EIP-55) and message digests (EIP-191).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::encoding::{hex_decode_array, hex_encode};
use crate::error::{CryptoError, Result};
use crate::hash::keccak256;

/// The EIP-191 `personal_sign` digest (version `0x45`):
/// `keccak256("\x19Ethereum Signed Message:\n" ‖ decimal(len) ‖ message)`.
///
/// # Example
///
/// ```
/// use legalis_crypto::encoding::hex_encode;
/// use legalis_crypto::secp256k1::eip191_personal_digest;
///
/// assert_eq!(
///     hex_encode(&eip191_personal_digest(b"Some data")),
///     "1da44b586eb0729ff70a73c326926f6ed5a25f5b056e7f47fbc6e58d86871655"
/// );
/// ```
#[must_use]
pub fn eip191_personal_digest(message: &[u8]) -> [u8; 32] {
    let mut data = Vec::with_capacity(message.len() + 48);
    data.extend_from_slice(b"\x19Ethereum Signed Message:\n");
    data.extend_from_slice(message.len().to_string().as_bytes());
    data.extend_from_slice(message);
    keccak256(&data).into_bytes()
}

/// A 20-byte Ethereum account address.
///
/// Displayed with the EIP-55 mixed-case checksum. Parsing requires the
/// `0x` prefix and 40 hex digits; all-lowercase and all-uppercase input
/// carries no checksum and is accepted, mixed-case input must match the
/// checksum exactly.
///
/// # Example
///
/// ```
/// use legalis_crypto::secp256k1::EthereumAddress;
///
/// let a: EthereumAddress = "0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed".parse()?;
/// assert_eq!(a.to_string(), "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed");
/// assert!("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAeD".parse::<EthereumAddress>().is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EthereumAddress([u8; 20]);

impl EthereumAddress {
    /// Wraps 20 address bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }

    /// The address bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 20] {
        &self.0
    }

    pub(crate) fn from_uncompressed_point(point: &[u8; 65]) -> Self {
        let digest = keccak256(&point[1..]).into_bytes();
        let mut out = [0u8; 20];
        out.copy_from_slice(&digest[12..]);
        Self(out)
    }

    /// The EIP-55 checksummed text, `0x` followed by 40 mixed-case digits.
    #[must_use]
    pub fn to_checksum_string(&self) -> String {
        let lower = hex_encode(&self.0);
        let hash = keccak256(lower.as_bytes()).into_bytes();
        let mut out = String::with_capacity(42);
        out.push_str("0x");
        for (i, c) in lower.chars().enumerate() {
            let nibble = (hash[i / 2] >> (if i % 2 == 0 { 4 } else { 0 })) & 0x0f;
            if c.is_ascii_alphabetic() && nibble >= 8 {
                out.push(c.to_ascii_uppercase());
            } else {
                out.push(c);
            }
        }
        out
    }
}

impl fmt::Display for EthereumAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_checksum_string())
    }
}

impl fmt::Debug for EthereumAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EthereumAddress({self})")
    }
}

impl FromStr for EthereumAddress {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        let digits = s
            .strip_prefix("0x")
            .ok_or_else(|| CryptoError::malformed("Ethereum address", "missing 0x prefix"))?;
        if digits.len() != 40 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CryptoError::malformed(
                "Ethereum address",
                "expected 40 hex digits",
            ));
        }
        let address = Self(hex_decode_array::<20>(digits)?);
        let has_lower = digits.bytes().any(|b| b.is_ascii_lowercase());
        let has_upper = digits.bytes().any(|b| b.is_ascii_uppercase());
        if has_lower && has_upper && address.to_checksum_string()[2..] != *digits {
            return Err(CryptoError::malformed(
                "Ethereum address",
                "EIP-55 checksum mismatch",
            ));
        }
        Ok(address)
    }
}

impl Serialize for EthereumAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_checksum_string())
    }
}

impl<'de> Deserialize<'de> for EthereumAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}
