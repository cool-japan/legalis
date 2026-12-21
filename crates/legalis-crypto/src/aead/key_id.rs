//! Key identifiers.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

use crate::error::{CryptoError, Result};

/// Maximum key identifier length in bytes.
pub const MAX_KEY_ID_LEN: usize = 64;

/// A public label naming a key: 1 to 64 bytes of `A-Z a-z 0-9 . _ : -`.
///
/// Key identifiers are written into envelopes in clear and select the
/// decryption key during rotation, so they must never contain secret
/// material. A common scheme is `<purpose>:<yyyy-mm>` or
/// `<purpose>:<serial>`.
///
/// # Example
///
/// ```
/// use legalis_crypto::aead::KeyId;
///
/// let id = KeyId::new("records:2026-12")?;
/// assert_eq!(id.as_str(), "records:2026-12");
/// assert!(KeyId::new("has space").is_err());
/// assert!(KeyId::new("").is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyId(String);

impl KeyId {
    /// Validates and wraps a key identifier.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when empty, longer than
    /// [`MAX_KEY_ID_LEN`], or containing a character outside the allowed set.
    pub fn new(id: impl Into<String>) -> Result<Self> {
        let id = id.into();
        validate(id.as_bytes())?;
        Ok(Self(id))
    }

    /// Parses the raw bytes found in an envelope.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self> {
        validate(bytes)?;
        let s = std::str::from_utf8(bytes)
            .map_err(|_| CryptoError::malformed("key id", "not UTF-8"))?;
        Ok(Self(s.to_owned()))
    }

    /// The identifier text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn validate(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > MAX_KEY_ID_LEN {
        return Err(CryptoError::malformed(
            "key id",
            format!("must be 1..={MAX_KEY_ID_LEN} bytes, found {}", bytes.len()),
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err(CryptoError::malformed(
            "key id",
            "allowed characters are A-Z a-z 0-9 . _ : -",
        ));
    }
    Ok(())
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId({})", self.0)
    }
}

impl FromStr for KeyId {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        KeyId::new(s)
    }
}

impl AsRef<str> for KeyId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Serialize for KeyId {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for KeyId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct KeyIdVisitor;

        impl Visitor<'_> for KeyIdVisitor {
            type Value = KeyId;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a key id of 1..=64 characters from A-Z a-z 0-9 . _ : -")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<KeyId, E> {
                KeyId::new(v).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(KeyIdVisitor)
    }
}
