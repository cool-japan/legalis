//! An in-memory key backend, for tests and ephemeral processes.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::backend::{KeyBackend, KeyInfo, KeySpec, KeyStatus, StoredSecret, not_found, retired};
use super::data_key::GeneratedDataKey;
use super::raw::{RawSignInput, RawSignatureScheme};
use crate::aead::SymmetricKey;
use crate::classical::ClassicalPrivateKey;
use crate::error::{CryptoError, Result};
use crate::kem::{KemCiphertext, KemSharedSecret, RecipientSecretKey};
use crate::secret::SecretBytes;
use crate::sign::{PublicKeyId, Signature, SigningKey};

struct Entry {
    secret: StoredSecret,
    created_at: SystemTime,
    status: KeyStatus,
    predecessor: Option<PublicKeyId>,
}

impl Entry {
    fn info(&self) -> KeyInfo {
        KeyInfo::new(self.secret.public(), self.created_at, self.status)
            .with_predecessor(self.predecessor)
    }
}

/// Keys held in process memory only; lost when the value is dropped.
///
/// Behaves exactly like [`super::SoftwareKeyStore`] except for persistence,
/// so code can be tested against it.
///
/// # Example
///
/// ```
/// use legalis_crypto::keystore::{KeyBackend, KeySpec, KeyStatus, MemoryKeyStore};
///
/// let store = MemoryKeyStore::new();
/// let id = store.generate(KeySpec::signing())?.key_id();
/// store.retire(&id)?;
/// assert_eq!(store.key_info(&id)?.status(), KeyStatus::Retired);
/// assert!(store.sign(&id, "legalis/example/v1", b"m").unwrap_err().is_key_unusable());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Default)]
pub struct MemoryKeyStore {
    keys: Mutex<BTreeMap<PublicKeyId, Entry>>,
}

impl MemoryKeyStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<PublicKeyId, Entry>>> {
        self.keys.lock().map_err(|_| CryptoError::Internal {
            context: "memory key store lock poisoned",
        })
    }

    /// Runs `f` with the secret of a key that must not be retired.
    fn with_active<T>(
        &self,
        id: &PublicKeyId,
        f: impl FnOnce(&StoredSecret) -> Result<T>,
    ) -> Result<T> {
        let keys = self.lock()?;
        let entry = keys.get(id).ok_or_else(|| not_found(id))?;
        if entry.status == KeyStatus::Retired {
            return Err(retired(id));
        }
        f(&entry.secret)
    }

    /// Runs `f` with the secret of any key, retired included.
    fn with_any<T>(
        &self,
        id: &PublicKeyId,
        f: impl FnOnce(&StoredSecret) -> Result<T>,
    ) -> Result<T> {
        let keys = self.lock()?;
        let entry = keys.get(id).ok_or_else(|| not_found(id))?;
        f(&entry.secret)
    }

    fn insert(&self, secret: StoredSecret) -> Result<KeyInfo> {
        self.insert_with(secret, None)
    }

    fn insert_with(
        &self,
        secret: StoredSecret,
        predecessor: Option<PublicKeyId>,
    ) -> Result<KeyInfo> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| UNIX_EPOCH + Duration::from_secs(d.as_secs()))
            .unwrap_or(UNIX_EPOCH);
        let entry = Entry {
            secret,
            created_at: now,
            status: KeyStatus::Active,
            predecessor,
        };
        let info = entry.info();
        self.lock()?.entry(info.key_id()).or_insert(entry);
        self.key_info(&info.key_id())
    }
}

impl std::fmt::Debug for MemoryKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.keys.lock().map(|k| k.len()).unwrap_or(0);
        write!(f, "MemoryKeyStore({n} keys)")
    }
}

impl KeyBackend for MemoryKeyStore {
    fn backend_name(&self) -> &str {
        "memory"
    }

    fn generate(&self, spec: KeySpec) -> Result<KeyInfo> {
        self.insert(StoredSecret::generate(spec)?)
    }

    fn import_signing_key(&self, key: SigningKey) -> Result<KeyInfo> {
        self.insert(StoredSecret::Signing(key))
    }

    fn import_encryption_key(&self, key: RecipientSecretKey) -> Result<KeyInfo> {
        self.insert(StoredSecret::Encryption(key))
    }

