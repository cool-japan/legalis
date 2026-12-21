//! The fixed-size digest newtype.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use subtle::ConstantTimeEq;

use crate::encoding;
use crate::error::{CryptoError, Result};

/// A fixed-size hash output of `N` bytes.
///
/// * `Display` and `serde` use lowercase hex.
/// * `==` is constant-time, so a digest used as an authenticator (for
///   example a commitment opened by an untrusted party) does not leak the
///   position of the first differing byte.
/// * `Ord` and `Hash` are byte-wise, so digests can be map keys.
///
/// # Example
///
/// ```
/// use legalis_crypto::hash::{sha256, Digest};
///
/// let d = sha256(b"");
/// let text = d.to_string();
/// assert_eq!(text, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
/// assert_eq!(text.parse::<Digest<32>>()?, d);
/// assert_eq!(serde_json::to_string(&d).unwrap(), format!("\"{text}\""));
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Copy, PartialOrd, Ord)]
pub struct Digest<const N: usize>([u8; N]);

impl<const N: usize> Digest<N> {
    /// Number of bytes.
    pub const LEN: usize = N;

    /// Wraps raw digest bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; N]) -> Self {
        Self(bytes)
    }

    /// Copies a digest out of a slice of exactly `N` bytes.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `bytes.len() != N`.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let arr: [u8; N] = bytes.try_into().map_err(|_| {
            CryptoError::malformed(
                "digest",
                format!("expected {N} bytes, found {}", bytes.len()),
            )
        })?;
        Ok(Self(arr))
    }

    /// Parses hex (either case) of exactly `2 * N` digits.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] on a bad digit or wrong length.
    pub fn from_hex(text: &str) -> Result<Self> {
        encoding::hex_decode_array::<N>(text).map(Self)
    }

    /// The raw bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; N] {
        &self.0
    }

    /// Consumes the digest, returning the raw bytes.
    #[must_use]
    pub const fn into_bytes(self) -> [u8; N] {
        self.0
    }

    /// Lowercase hex.
    #[must_use]
    pub fn to_hex(&self) -> String {
        encoding::hex_encode(&self.0)
    }
}

impl<const N: usize> PartialEq for Digest<N> {
    fn eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl<const N: usize> Eq for Digest<N> {}

impl<const N: usize> std::hash::Hash for Digest<N> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl<const N: usize> AsRef<[u8]> for Digest<N> {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl<const N: usize> From<[u8; N]> for Digest<N> {
    fn from(bytes: [u8; N]) -> Self {
        Self(bytes)
    }
}

impl<const N: usize> fmt::Display for Digest<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl<const N: usize> fmt::Debug for Digest<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest<{N}>({})", self.to_hex())
    }
}

impl<const N: usize> FromStr for Digest<N> {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        Self::from_hex(s)
    }
}

impl<const N: usize> Serialize for Digest<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de, const N: usize> Deserialize<'de> for Digest<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct HexVisitor<const M: usize>;

        impl<const M: usize> Visitor<'_> for HexVisitor<M> {
            type Value = Digest<M>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a hex string of {} digits", M * 2)
            }

            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Digest<M>, E> {
                Digest::<M>::from_hex(v).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(HexVisitor::<N>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_serde_round_trip() {
        let d = Digest::<4>::from_bytes([0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(d.to_string(), "deadbeef");
        assert_eq!(format!("{d:?}"), "Digest<4>(deadbeef)");
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, "\"deadbeef\"");
        let back: Digest<4> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);
        assert!(serde_json::from_str::<Digest<4>>("\"deadbe\"").is_err());
        assert!(serde_json::from_str::<Digest<4>>("\"deadbeefzz\"").is_err());
        assert!(serde_json::from_str::<Digest<4>>("12").is_err());
    }

    #[test]
    fn from_slice_checks_length() {
        assert!(Digest::<32>::from_slice(&[0u8; 31]).is_err());
        assert!(Digest::<32>::from_slice(&[0u8; 32]).is_ok());
    }

    #[test]
    fn equality_and_ordering() {
        let a = Digest::<2>::from_bytes([1, 2]);
        let b = Digest::<2>::from_bytes([1, 3]);
        assert_ne!(a, b);
        assert!(a < b);
        assert_eq!(a, Digest::from([1, 2]));
    }
}
