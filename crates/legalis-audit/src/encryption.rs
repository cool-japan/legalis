//! Encryption at rest for audit records.
//!
//! Records are sealed in a legalis-crypto AEAD envelope (XChaCha20-Poly1305,
//! a fresh random 192-bit nonce per record, versioned and self-describing),
//! with the record id bound as associated data: an encrypted record cannot
//! be presented under another record's id, and any change to the ciphertext,
//! the id or the envelope header makes decryption fail.
//!
//! # Stored form
//!
//! [`EncryptedRecord::ciphertext`] holds the base64 of the envelope bytes
//! and [`EncryptedRecord::nonce`] is empty (the nonce is inside the
//! envelope). Records written by 0.1.6 (raw AES-256-GCM with the 12-byte
//! nonce in `nonce`, no associated data) are still decrypted, read-only;
//! they are never written any more.

use crate::contexts::{RECORD_ENCRYPTION_AAD, RECORD_ENCRYPTION_KEY_ID};
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_crypto::aead::raw::{RawAeadAlgorithm, raw_open};
use legalis_crypto::aead::{AeadAlgorithm, Envelope, KeyId, SymmetricKey, open, seal};
use legalis_crypto::encoding::{base64_decode, base64_encode};
use serde::{Deserialize, Serialize};

/// Encrypted audit record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedRecord {
    /// Base64 of the AEAD envelope (0.1.6: of the raw AES-256-GCM
    /// ciphertext).
    pub ciphertext: String,
    /// Empty for envelopes; base64 of the 12-byte nonce for records written
    /// by 0.1.6.
    pub nonce: String,
    /// Record ID (not encrypted for indexing)
    pub record_id: String,
}

/// Encryption key for audit records (a 256-bit secret, zeroised on drop).
pub struct EncryptionKey {
    /// `None` only when [`EncryptionKey::generate`] could not draw
    /// randomness; every operation then fails.
    key: Option<SymmetricKey>,
}

fn crypto_error(what: &str, e: legalis_crypto::CryptoError) -> AuditError {
    AuditError::StorageError(format!("{what}: {e}"))
}

/// The associated data of a record: the purpose label and the record id.
fn associated_data(record_id: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(RECORD_ENCRYPTION_AAD.len() + 1 + record_id.len());
    aad.extend_from_slice(RECORD_ENCRYPTION_AAD.as_bytes());
    aad.push(0);
    aad.extend_from_slice(record_id.as_bytes());
    aad
}

fn key_id() -> AuditResult<KeyId> {
    KeyId::new(RECORD_ENCRYPTION_KEY_ID).map_err(|e| crypto_error("Invalid key id", e))
}

impl EncryptionKey {
    /// Generates a new random encryption key.
    ///
    /// # Example
    /// ```
    /// use legalis_audit::encryption::EncryptionKey;
    ///
    /// let key = EncryptionKey::try_generate()?;
    /// # Ok::<(), legalis_audit::AuditError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when the operating system's random number
    /// generator is unavailable.
    pub fn try_generate() -> AuditResult<Self> {
        let key = SymmetricKey::generate(AeadAlgorithm::XChaCha20Poly1305)
            .map_err(|e| crypto_error("Key generation failed", e))?;
        Ok(Self { key: Some(key) })
    }

