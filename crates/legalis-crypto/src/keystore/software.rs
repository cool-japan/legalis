//! A key backend that keeps passphrase-wrapped keys in a directory.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use super::backend::{
    KeyBackend, KeyInfo, KeySpec, PublicKeyMaterial, StoredSecret, not_found, retired,
};
use super::fsutil::{ensure_dir, lock_dir, write_atomic};
use super::wrapped::{WrappedKey, unix_now, wrap};
use crate::aead::{AeadAlgorithm, SymmetricKey};
use crate::error::{CryptoError, Result};
use crate::kdf::{Argon2idParams, PasswordKeySpec};
use crate::kem::{KemCiphertext, KemSharedSecret, RecipientSecretKey};
use crate::secret::SecretBytes;
use crate::sign::{PublicKeyId, Signature, SigningKey};

/// File-name extension of wrapped key files.
pub const KEY_FILE_EXTENSION: &str = "lgkey";

/// Settings of a [`SoftwareKeyStore`].
///
/// # Example
///
/// ```
/// use std::time::Duration;
/// use legalis_crypto::kdf::Argon2idParams;
/// use legalis_crypto::keystore::SoftwareKeyStoreOptions;
///
/// let o = SoftwareKeyStoreOptions::new()
///     .argon2_params(Argon2idParams::recommended())
///     .lock_timeout(Duration::from_secs(5));
/// assert_eq!(o.lock_timeout_value(), Duration::from_secs(5));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoftwareKeyStoreOptions {
    argon2: Argon2idParams,
    lock_timeout: Duration,
}

impl Default for SoftwareKeyStoreOptions {
    fn default() -> Self {
        Self {
            argon2: Argon2idParams::recommended(),
            lock_timeout: Duration::from_secs(10),
        }
    }
}

impl SoftwareKeyStoreOptions {
    /// Defaults: [`Argon2idParams::recommended`], a 10-second lock timeout.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Argon2id cost for key files written by this store. Files already on
    /// disk keep the parameters stored in them.
    #[must_use]
    pub fn argon2_params(mut self, params: Argon2idParams) -> Self {
        self.argon2 = params;
        self
    }

    /// How long a writer waits for another writer's lock.
    #[must_use]
    pub fn lock_timeout(mut self, timeout: Duration) -> Self {
        self.lock_timeout = timeout;
        self
    }

    /// The configured Argon2id parameters.
    #[must_use]
    pub fn argon2_params_value(&self) -> Argon2idParams {
        self.argon2
    }

    /// The configured lock timeout.
    #[must_use]
    pub fn lock_timeout_value(&self) -> Duration {
        self.lock_timeout
    }
}

/// Keys kept in a directory, one file per key, each private key wrapped
/// with XChaCha20-Poly1305 under a key derived from a passphrase with
/// Argon2id. The file format is documented in [`super`].
///
/// * Files are created with mode `0600` on unix; the directory is created
///   `0700`, and an existing directory that grants any group or other
///   permission is tightened to `0700` when the store opens it.
/// * Every write goes to a temporary file that is synced and renamed over
///   the target, then the directory is synced: a crash leaves the old or the
///   new file, never a torn one.
/// * Writers take an exclusive lock on `<dir>/.lock` (waiting at most
///   [`SoftwareKeyStoreOptions::lock_timeout`]), so concurrent processes
///   cannot interleave updates. Readers need no lock.
/// * A wrong passphrase is [`CryptoError::VerificationFailed`] (detected
///   when the store is opened, if it already holds keys); a corrupted file is
///   [`CryptoError::Malformed`] or [`CryptoError::VerificationFailed`].
///
/// Key-wrapping keys are cached per Argon2id salt for the life of the
/// value, so each salt costs one Argon2id run per process.
///
/// # Example
///
/// ```
/// use legalis_crypto::kdf::Argon2idParams;
/// use legalis_crypto::keystore::{KeyBackend, KeySpec, SoftwareKeyStore, SoftwareKeyStoreOptions};
///
/// let dir = tempfile::tempdir()?;
/// let options = SoftwareKeyStoreOptions::new().argon2_params(Argon2idParams::minimum());
/// let store = SoftwareKeyStore::open(dir.path(), b"correct horse", options.clone())?;
/// let id = store.generate(KeySpec::signing())?.key_id();
/// let sig = store.sign(&id, "legalis/example/v1", b"m")?;
///
/// let reopened = SoftwareKeyStore::open(dir.path(), b"correct horse", options.clone())?;
/// let public = reopened.public_key(&id)?;
/// public.as_signing().map(|pk| pk.verify("legalis/example/v1", b"m", &sig)).transpose()?;
/// assert!(SoftwareKeyStore::open(dir.path(), b"wrong", options).unwrap_err().is_verification_failure());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct SoftwareKeyStore {
    dir: PathBuf,
    passphrase: SecretBytes,
    options: SoftwareKeyStoreOptions,
    keks: Mutex<HashMap<String, SymmetricKey>>,
    session_spec: Mutex<Option<PasswordKeySpec>>,
}

