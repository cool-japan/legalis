//! Key rings: encryption under a primary key, decryption by key id.

use std::collections::BTreeMap;
use std::fmt;

use super::cipher::{open, seal};
use super::envelope::Envelope;
use super::key::SymmetricKey;
use super::key_id::KeyId;
use crate::error::{CryptoError, Result};

/// A set of named keys with one *primary* key for new encryptions.
///
/// Key rotation: insert the new key and make it primary. Envelopes made
/// under older keys keep decrypting, because [`KeyRing::decrypt`] selects
/// the key by the envelope's key id; [`KeyRing::reencrypt`] moves an
/// envelope to the current primary key, after which the old key can be
/// removed.
///
/// # Example
///
/// ```
/// use legalis_crypto::aead::{AeadAlgorithm, KeyId, KeyRing, SymmetricKey};
///
/// let mut ring = KeyRing::new();
/// ring.insert_primary(KeyId::new("2026-01")?, SymmetricKey::generate(AeadAlgorithm::default())?)?;
/// let old = ring.encrypt(b"data", b"ctx")?;
///
/// ring.insert_primary(KeyId::new("2026-02")?, SymmetricKey::generate(AeadAlgorithm::default())?)?;
/// assert_eq!(ring.decrypt(&old, b"ctx")?, b"data"); // old key still known
///
/// let moved = ring.reencrypt(&old, b"ctx")?;
/// assert_eq!(moved.key_id().as_str(), "2026-02");
/// ring.remove(&KeyId::new("2026-01")?)?;
/// assert!(ring.decrypt(&old, b"ctx").unwrap_err().is_key_not_found());
/// assert_eq!(ring.decrypt(&moved, b"ctx")?, b"data");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Default)]
pub struct KeyRing {
    keys: BTreeMap<KeyId, SymmetricKey>,
    primary: Option<KeyId>,
}

impl KeyRing {
    /// An empty key ring. Encryption returns
    /// [`CryptoError::NotConfigured`] until a primary key is set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when a key with this id is already present
    /// (key ids are never reused for different key material).
    pub fn insert(&mut self, key_id: KeyId, key: SymmetricKey) -> Result<()> {
        if self.keys.contains_key(&key_id) {
            return Err(CryptoError::malformed(
                "key ring",
                format!("key id {key_id} is already present"),
            ));
        }
        self.keys.insert(key_id, key);
        Ok(())
    }

    /// Adds a key and makes it the primary key.
    ///
    /// # Errors
    ///
    /// As for [`KeyRing::insert`].
    pub fn insert_primary(&mut self, key_id: KeyId, key: SymmetricKey) -> Result<()> {
        self.insert(key_id.clone(), key)?;
        self.primary = Some(key_id);
        Ok(())
    }

    /// Makes an existing key the primary key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] when no key has this id.
    pub fn set_primary(&mut self, key_id: &KeyId) -> Result<()> {
        if !self.keys.contains_key(key_id) {
            return Err(CryptoError::KeyNotFound {
                key_id: key_id.to_string(),
            });
        }
        self.primary = Some(key_id.clone());
        Ok(())
    }

    /// Removes a key, returning it.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] when no key has this id;
    /// [`CryptoError::Malformed`] when it is the primary key (make another
    /// key primary first).
    pub fn remove(&mut self, key_id: &KeyId) -> Result<SymmetricKey> {
        if self.primary.as_ref() == Some(key_id) {
            return Err(CryptoError::malformed(
                "key ring",
                "the primary key cannot be removed",
            ));
        }
        self.keys
            .remove(key_id)
            .ok_or_else(|| CryptoError::KeyNotFound {
                key_id: key_id.to_string(),
            })
    }

    /// The primary key id, if one is set.
    #[must_use]
    pub fn primary_key_id(&self) -> Option<&KeyId> {
        self.primary.as_ref()
    }

    /// `true` when a key with this id is present.
    #[must_use]
    pub fn contains(&self, key_id: &KeyId) -> bool {
        self.keys.contains_key(key_id)
    }

    /// The ids of all keys, in order.
    pub fn key_ids(&self) -> impl Iterator<Item = &KeyId> {
        self.keys.keys()
    }

    /// Number of keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// `true` when the ring holds no keys.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    fn primary(&self) -> Result<(&KeyId, &SymmetricKey)> {
        let id = self
            .primary
            .as_ref()
            .ok_or_else(|| CryptoError::NotConfigured {
                what: "primary key of the key ring".into(),
            })?;
        let key = self.keys.get(id).ok_or_else(|| CryptoError::KeyNotFound {
            key_id: id.to_string(),
        })?;
        Ok((id, key))
    }

    /// Encrypts under the primary key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::NotConfigured`] when no primary key is set; otherwise
    /// as for [`super::seal`].
    pub fn encrypt(&self, plaintext: &[u8], associated_data: &[u8]) -> Result<Envelope> {
        let (id, key) = self.primary()?;
        seal(key, id, plaintext, associated_data)
    }

    /// Decrypts with the key named by the envelope.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] when the ring has no such key; otherwise
    /// as for [`super::open`].
    pub fn decrypt(&self, envelope: &Envelope, associated_data: &[u8]) -> Result<Vec<u8>> {
        let id = envelope.key_id();
        let key = self.keys.get(id).ok_or_else(|| CryptoError::KeyNotFound {
            key_id: id.to_string(),
        })?;
        open(key, id, envelope, associated_data)
    }

    /// Decrypts and encrypts again under the current primary key (with a
    /// fresh nonce), keeping the same associated data.
    ///
    /// # Errors
    ///
    /// As for [`KeyRing::decrypt`] and [`KeyRing::encrypt`].
    pub fn reencrypt(&self, envelope: &Envelope, associated_data: &[u8]) -> Result<Envelope> {
        let plaintext = zeroize::Zeroizing::new(self.decrypt(envelope, associated_data)?);
        self.encrypt(&plaintext, associated_data)
    }
}

impl fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyRing")
            .field("key_ids", &self.keys.keys().collect::<Vec<_>>())
            .field("primary", &self.primary)
            .finish()
    }
}