    /// Generates a new random encryption key.
    ///
    /// When no randomness can be drawn this does not invent a key: it logs
    /// the error and returns a key on which every operation fails (and whose
    /// [`EncryptionKey::to_base64`] is empty).
    #[deprecated(
        since = "0.1.7",
        note = "use EncryptionKey::try_generate, which reports a missing random number generator"
    )]
    pub fn generate() -> Self {
        match Self::try_generate() {
            Ok(key) => key,
            Err(e) => {
                tracing::error!("audit encryption key generation failed: {e}");
                Self { key: None }
            }
        }
    }

    fn key(&self) -> AuditResult<&SymmetricKey> {
        self.key.as_ref().ok_or_else(|| {
            AuditError::StorageError(
                "encryption key unusable: it could not be generated (no randomness)".to_string(),
            )
        })
    }

    /// Creates a key from a base64-encoded string.
    ///
    /// # Example
    /// ```
    /// use legalis_audit::encryption::EncryptionKey;
    ///
    /// let key = EncryptionKey::try_generate()?;
    /// let encoded = key.to_base64();
    /// let restored = EncryptionKey::from_base64(&encoded)?;
    /// # Ok::<(), legalis_audit::AuditError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] for text that is not base64 of 32 bytes.
    pub fn from_base64(encoded: &str) -> AuditResult<Self> {
        let key_bytes =
            base64_decode(encoded).map_err(|e| crypto_error("Invalid key encoding", e))?;
        if key_bytes.len() != 32 {
            return Err(AuditError::StorageError(format!(
                "Invalid key length: expected 32 bytes, got {}",
                key_bytes.len()
            )));
        }
        let key = SymmetricKey::from_slice(AeadAlgorithm::XChaCha20Poly1305, &key_bytes)
            .map_err(|e| crypto_error("Invalid key", e))?;
        Ok(Self { key: Some(key) })
    }

    /// Converts the key to a base64-encoded string (empty for a key that
    /// could not be generated).
    ///
    /// # Security Note
    /// Store this key securely! Anyone with this key can decrypt your audit records.
    pub fn to_base64(&self) -> String {
        self.key
            .as_ref()
            .map(|k| base64_encode(k.expose_secret()))
            .unwrap_or_default()
    }

    /// Encrypts an audit record.
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when no nonce can be drawn or the key is
    /// unusable; [`AuditError::SerializationError`] when the record cannot be
    /// serialised.
    pub fn encrypt(&self, record: &AuditRecord) -> AuditResult<EncryptedRecord> {
        let key = self.key()?;
        let plaintext = serde_json::to_vec(record)?;
        let record_id = record.id.to_string();
        let envelope = seal(key, &key_id()?, &plaintext, &associated_data(&record_id))
            .map_err(|e| crypto_error("Encryption failed", e))?;
        Ok(EncryptedRecord {
            ciphertext: base64_encode(&envelope.to_bytes()),
            nonce: String::new(),
            record_id,
        })
    }

    /// Decrypts an encrypted audit record.
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when the ciphertext, the record id or the
    /// envelope was changed, the key is wrong, or the decrypted record's id
    /// is not `record_id`; [`AuditError::SerializationError`] for a
    /// plaintext that is not a record.
    pub fn decrypt(&self, encrypted: &EncryptedRecord) -> AuditResult<AuditRecord> {
        let key = self.key()?;
        let ciphertext = base64_decode(&encrypted.ciphertext)
            .map_err(|e| crypto_error("Invalid ciphertext", e))?;
        let plaintext: Vec<u8> = if encrypted.nonce.is_empty() {
            let envelope = Envelope::from_bytes(&ciphertext)
                .map_err(|e| crypto_error("Invalid envelope", e))?;
            open(
                key,
                &key_id()?,
                &envelope,
                &associated_data(&encrypted.record_id),
            )
            .map_err(|e| crypto_error("Decryption failed", e))?
        } else {
            // Read-only path for records written by 0.1.6: raw AES-256-GCM,
            // 12-byte nonce, no associated data.
            let nonce =
                base64_decode(&encrypted.nonce).map_err(|e| crypto_error("Invalid nonce", e))?;
            if nonce.len() != 12 {
                return Err(AuditError::StorageError(format!(
                    "Invalid nonce length: expected 12 bytes, got {}",
                    nonce.len()
                )));
            }
            raw_open(
                RawAeadAlgorithm::Aes256Gcm,
                key.expose_secret(),
                &nonce,
                &[],
                &ciphertext,
            )
            .map_err(|e| crypto_error("Decryption failed", e))?
            .expose()
            .to_vec()
        };
        let record: AuditRecord = serde_json::from_slice(&plaintext)?;
        if record.id.to_string() != encrypted.record_id {
            return Err(AuditError::StorageError(format!(
                "Decrypted record {} is filed under record id {}",
                record.id, encrypted.record_id
            )));
        }
        Ok(record)
    }
}

/// Batch encryption/decryption operations.
pub struct BatchEncryptor {
    key: EncryptionKey,
}

impl BatchEncryptor {
    /// Creates a new batch encryptor with the given key.
    pub fn new(key: EncryptionKey) -> Self {
        Self { key }
    }

    /// Encrypts multiple records in batch.
    pub fn encrypt_batch(&self, records: &[AuditRecord]) -> AuditResult<Vec<EncryptedRecord>> {
        records.iter().map(|r| self.key.encrypt(r)).collect()
    }

    /// Decrypts multiple records in batch.
    pub fn decrypt_batch(&self, encrypted: &[EncryptedRecord]) -> AuditResult<Vec<AuditRecord>> {
        encrypted.iter().map(|e| self.key.decrypt(e)).collect()
    }

