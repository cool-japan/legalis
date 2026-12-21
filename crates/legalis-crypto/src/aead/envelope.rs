//! The versioned, self-describing AEAD envelope.

use std::fmt;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

use super::algorithm::{AeadAlgorithm, TAG_LEN};
use super::key_id::KeyId;
use crate::encoding::{base64url_decode, base64url_encode};
use crate::error::{CryptoError, Result};
use crate::hash::frame;

/// The four magic bytes that start every envelope: `"LGAE"`.
pub const ENVELOPE_MAGIC: [u8; 4] = *b"LGAE";
/// The envelope format version written by this crate.
pub const ENVELOPE_VERSION: u8 = 1;
/// Domain tag of the associated-data binding.
const AAD_TAG: &[u8] = b"legalis-crypto/aead/envelope/v1";

/// An encrypted message: algorithm, key id and nonce travel with the
/// ciphertext, so the message can be decrypted (and its key rotated) without
/// out-of-band metadata.
///
/// # Byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGAE"` (`4c 47 41 45`) |
/// | 4 | 1 | format version, `0x01` |
/// | 5 | 1 | algorithm id ([`AeadAlgorithm::id`]: `0x01` XChaCha20-Poly1305, `0x02` AES-256-GCM) |
/// | 6 | 1 | key id length `L`, 1..=64 |
/// | 7 | `L` | key id, ASCII `A-Z a-z 0-9 . _ : -` |
/// | 7+L | `N` | nonce (`N` = 24 or 12, by algorithm) |
/// | 7+L+N | ≥16 | ciphertext followed by the 16-byte tag |
///
/// The *header* is every byte before the ciphertext. The AEAD's associated
/// data is `F("legalis-crypto/aead/envelope/v1") || F(header) ||
/// F(caller associated data)` with `F(x) = u64be(len(x)) || x`, so the
/// version, algorithm, key id and nonce are all authenticated, and the
/// caller's associated data (for example a record id) is bound to the
/// ciphertext: decrypting with different associated data fails.
///
/// The text form ([`Envelope::to_base64url`], `Display`, serde) is the
/// unpadded base64url of these bytes.
///
/// # Example
///
/// ```
/// use legalis_crypto::aead::{AeadAlgorithm, Envelope, KeyId, KeyRing, SymmetricKey};
///
/// let mut ring = KeyRing::new();
/// ring.insert_primary(KeyId::new("k1")?, SymmetricKey::generate(AeadAlgorithm::default())?)?;
/// let env = ring.encrypt(b"secret", b"record-42")?;
/// let text = env.to_base64url();
/// let parsed = Envelope::from_base64url(&text)?;
/// assert_eq!(parsed.key_id().as_str(), "k1");
/// assert_eq!(ring.decrypt(&parsed, b"record-42")?, b"secret");
/// assert!(ring.decrypt(&parsed, b"record-43").is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Envelope {
    algorithm: AeadAlgorithm,
    key_id: KeyId,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

impl Envelope {
    pub(crate) fn new(
        algorithm: AeadAlgorithm,
        key_id: KeyId,
        nonce: Vec<u8>,
        ciphertext: Vec<u8>,
    ) -> Self {
        Self {
            algorithm,
            key_id,
            nonce,
            ciphertext,
        }
    }

    /// The format version (always [`ENVELOPE_VERSION`] for parsed values).
    #[must_use]
    pub fn version(&self) -> u8 {
        ENVELOPE_VERSION
    }

    /// The AEAD algorithm.
    #[must_use]
    pub fn algorithm(&self) -> AeadAlgorithm {
        self.algorithm
    }

    /// The identifier of the key that encrypted this envelope.
    #[must_use]
    pub fn key_id(&self) -> &KeyId {
        &self.key_id
    }

    /// The nonce.
    #[must_use]
    pub fn nonce(&self) -> &[u8] {
        &self.nonce
    }

    /// Ciphertext followed by the tag.
    #[must_use]
    pub fn ciphertext(&self) -> &[u8] {
        &self.ciphertext
    }

