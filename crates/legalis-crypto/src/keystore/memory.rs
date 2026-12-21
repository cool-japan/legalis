//! An in-memory key backend, for tests and ephemeral processes.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::backend::{KeyBackend, KeyInfo, KeySpec, KeyStatus, StoredSecret, not_found, retired};
use crate::error::{CryptoError, Result};
use crate::kem::{KemCiphertext, KemSharedSecret, RecipientSecretKey};
use crate::sign::{PublicKeyId, Signature, SigningKey};

struct Entry {
    secret: StoredSecret,
    created_at: SystemTime,
    status: KeyStatus,
}

impl Entry {
    fn info(&self) -> KeyInfo {
        KeyInfo::new(self.secret.public(), self.created_at, self.status)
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

    fn insert(&self, secret: StoredSecret) -> Result<KeyInfo> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| UNIX_EPOCH + Duration::from_secs(d.as_secs()))
            .unwrap_or(UNIX_EPOCH);
        let entry = Entry {
            secret,
            created_at: now,
            status: KeyStatus::Active,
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
}
