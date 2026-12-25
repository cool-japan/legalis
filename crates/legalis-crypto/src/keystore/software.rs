//! A key backend that keeps passphrase-wrapped keys in a directory.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use super::backend::{
    KeyBackend, KeyInfo, KeySpec, PublicKeyMaterial, StoredSecret, not_found, retired,
};
use super::check::{self, CheckRecord};
use super::data_key::GeneratedDataKey;
use super::fsutil::{ensure_dir, lock_dir, write_atomic};
use super::raw::{RawSignInput, RawSignatureScheme};
use super::wrapped::{WrappedKey, unix_now, wrap};
use crate::aead::{AeadAlgorithm, SymmetricKey};
use crate::classical::ClassicalPrivateKey;
use crate::error::{CryptoError, Result};
use crate::kdf::{Argon2idParams, PasswordKeySpec};
use crate::kem::{KemCiphertext, KemSharedSecret, RecipientSecretKey};
use crate::secret::SecretBytes;
use crate::sign::{PublicKeyId, Signature, SigningKey};

/// File-name extension of wrapped key files.
pub const KEY_FILE_EXTENSION: &str = "lgkey";

/// Name of the passphrase check record inside a key-store directory.
pub const PASSPHRASE_CHECK_FILE: &str = ".passphrase-check";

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
/// * The passphrase is recorded when the store is initialised, before any
///   key is written: an empty directory gets a passphrase check record
///   ([`PASSPHRASE_CHECK_FILE`], created atomically under the writer lock).
///   Opening checks the passphrase against that record, so a wrong
///   passphrase is [`CryptoError::VerificationFailed`] at open even for a
///   store without keys, and two processes can never initialise one
///   directory under different passphrases. A store written before the
///   record existed is checked against one of its keys and then gets the
///   record.
/// * The metadata that [`KeyBackend::key_info`] and [`KeyBackend::list`]
///   report (retired flag, creation time, public key) is authenticated
///   first: the key file's AEAD tag, which covers the header, is checked
///   with the passphrase-derived key, so a header edited without the
///   passphrase is [`CryptoError::VerificationFailed`], never shown.
/// * A corrupted file is [`CryptoError::Malformed`] or
///   [`CryptoError::VerificationFailed`].
///
/// Key-wrapping keys are cached per Argon2id salt for the life of the
/// value. Keys written by this crate share the salt of the check record, so
/// opening, listing and signing cost one Argon2id run per process (key
/// files written by older versions of the store cost one more run per
/// distinct salt).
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
    /// The passphrase is checked against the store's check record; an empty
    /// directory is initialised with a record for this passphrase (under the
    /// writer lock, so concurrent initialisations admit exactly one
    /// passphrase). A store that holds keys but no record (written by an
    /// older version) is checked against one of its keys first and then
    /// gets the record.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an empty passphrase or a damaged check
    /// record; [`CryptoError::VerificationFailed`] for a wrong passphrase;
    /// [`CryptoError::UnsupportedVersion`] for a check record of an unknown
    /// version; [`CryptoError::Io`] when the directory cannot be created,
    /// read, written or restricted to mode 0700, the path is not a
    /// directory, or the writer lock times out.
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
        if !store.check_passphrase()? {
            let _lock = lock_dir(&store.dir, store.options.lock_timeout)?;
            store.ensure_check_record_locked()?;
        }
        Ok(store)
    }

    /// Reads the check record, if present, and verifies the passphrase
    /// against it. Returns `false` when there is no record.
    fn check_passphrase(&self) -> Result<bool> {
        let bytes = match std::fs::read(self.dir.join(PASSPHRASE_CHECK_FILE)) {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(CryptoError::io("read key store check record", &e)),
        };
        let record = CheckRecord::parse(&bytes)?;
        record.verify(&self.kek_for(record.spec())?)?;
        // New key files share the record's salt: one Argon2id run serves
        // the check, the writes and the reads of this process.
        self.set_session_spec(record.spec().clone())?;
        Ok(true)
    }

    /// Creates the check record if it is missing. The caller holds the
    /// writer lock. Keys already present are checked first, so a wrong
    /// passphrase never gets recorded for a store that has keys.
    fn ensure_check_record_locked(&self) -> Result<()> {
        if self.check_passphrase()? {
            return Ok(());
        }
        if let Some(first) = self.key_file_ids()?.first() {
            let wrapped = self.read(first)?;
            wrapped.unwrap_secret(&self.kek_for(wrapped.spec())?)?;
        }
        let spec = self.session_spec()?;
        let bytes = check::create(&spec, &self.kek_for(&spec)?)?;
        write_atomic(&self.dir, PASSPHRASE_CHECK_FILE, &bytes)
    }

    fn set_session_spec(&self, spec: PasswordKeySpec) -> Result<()> {
        let mut guard = self
            .session_spec
            .lock()
            .map_err(|_| CryptoError::Internal {
                context: "key store cache lock poisoned",
            })?;
        *guard = Some(spec);
        Ok(())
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
        let _lock = lock_dir(&self.dir, self.options.lock_timeout)?;
        self.store_locked(secret, None)
    }

    /// Unwraps a key that must not be retired (the flag is trusted only
    /// after the AEAD authenticated it).
    fn unwrap_active(&self, id: &PublicKeyId) -> Result<StoredSecret> {
        let (wrapped, secret) = self.unwrap_key(id)?;
        if wrapped.is_retired() {
            return Err(retired(id));
        }
        Ok(secret)
    }

    fn store_locked(
        &self,
        secret: &StoredSecret,
        predecessor: Option<PublicKeyId>,
    ) -> Result<KeyInfo> {
        let id = secret.public().key_id();
        // The record may have been removed since this store was opened; no
        // key is ever written to a directory without one.
        self.ensure_check_record_locked()?;
        if self.dir.join(Self::file_name(&id)).exists() {
            // Same key id means the same public key, hence the same key.
            return self.key_info(&id);
        }
        let spec = self.session_spec()?;
        let kek = self.kek_for(&spec)?;
        let bytes = wrap(secret, unix_now(), false, predecessor, &spec, &kek)?;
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
        // Authenticate the header (it is the AEAD associated data) before
        // reporting anything it says.
        let (wrapped, _secret) = self.unwrap_key(id)?;
        Ok(wrapped.info())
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
        let bytes = wrap(
            &secret,
            wrapped.created_at(),
            true,
            wrapped.predecessor(),
            wrapped.spec(),
            &kek,
        )?;
        write_atomic(&self.dir, &Self::file_name(id), &bytes)
    }

    fn import_classical_key(&self, key: ClassicalPrivateKey) -> Result<KeyInfo> {
        self.store(&StoredSecret::Classical(key))
    }

    fn sign_raw(
        &self,
        id: &PublicKeyId,
        scheme: RawSignatureScheme,
        input: RawSignInput<'_>,
    ) -> Result<Vec<u8>> {
        self.unwrap_active(id)?.sign_raw(id, scheme, input)
    }

    fn rsa_oaep_unwrap(&self, id: &PublicKeyId, ciphertext: &[u8]) -> Result<SecretBytes> {
        self.rsa_oaep_unwrap_with_label(id, ciphertext, b"")
    }

    fn can_rsa_oaep_unwrap(&self, id: &PublicKeyId) -> Result<bool> {
        Ok(self.unwrap_key(id)?.1.is_rsa())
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
        self.unwrap_key(id)?
            .1
            .rsa_oaep_unwrap(id, ciphertext, label)
    }

    fn seal(&self, id: &PublicKeyId, plaintext: &[u8], associated_data: &[u8]) -> Result<Vec<u8>> {
        self.unwrap_active(id)?.seal(id, plaintext, associated_data)
    }

    fn open(&self, id: &PublicKeyId, sealed: &[u8], associated_data: &[u8]) -> Result<SecretBytes> {
        self.unwrap_key(id)?.1.open(id, sealed, associated_data)
    }

    fn generate_data_key(&self, id: &PublicKeyId, context: &[u8]) -> Result<GeneratedDataKey> {
        self.unwrap_active(id)?.generate_data_key(id, context)
    }

    fn decrypt_data_key(
        &self,
        id: &PublicKeyId,
        wrapped: &[u8],
        context: &[u8],
    ) -> Result<SymmetricKey> {
        self.unwrap_key(id)?
            .1
            .decrypt_data_key(id, wrapped, context)
    }

    fn rotate(&self, id: &PublicKeyId) -> Result<KeyInfo> {
        let _lock = lock_dir(&self.dir, self.options.lock_timeout)?;
        let (wrapped, secret) = self.unwrap_key(id)?;
        if wrapped.is_retired() {
            return Err(retired(id));
        }
        let fresh = StoredSecret::generate(secret.public().spec()?)?;
        // Write the successor first: a crash between the two writes leaves
        // two active keys (the old one still usable), never none.
        let info = self.store_locked(&fresh, Some(*id))?;
        let kek = self.kek_for(wrapped.spec())?;
        let bytes = wrap(
            &secret,
            wrapped.created_at(),
            true,
            wrapped.predecessor(),
            wrapped.spec(),
            &kek,
        )?;
        write_atomic(&self.dir, &Self::file_name(id), &bytes)?;
        Ok(info)
    }
}