impl SoftwareKeyStore {
    /// Opens (creating if needed) the store in `dir`.
    ///
    /// When the directory already holds keys, the passphrase is checked
    /// against one of them.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an empty passphrase;
    /// [`CryptoError::VerificationFailed`] for a wrong passphrase;
    /// [`CryptoError::Io`] when the directory cannot be created, read or
    /// restricted to mode 0700, or the path is not a directory.
    pub fn open(
        dir: impl AsRef<Path>,
        passphrase: &[u8],
        options: SoftwareKeyStoreOptions,
    ) -> Result<Self> {
        if passphrase.is_empty() {
            return Err(CryptoError::malformed(
                "key store passphrase",
                "must not be empty",
            ));
        }
        let dir = dir.as_ref().to_path_buf();
        ensure_dir(&dir)?;
        let store = Self {
            dir,
            passphrase: SecretBytes::from_slice(passphrase),
            options,
            keks: Mutex::new(HashMap::new()),
            session_spec: Mutex::new(None),
        };
        if let Some(first) = store.key_file_ids()?.first() {
            let wrapped = store.read(first)?;
            wrapped.unwrap_secret(&store.kek_for(wrapped.spec())?)?;
        }
        Ok(store)
    }

    /// The directory of the store.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file_name(id: &PublicKeyId) -> String {
        format!("{id}.{KEY_FILE_EXTENSION}")
    }

    fn key_file_ids(&self) -> Result<Vec<PublicKeyId>> {
        let entries = std::fs::read_dir(&self.dir)
            .map_err(|e| CryptoError::io("read key store directory", &e))?;
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| CryptoError::io("read key store directory", &e))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') {
                continue;
            }
            if let Some(stem) = name.strip_suffix(&format!(".{KEY_FILE_EXTENSION}")) {
                ids.push(stem.parse::<PublicKeyId>().map_err(|_| {
                    CryptoError::malformed("key store directory", "key file name is not a key id")
                })?);
            }
        }
        ids.sort();
        Ok(ids)
    }

    fn read(&self, id: &PublicKeyId) -> Result<WrappedKey> {
        let bytes = match std::fs::read(self.dir.join(Self::file_name(id))) {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(not_found(id)),
            Err(e) => return Err(CryptoError::io("read key file", &e)),
        };
        let wrapped = WrappedKey::parse(&bytes)?;
        if wrapped.info().key_id() != *id {
            return Err(CryptoError::malformed(
                "wrapped key file",
                "file name does not match the key inside",
            ));
        }
        Ok(wrapped)
    }

    fn lock_keks(&self) -> Result<MutexGuard<'_, HashMap<String, SymmetricKey>>> {
        self.keks.lock().map_err(|_| CryptoError::Internal {
            context: "key store cache lock poisoned",
        })
    }

    fn kek_for(&self, spec: &PasswordKeySpec) -> Result<SymmetricKey> {
        let label = spec.to_string();
        if let Some(k) = self.lock_keks()?.get(&label) {
            return Ok(k.clone());
        }
        let kek = SymmetricKey::from_password(
            AeadAlgorithm::XChaCha20Poly1305,
            spec,
            self.passphrase.expose(),
        )?;
        self.lock_keks()?.insert(label, kek.clone());
        Ok(kek)
    }

    fn session_spec(&self) -> Result<PasswordKeySpec> {
        let mut guard = self
            .session_spec
            .lock()
            .map_err(|_| CryptoError::Internal {
                context: "key store cache lock poisoned",
            })?;
        if let Some(spec) = guard.as_ref() {
            return Ok(spec.clone());
        }
        let spec = PasswordKeySpec::generate(self.options.argon2)?;
        *guard = Some(spec.clone());
        Ok(spec)
    }

    fn unwrap_key(&self, id: &PublicKeyId) -> Result<(WrappedKey, StoredSecret)> {
        let wrapped = self.read(id)?;
        let secret = wrapped.unwrap_secret(&self.kek_for(wrapped.spec())?)?;
        Ok((wrapped, secret))
    }

    fn store(&self, secret: &StoredSecret) -> Result<KeyInfo> {
        let id = secret.public().key_id();
        let _lock = lock_dir(&self.dir, self.options.lock_timeout)?;
        if self.dir.join(Self::file_name(&id)).exists() {
            // Same key id means the same public key, hence the same key.
            return self.key_info(&id);
        }
        let spec = self.session_spec()?;
        let kek = self.kek_for(&spec)?;
        let bytes = wrap(secret, unix_now(), false, &spec, &kek)?;
        write_atomic(&self.dir, &Self::file_name(&id), &bytes)?;
        self.key_info(&id)
    }
}