    /// Returns the underlying encryption key.
    pub fn key(&self) -> &EncryptionKey {
        &self.key
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;
    use uuid::Uuid;

    fn create_test_record() -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "statute-1".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        )
    }

    #[test]
    fn test_key_generation() {
        let key = EncryptionKey::try_generate().expect("key");
        let encoded = key.to_base64();
        assert!(!encoded.is_empty());

        let restored = EncryptionKey::from_base64(&encoded).unwrap();
        assert_eq!(key.to_base64(), restored.to_base64());
    }

    #[test]
    fn test_encryption_decryption() {
        let key = EncryptionKey::try_generate().expect("key");
        let record = create_test_record();
        let record_id = record.id;

        let encrypted = key.encrypt(&record).unwrap();
        assert_eq!(encrypted.record_id, record_id.to_string());
        assert!(!encrypted.ciphertext.is_empty());
        assert!(
            encrypted.nonce.is_empty(),
            "the nonce is inside the envelope"
        );

        let decrypted = key.decrypt(&encrypted).unwrap();
        assert_eq!(decrypted.id, record_id);
        assert_eq!(decrypted.statute_id, record.statute_id);
    }

    #[test]
    fn test_encryption_uniqueness() {
        let key = EncryptionKey::try_generate().expect("key");
        let record = create_test_record();

        let encrypted1 = key.encrypt(&record).unwrap();
        let encrypted2 = key.encrypt(&record).unwrap();

        // Different nonces should produce different ciphertexts
        assert_ne!(encrypted1.ciphertext, encrypted2.ciphertext);

        // But both should decrypt to the same record
        let decrypted1 = key.decrypt(&encrypted1).unwrap();
        let decrypted2 = key.decrypt(&encrypted2).unwrap();
        assert_eq!(decrypted1.id, decrypted2.id);
    }

    #[test]
    fn test_wrong_key_fails() {
        let key1 = EncryptionKey::try_generate().expect("key");
        let key2 = EncryptionKey::try_generate().expect("key");
        let record = create_test_record();

        let encrypted = key1.encrypt(&record).unwrap();
        let result = key2.decrypt(&encrypted);

        assert!(result.is_err());
    }

    #[test]
    fn test_batch_encryption() {
        let key = EncryptionKey::try_generate().expect("key");
        let records = vec![
            create_test_record(),
            create_test_record(),
            create_test_record(),
        ];

        let encryptor = BatchEncryptor::new(key);
        let encrypted = encryptor.encrypt_batch(&records).unwrap();
        assert_eq!(encrypted.len(), 3);

        let decrypted = encryptor.decrypt_batch(&encrypted).unwrap();
        assert_eq!(decrypted.len(), 3);

        for (original, decrypted) in records.iter().zip(decrypted.iter()) {
            assert_eq!(original.id, decrypted.id);
            assert_eq!(original.statute_id, decrypted.statute_id);
        }
    }

    #[test]
    fn test_invalid_key_encoding() {
        let result = EncryptionKey::from_base64("not-valid-base64!!!");
        assert!(result.is_err());
    }

    #[test]
    fn test_invalid_key_length() {
        // Too short key
        let short_key = base64_encode(&[0u8; 16]);
        let result = EncryptionKey::from_base64(&short_key);
        assert!(result.is_err());
    }

    #[test]
    fn test_tampered_ciphertext() {
        let key = EncryptionKey::try_generate().expect("key");
        let record = create_test_record();

        let mut encrypted = key.encrypt(&record).unwrap();
        // Tamper with the ciphertext
        encrypted.ciphertext = base64_encode(b"tampered data");

        let result = key.decrypt(&encrypted);
        assert!(result.is_err());
    }
}

#[cfg(test)]
mod envelope_tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use uuid::Uuid;

    fn record() -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "statute-1".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Void { reason: "x".into() },
            None,
        )
    }

    #[test]
    fn a_ciphertext_cannot_be_filed_under_another_record_id() {
        let key = EncryptionKey::try_generate().expect("key");
        let mut encrypted = key.encrypt(&record()).expect("encrypt");
        encrypted.record_id = Uuid::new_v4().to_string();
        assert!(key.decrypt(&encrypted).is_err());
    }

    #[test]
    fn records_written_by_016_still_decrypt() {
        // The 0.1.6 form: raw AES-256-GCM, nonce in its own field, no AAD.
        let key = EncryptionKey::from_base64(&base64_encode(&[7u8; 32])).expect("key");
        let r = record();
        let plaintext = serde_json::to_vec(&r).expect("json");
        let sealed = legalis_crypto::aead::raw::raw_seal_nonce_prefixed(
            RawAeadAlgorithm::Aes256Gcm,
            &[7u8; 32],
            &[],
            &plaintext,
        )
        .expect("seal");
        let (nonce, ciphertext) = sealed.split_at(12);
        let legacy = EncryptedRecord {
            ciphertext: base64_encode(ciphertext),
            nonce: base64_encode(nonce),
            record_id: r.id.to_string(),
        };
        assert_eq!(key.decrypt(&legacy).expect("legacy").id, r.id);
    }
}