    fn key_info(&self, id: &PublicKeyId) -> Result<KeyInfo> {
        self.lock()?
            .get(id)
            .map(Entry::info)
            .ok_or_else(|| not_found(id))
    }

    fn list(&self) -> Result<Vec<KeyInfo>> {
        Ok(self.lock()?.values().map(Entry::info).collect())
    }

    fn sign(&self, id: &PublicKeyId, context: &str, message: &[u8]) -> Result<Signature> {
        let keys = self.lock()?;
        let entry = keys.get(id).ok_or_else(|| not_found(id))?;
        if entry.status == KeyStatus::Retired {
            return Err(retired(id));
        }
        entry.secret.sign(id, context, message)
    }

    fn decapsulate(&self, id: &PublicKeyId, ciphertext: &KemCiphertext) -> Result<KemSharedSecret> {
        let keys = self.lock()?;
        let entry = keys.get(id).ok_or_else(|| not_found(id))?;
        entry.secret.decapsulate(id, ciphertext)
    }

    fn retire(&self, id: &PublicKeyId) -> Result<()> {
        let mut keys = self.lock()?;
        let entry = keys.get_mut(id).ok_or_else(|| not_found(id))?;
        entry.status = KeyStatus::Retired;
        Ok(())
    }

    fn import_classical_key(&self, key: ClassicalPrivateKey) -> Result<KeyInfo> {
        self.insert(StoredSecret::Classical(key))
    }

    fn sign_raw(
        &self,
        id: &PublicKeyId,
        scheme: RawSignatureScheme,
        input: RawSignInput<'_>,
    ) -> Result<Vec<u8>> {
        self.with_active(id, |s| s.sign_raw(id, scheme, input))
    }

    fn rsa_oaep_unwrap(&self, id: &PublicKeyId, ciphertext: &[u8]) -> Result<SecretBytes> {
        self.rsa_oaep_unwrap_with_label(id, ciphertext, b"")
    }

    fn can_rsa_oaep_unwrap(&self, id: &PublicKeyId) -> Result<bool> {
        self.with_any(id, |s| Ok(s.is_rsa()))
    }

    fn supports_rsa_oaep_labels(&self) -> bool {
        true
    }

    fn rsa_oaep_unwrap_with_label(
        &self,
        id: &PublicKeyId,
        ciphertext: &[u8],
        label: &[u8],
    ) -> Result<SecretBytes> {
        self.with_any(id, |s| s.rsa_oaep_unwrap(id, ciphertext, label))
    }

    fn seal(&self, id: &PublicKeyId, plaintext: &[u8], associated_data: &[u8]) -> Result<Vec<u8>> {
        self.with_active(id, |s| s.seal(id, plaintext, associated_data))
    }

    fn open(&self, id: &PublicKeyId, sealed: &[u8], associated_data: &[u8]) -> Result<SecretBytes> {
        self.with_any(id, |s| s.open(id, sealed, associated_data))
    }

    fn generate_data_key(&self, id: &PublicKeyId, context: &[u8]) -> Result<GeneratedDataKey> {
        self.with_active(id, |s| s.generate_data_key(id, context))
    }

    fn decrypt_data_key(
        &self,
        id: &PublicKeyId,
        wrapped: &[u8],
        context: &[u8],
    ) -> Result<SymmetricKey> {
        self.with_any(id, |s| s.decrypt_data_key(id, wrapped, context))
    }

    fn rotate(&self, id: &PublicKeyId) -> Result<KeyInfo> {
        let spec = self.with_active(id, |s| s.public().spec())?;
        let fresh = StoredSecret::generate(spec)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| UNIX_EPOCH + Duration::from_secs(d.as_secs()))
            .unwrap_or(UNIX_EPOCH);
        let entry = Entry {
            secret: fresh,
            created_at: now,
            status: KeyStatus::Active,
            predecessor: Some(*id),
        };
        let info = entry.info();
        // Retire the old key and insert its successor under one guard, so
        // no reader sees the old key retired without its successor.
        let mut keys = self.lock()?;
        let old = keys.get_mut(id).ok_or_else(|| not_found(id))?;
        if old.status == KeyStatus::Retired {
            // Rotated concurrently.
            return Err(retired(id));
        }
        old.status = KeyStatus::Retired;
        keys.entry(info.key_id()).or_insert(entry);
        Ok(info)
    }
}
