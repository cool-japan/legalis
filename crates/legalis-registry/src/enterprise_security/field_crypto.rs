//! Field-level encryption with legalis-crypto AEAD envelopes.
//!
//! A value is sealed with associated data
//! `F(FIELD_ENCRYPTION) || F(field name) || F(key id)` (`F(x) = u64be(len(x))
//! || x`), so it opens only for the field and key it was sealed for:
//!
//! - with a key ring ([`FieldEncryptionManager::with_key_ring`]) under the
//!   ring's primary key, as a legalis-crypto `LGAE` envelope (algorithm,
//!   key id and nonce authenticated in its header); older keys of the ring
//!   still open what they sealed, so rotation is: insert a new primary key,
//!   then [`FieldEncryptionManager::reencrypt_field_for`];
//! - with an [`HsmClient`] ([`FieldEncryptionManager::with_hsm`]) under its
//!   AES key `config.key_id`.

use legalis_core::clock::Clock;
use legalis_crypto::aead::{AeadAlgorithm, Envelope, KeyId, KeyRing, SymmetricKey};
use legalis_crypto::encoding::{base64_decode, base64_encode};

use super::*;
use crate::crypto_contexts::FIELD_ENCRYPTION;
use crate::error::{ServiceError, ServiceResult};

/// The error text of the deprecated `decrypt_field`.
pub(super) const DECRYPT_FIELD_REFUSED: &str = "invalid input: decrypt_field cannot check which \
     field a value was sealed for; use FieldEncryptionManager::decrypt_field_for";

/// The 0.1.6 "ciphertext" prefix and "iv" (the value was stored in clear).
const LEGACY_PREFIX: &str = "encrypted_";
const LEGACY_IV: &str = "random_iv";

fn frame(out: &mut Vec<u8>, part: &[u8]) {
    out.extend_from_slice(&(part.len() as u64).to_be_bytes());
    out.extend_from_slice(part);
}

/// The associated data binding a sealed value to its field and key.
pub(super) fn field_aad(field_name: &str, key_id: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(FIELD_ENCRYPTION.len() + field_name.len() + key_id.len() + 24);
    frame(&mut out, FIELD_ENCRYPTION.as_bytes());
    frame(&mut out, field_name.as_bytes());
    frame(&mut out, key_id.as_bytes());
    out
}

/// The AEAD named by a configured algorithm string.
fn algorithm_of(name: &str) -> ServiceResult<AeadAlgorithm> {
    let normalized: String = name
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .flat_map(char::to_lowercase)
        .collect();
    match normalized.as_str() {
        "aes256gcm" => Ok(AeadAlgorithm::Aes256Gcm),
        "xchacha20poly1305" => Ok(AeadAlgorithm::XChaCha20Poly1305),
        _ => Err(ServiceError::unsupported(format!(
            "field encryption algorithm `{name}` (available: AES-256-GCM, XChaCha20-Poly1305)"
        ))),
    }
}

impl FieldEncryptionManager {
    /// Seal with the keys of `ring`: its primary key encrypts, every key in
    /// it decrypts (replacing an HSM set earlier).
    pub fn with_key_ring(mut self, ring: KeyRing) -> Self {
        self.key_ring = Some(Arc::new(Mutex::new(ring)));
        self.hsm_client = None;
        self
    }

    /// Take `encrypted_at` timestamps from `clock` instead of the system
    /// clock.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Add `key` to the key ring as its new primary key (key rotation);
    /// the previous keys stay for decryption.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a key ring; the ring's
    /// errors (a key id that is already present).
    pub fn rotate_key(&self, key_id: KeyId, key: SymmetricKey) -> ServiceResult<()> {
        let ring = self
            .key_ring
            .as_ref()
            .ok_or_else(|| ServiceError::not_configured("field encryption key ring"))?;
        lock(ring).insert_primary(key_id, key)?;
        Ok(())
    }