    /// The header bytes (everything before the ciphertext).
    pub(crate) fn header(&self) -> Vec<u8> {
        let id = self.key_id.as_str().as_bytes();
        let mut h = Vec::with_capacity(7 + id.len() + self.nonce.len());
        h.extend_from_slice(&ENVELOPE_MAGIC);
        h.push(ENVELOPE_VERSION);
        h.push(self.algorithm.id());
        // KeyId guarantees 1..=64 bytes, so the length fits in a u8.
        h.push(id.len() as u8);
        h.extend_from_slice(id);
        h.extend_from_slice(&self.nonce);
        h
    }

    /// The associated data actually given to the AEAD.
    pub(crate) fn bound_aad(&self, associated_data: &[u8]) -> Vec<u8> {
        let header = self.header();
        let mut aad = Vec::with_capacity(24 + AAD_TAG.len() + header.len() + associated_data.len());
        frame(&mut aad, AAD_TAG);
        frame(&mut aad, &header);
        frame(&mut aad, associated_data);
        aad
    }

    /// Serialises to bytes (layout above).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.header();
        out.extend_from_slice(&self.ciphertext);
        out
    }

    /// Parses bytes, checking every length.
    ///
    /// # Errors
    ///
    /// * [`CryptoError::Malformed`]: bad magic, truncated input, bad key id,
    ///   ciphertext shorter than the tag;
    /// * [`CryptoError::UnsupportedVersion`]: a version other than 1;
    /// * [`CryptoError::UnsupportedAlgorithm`]: an unknown algorithm id.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let what = "AEAD envelope";
        let truncated = || CryptoError::malformed(what, "truncated");
        let (magic, rest) = bytes.split_at_checked(4).ok_or_else(truncated)?;
        if magic != ENVELOPE_MAGIC {
            return Err(CryptoError::malformed(what, "bad magic bytes"));
        }
        let (&version, rest) = rest.split_first().ok_or_else(truncated)?;
        if version != ENVELOPE_VERSION {
            return Err(CryptoError::UnsupportedVersion {
                what: "AEAD envelope",
                version: u32::from(version),
            });
        }
        let (&alg_id, rest) = rest.split_first().ok_or_else(truncated)?;
        let algorithm = AeadAlgorithm::from_id(alg_id)?;
        let (&id_len, rest) = rest.split_first().ok_or_else(truncated)?;
        let (id, rest) = rest
            .split_at_checked(usize::from(id_len))
            .ok_or_else(truncated)?;
        let key_id = KeyId::from_bytes(id)?;
        let (nonce, ciphertext) = rest
            .split_at_checked(algorithm.nonce_len())
            .ok_or_else(truncated)?;
        if ciphertext.len() < TAG_LEN {
            return Err(CryptoError::malformed(
                what,
                "ciphertext shorter than the tag",
            ));
        }
        Ok(Self {
            algorithm,
            key_id,
            nonce: nonce.to_vec(),
            ciphertext: ciphertext.to_vec(),
        })
    }

    /// Unpadded base64url of [`Envelope::to_bytes`].
    #[must_use]
    pub fn to_base64url(&self) -> String {
        base64url_encode(&self.to_bytes())
    }

    /// Parses the text form.
    ///
    /// # Errors
    ///
    /// As for [`crate::encoding::base64url_decode`] and
    /// [`Envelope::from_bytes`].
    pub fn from_base64url(text: &str) -> Result<Self> {
        Self::from_bytes(&base64url_decode(text)?)
    }
}

impl fmt::Display for Envelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_base64url())
    }
}

impl fmt::Debug for Envelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Envelope")
            .field("algorithm", &self.algorithm)
            .field("key_id", &self.key_id)
            .field("ciphertext_len", &self.ciphertext.len())
            .finish_non_exhaustive()
    }
}

impl Serialize for Envelope {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_base64url())
    }
}

impl<'de> Deserialize<'de> for Envelope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct EnvelopeVisitor;

        impl Visitor<'_> for EnvelopeVisitor {
            type Value = Envelope;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a base64url AEAD envelope")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Envelope, E> {
                Envelope::from_base64url(v).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(EnvelopeVisitor)
    }
}
