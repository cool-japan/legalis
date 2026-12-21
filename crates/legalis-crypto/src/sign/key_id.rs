//! Public-key identifiers shared by [`crate::sign`], [`crate::kem`] and
//! [`crate::keystore`].

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

use crate::encoding::{hex_decode_array, hex_encode, is_lower_hex};
use crate::error::{CryptoError, Result};
use crate::hash::Transcript;

/// Domain of the key-identifier transcript.
pub(crate) const KEY_ID_DOMAIN: &str = "legalis-crypto/public-key-id/v1";

/// The identifier of a public key: a SHA-256 digest of its encoding.
///
/// `id = Transcript(SHA-256, "legalis-crypto/public-key-id/v1")` with the
/// single field `public-key` = the complete encoded public key (magic,
/// version, algorithm and key material, see [`crate::sign::PublicKey`] and
/// [`crate::kem::RecipientPublicKey`]). Because the encoding starts with a
/// kind-specific magic, a signing key and an encryption key never share an
/// id, and two algorithms over the same bytes never collide.
///
/// The text form is 64 lowercase hex digits (`Display`, `FromStr`, serde).
/// It is a public value: safe to log, to put in file names and in JWT `kid`
/// headers. A key id is also a valid [`crate::aead::KeyId`].
///
/// # Example
///
/// ```
/// use legalis_crypto::sign::{PublicKeyId, SignatureAlgorithm, SigningKey};
///
/// let key = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
/// let id = key.key_id();
/// assert_eq!(id.to_string().len(), 64);
/// assert_eq!(id.to_string().parse::<PublicKeyId>()?, id);
/// assert_eq!(key.public_key().key_id(), id);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKeyId([u8; 32]);

impl PublicKeyId {
    /// The id of an encoded public key.
    pub(crate) fn of_encoding(encoded_public_key: &[u8]) -> Result<Self> {
        let mut t = Transcript::new(KEY_ID_DOMAIN)?;
        t.append("public-key", encoded_public_key);
        Ok(Self(t.finalize_sha256()?.into_bytes()))
    }

    /// Wraps 32 digest bytes (for example read from a signature).
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The 32 digest bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The 64-digit lowercase hex form.
    #[must_use]
    pub fn to_hex(&self) -> String {
        hex_encode(&self.0)
    }

    /// The same identifier as an [`crate::aead::KeyId`] label.
    ///
    /// # Errors
    ///
    /// Never in practice (64 hex digits are a valid label); the `Result`
    /// mirrors [`crate::aead::KeyId::new`].
    pub fn to_aead_key_id(&self) -> Result<crate::aead::KeyId> {
        crate::aead::KeyId::new(self.to_hex())
    }
}

impl fmt::Display for PublicKeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for PublicKeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKeyId({})", self.to_hex())
    }
}

impl FromStr for PublicKeyId {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        // One canonical text form: uppercase is rejected, as for
        // `PrefixedDigest`, so equal ids always compare equal as text.
        if !is_lower_hex(s) {
            return Err(CryptoError::malformed(
                "public key id",
                "must be 64 lowercase hex digits",
            ));
        }
        Ok(Self(hex_decode_array::<32>(s)?))
    }
}

impl Serialize for PublicKeyId {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for PublicKeyId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = PublicKeyId;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("64 lowercase hex digits")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<PublicKeyId, E> {
                v.parse().map_err(E::custom)
            }
        }
        deserializer.deserialize_str(V)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_forms_are_strict() {
        let id = PublicKeyId::of_encoding(b"LGVK\x01\x01abc").unwrap();
        let text = id.to_string();
        assert_eq!(text.parse::<PublicKeyId>().unwrap(), id);
        assert!(text.to_uppercase().parse::<PublicKeyId>().is_err());
        assert!(text[..62].parse::<PublicKeyId>().is_err());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<PublicKeyId>(&json).unwrap(), id);
        assert_eq!(id.to_aead_key_id().unwrap().as_str(), text);
        assert_ne!(PublicKeyId::of_encoding(b"x").unwrap(), id);
    }
}