    /// Whether `encrypted` is older than the rotation period
    /// (`key_rotation_days`) at `now`.
    pub fn is_due_for_rotation_at(&self, encrypted: &EncryptedField, now: DateTime<Utc>) -> bool {
        let period = chrono::Duration::days(i64::from(self.config.key_rotation_days));
        encrypted
            .encrypted_at
            .checked_add_signed(period)
            .is_none_or(|due| due <= now)
    }

    /// Seal `value` for `field_name`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a field that is not configured
    /// for encryption; [`ServiceError::NotConfigured`] without a key (or a
    /// key ring without a primary key); [`ServiceError::Unsupported`] for
    /// an unknown algorithm or a key whose algorithm is not the configured
    /// one; the key back end's errors.
    pub fn try_encrypt_field(
        &self,
        field_name: &str,
        value: &str,
    ) -> ServiceResult<EncryptedField> {
        if !self.should_encrypt(field_name) {
            return Err(ServiceError::invalid(format!(
                "Field not configured for encryption: {field_name}"
            )));
        }
        let algorithm = algorithm_of(&self.config.algorithm)?;
        let (key_id, sealed, nonce) = if let Some(ring) = &self.key_ring {
            let ring = lock(ring);
            let key_id = ring
                .primary_key_id()
                .ok_or_else(|| ServiceError::not_configured("primary key of the field key ring"))?
                .as_str()
                .to_string();
            let envelope = ring.encrypt(value.as_bytes(), &field_aad(field_name, &key_id))?;
            if envelope.algorithm() != algorithm {
                return Err(ServiceError::unsupported(format!(
                    "the primary key `{key_id}` is a {} key, the configuration asks for {}",
                    envelope.algorithm(),
                    self.config.algorithm
                )));
            }
            let nonce = envelope.nonce().to_vec();
            (key_id, envelope.to_bytes(), Some(nonce))
        } else if let Some(hsm) = &self.hsm_client {
            let key_id = self.config.key_id.clone();
            self.check_hsm_key(hsm, algorithm)?;
            let sealed = hsm.try_encrypt_with_aad(
                &key_id,
                value.as_bytes(),
                &field_aad(field_name, &key_id),
            )?;
            let nonce = HsmClient::envelope_nonce(&sealed);
            (key_id, sealed, nonce)
        } else {
            return Err(ServiceError::not_configured(
                "field encryption key (FieldEncryptionManager::with_key_ring or with_hsm)",
            ));
        };
        Ok(EncryptedField {
            algorithm: self.config.algorithm.clone(),
            key_id,
            ciphertext: base64_encode(&sealed),
            iv: nonce.map(|n| base64_encode(&n)).unwrap_or_default(),
            encrypted_at: self.clock.now(),
        })
    }

    fn check_hsm_key(&self, hsm: &HsmClient, algorithm: AeadAlgorithm) -> ServiceResult<()> {
        match hsm.key_type_of(&self.config.key_id) {
            None => Err(ServiceError::not_configured(format!(
                "HSM key `{}` for field encryption",
                self.config.key_id
            ))),
            Some(HsmKeyType::AES) if algorithm == AeadAlgorithm::Aes256Gcm => Ok(()),
            Some(HsmKeyType::AES) => Err(ServiceError::unsupported(format!(
                "HSM AES keys seal with AES-256-GCM, the configuration asks for {}",
                self.config.algorithm
            ))),
            Some(other) => Err(ServiceError::invalid(format!(
                "HSM key `{}` is an {other:?} key; field encryption needs an AES key",
                self.config.key_id
            ))),
        }
    }