impl std::fmt::Debug for SoftwareKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SoftwareKeyStore({})", self.dir.display())
    }
}

impl KeyBackend for SoftwareKeyStore {
    fn backend_name(&self) -> &str {
        "software"
    }

    fn generate(&self, spec: KeySpec) -> Result<KeyInfo> {
        self.store(&StoredSecret::generate(spec)?)
    }

    fn import_signing_key(&self, key: SigningKey) -> Result<KeyInfo> {
        self.store(&StoredSecret::Signing(key))
    }

    fn import_encryption_key(&self, key: RecipientSecretKey) -> Result<KeyInfo> {
        self.store(&StoredSecret::Encryption(key))
    }

    fn key_info(&self, id: &PublicKeyId) -> Result<KeyInfo> {
        Ok(self.read(id)?.info())
    }

    fn list(&self) -> Result<Vec<KeyInfo>> {
        self.key_file_ids()?
            .iter()
            .map(|id| self.key_info(id))
            .collect()
    }

    fn sign(&self, id: &PublicKeyId, context: &str, message: &[u8]) -> Result<Signature> {
        let wrapped = self.read(id)?;
        if !matches!(wrapped.info().public_key(), PublicKeyMaterial::Signing(_)) {
            return Err(CryptoError::KeyUnusable {
                key_id: id.to_string(),
                reason: "not a signing key".into(),
            });
        }
        // Unwrap first: the retired flag is only trusted once the AEAD has
        // authenticated the header that carries it.
        let secret = wrapped.unwrap_secret(&self.kek_for(wrapped.spec())?)?;
        if wrapped.is_retired() {
            return Err(retired(id));
        }
        secret.sign(id, context, message)
    }

    fn decapsulate(&self, id: &PublicKeyId, ciphertext: &KemCiphertext) -> Result<KemSharedSecret> {
        let (_, secret) = self.unwrap_key(id)?;
        secret.decapsulate(id, ciphertext)
    }

    fn retire(&self, id: &PublicKeyId) -> Result<()> {
        let _lock = lock_dir(&self.dir, self.options.lock_timeout)?;
        let (wrapped, secret) = self.unwrap_key(id)?;
        if wrapped.is_retired() {
            return Ok(());
        }
        let kek = self.kek_for(wrapped.spec())?;
        let bytes = wrap(&secret, wrapped.created_at(), true, wrapped.spec(), &kek)?;
        write_atomic(&self.dir, &Self::file_name(id), &bytes)
    }
}