    /// Open `encrypted`, which must have been sealed for `field_name`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Integrity`] when the value was sealed for another
    /// field or key, was altered, or its `iv` does not match its envelope;
    /// [`ServiceError::InvalidInput`] for malformed text or another
    /// algorithm; [`ServiceError::NotConfigured`] without a key.
    pub fn decrypt_field_for(
        &self,
        field_name: &str,
        encrypted: &EncryptedField,
    ) -> ServiceResult<String> {
        if algorithm_of(&encrypted.algorithm)? != algorithm_of(&self.config.algorithm)? {
            return Err(ServiceError::invalid(format!(
                "the value was sealed with {}, this manager uses {}",
                encrypted.algorithm, self.config.algorithm
            )));
        }
        let sealed = base64_decode(&encrypted.ciphertext)
            .map_err(|_| ServiceError::invalid("the ciphertext is not base64"))?;
        if let Some(nonce) = HsmClient::envelope_nonce(&sealed)
            && !encrypted.iv.is_empty()
            && encrypted.iv != base64_encode(&nonce)
        {
            return Err(ServiceError::Integrity(
                "the iv does not match the envelope's nonce".to_string(),
            ));
        }
        let aad = field_aad(field_name, &encrypted.key_id);
        let plaintext = if let Some(ring) = &self.key_ring {
            let envelope = Envelope::from_bytes(&sealed)
                .map_err(|_| ServiceError::invalid("the ciphertext is not an AEAD envelope"))?;
            if envelope.key_id().as_str() != encrypted.key_id {
                return Err(ServiceError::Integrity(
                    "the key id does not match the envelope".to_string(),
                ));
            }
            lock(ring)
                .decrypt(&envelope, &aad)
                .map_err(|err| integrity(&err))?
        } else if let Some(hsm) = &self.hsm_client {
            hsm.try_decrypt_with_aad(&encrypted.key_id, &sealed, &aad)
                .map_err(|err| match err {
                    ServiceError::Crypto(inner) => integrity(&inner),
                    other => other,
                })?
        } else {
            return Err(ServiceError::not_configured(
                "field encryption key (FieldEncryptionManager::with_key_ring or with_hsm)",
            ));
        };
        String::from_utf8(plaintext)
            .map_err(|_| ServiceError::Integrity("the plaintext is not UTF-8".to_string()))
    }

    /// Open `encrypted` and seal it again under the current primary key of
    /// the ring (or the configured HSM key), for key rotation.
    ///
    /// # Errors
    ///
    /// As for [`FieldEncryptionManager::decrypt_field_for`] and
    /// [`FieldEncryptionManager::try_encrypt_field`].
    pub fn reencrypt_field_for(
        &self,
        field_name: &str,
        encrypted: &EncryptedField,
    ) -> ServiceResult<EncryptedField> {
        let value = self.decrypt_field_for(field_name, encrypted)?;
        self.try_encrypt_field(field_name, &value)
    }

    /// Read a value written by 0.1.6, whose `encrypt_field` did not
    /// encrypt: it stored `encrypted_<value>` with the iv `random_iv`. For
    /// migrating such records; [`FieldEncryptionManager::upgrade_legacy_field`]
    /// does it in one step. `None` for anything else. The value was never
    /// protected; treat it as disclosed.
    pub fn read_legacy_v016_plaintext(encrypted: &EncryptedField) -> Option<String> {
        if encrypted.iv != LEGACY_IV {
            return None;
        }
        encrypted
            .ciphertext
            .strip_prefix(LEGACY_PREFIX)
            .map(str::to_string)
    }

    /// Encrypts a field value written by 0.1.6, which only looked encrypted
    /// ([`FieldEncryptionManager::read_legacy_v016_plaintext`]). Store the
    /// result in place of `legacy`; copies of the old record still hold the
    /// value in clear.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when `legacy` is not such a value (one
    /// that is encrypted already is not touched); otherwise as for
    /// [`FieldEncryptionManager::try_encrypt_field`].
    pub fn upgrade_legacy_field(
        &self,
        field_name: &str,
        legacy: &EncryptedField,
    ) -> ServiceResult<EncryptedField> {
        let value = Self::read_legacy_v016_plaintext(legacy).ok_or_else(|| {
            ServiceError::invalid(format!(
                "the value of field {field_name} was not written by encrypt_field of 0.1.6"
            ))
        })?;
        self.try_encrypt_field(field_name, &value)
    }
}

fn integrity(err: &legalis_crypto::CryptoError) -> ServiceError {
    match err {
        legalis_crypto::CryptoError::VerificationFailed { .. } => ServiceError::Integrity(
            "the value does not open for this field and key (altered, moved or another key)"
                .to_string(),
        ),
        other => ServiceError::Integrity(other.to_string()),
    }
}
