//! The key-backend abstraction and its adapters.

use std::time::SystemTime;

use crate::error::{CryptoError, Result};
use crate::kem::{
    Decapsulator, KemAlgorithm, KemCiphertext, KemSharedSecret, RecipientPublicKey,
    RecipientSecretKey,
};
use crate::sign::{PublicKey, PublicKeyId, Signature, SignatureAlgorithm, Signer, SigningKey};

/// What kind of key to generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeySpec {
    /// A signing key ([`crate::sign`]).
    Signing(SignatureAlgorithm),
    /// A decryption key for sealed boxes ([`crate::kem`]).
    Encryption(KemAlgorithm),
}

impl KeySpec {
    /// The default signing key: hybrid Ed25519 + ML-DSA-65.
    #[must_use]
    pub fn signing() -> Self {
        KeySpec::Signing(SignatureAlgorithm::default())
    }

    /// The default encryption key: hybrid X25519 + ML-KEM-768.
    #[must_use]
    pub fn encryption() -> Self {
        KeySpec::Encryption(KemAlgorithm::default())
    }
}

/// The public half of a stored key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PublicKeyMaterial {
    /// A signature verification key.
    Signing(PublicKey),
    /// A recipient encryption key.
    Encryption(RecipientPublicKey),
}

impl PublicKeyMaterial {
    /// The key id.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        match self {
            PublicKeyMaterial::Signing(k) => k.key_id(),
            PublicKeyMaterial::Encryption(k) => k.key_id(),
        }
    }

    /// The encoded public key ([`PublicKey::to_bytes`] or
    /// [`RecipientPublicKey::to_bytes`]).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            PublicKeyMaterial::Signing(k) => k.to_bytes(),
            PublicKeyMaterial::Encryption(k) => k.to_bytes(),
        }
    }

    /// The signing key, if this is one.
    #[must_use]
    pub fn as_signing(&self) -> Option<&PublicKey> {
        match self {
            PublicKeyMaterial::Signing(k) => Some(k),
            PublicKeyMaterial::Encryption(_) => None,
        }
    }

    /// The encryption key, if this is one.
    #[must_use]
    pub fn as_encryption(&self) -> Option<&RecipientPublicKey> {
        match self {
            PublicKeyMaterial::Encryption(k) => Some(k),
            PublicKeyMaterial::Signing(_) => None,
        }
    }
}

/// Lifecycle state of a stored key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyStatus {
    /// Usable for every operation.
    Active,
    /// Retired: refuses to sign; still decapsulates (so data encrypted to it
    /// stays readable) and still exports its public key. Irreversible.
    Retired,
}

/// Public metadata of a stored key. Never contains private material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    public_key: PublicKeyMaterial,
    created_at: SystemTime,
    status: KeyStatus,
}

impl KeyInfo {
    /// Builds key metadata (for backend implementations in other crates).
    #[must_use]
    pub fn new(public_key: PublicKeyMaterial, created_at: SystemTime, status: KeyStatus) -> Self {
        Self {
            public_key,
            created_at,
            status,
        }
    }

    /// The key id.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.public_key.key_id()
    }

    /// The public key.
    #[must_use]
    pub fn public_key(&self) -> &PublicKeyMaterial {
        &self.public_key
    }

    /// When the key was generated or imported (whole seconds).
    #[must_use]
    pub fn created_at(&self) -> SystemTime {
        self.created_at
    }

    /// The lifecycle state.
    #[must_use]
    pub fn status(&self) -> KeyStatus {
        self.status
    }
}

/// A place where private keys live and are used, addressed by key id.
///
/// There is deliberately **no method that returns private key material**:
/// a software store ([`super::SoftwareKeyStore`], [`super::MemoryKeyStore`])
/// and a hardware module (PKCS#11, in an adapter crate) are interchangeable
/// because callers only ever ask the backend to *use* a key. Keys can be
/// imported, never exported.
///
/// The trait is object-safe. [`BackendSigner`] and [`BackendDecapsulator`]
/// adapt a stored key to the [`Signer`] and [`Decapsulator`] traits.
///
/// # Example
///
/// ```
/// use legalis_crypto::keystore::{BackendSigner, KeyBackend, KeySpec, MemoryKeyStore};
/// use legalis_crypto::sign::Signer;
///
/// let store = MemoryKeyStore::new();
/// let info = store.generate(KeySpec::signing())?;
/// let signer = BackendSigner::new(&store, info.key_id())?;
/// let sig = signer.sign("legalis/example/v1", b"m")?;
/// signer.public_key()?.verify("legalis/example/v1", b"m", &sig)?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub trait KeyBackend: Send + Sync {
    /// A short name of the backend, for diagnostics.
    fn backend_name(&self) -> &str;

    /// Generates and stores a new key.
    ///
    /// # Errors
    ///
    /// Backend-specific: randomness, storage ([`CryptoError::Io`]) or
    /// [`CryptoError::UnsupportedAlgorithm`].
    fn generate(&self, spec: KeySpec) -> Result<KeyInfo>;

    /// Stores an existing signing key (migration from another store).
    ///
    /// # Errors
    ///
    /// Backend-specific; a backend that cannot import returns
    /// [`CryptoError::NotConfigured`].
    fn import_signing_key(&self, key: SigningKey) -> Result<KeyInfo>;

    /// Stores an existing decryption key.
    ///
    /// # Errors
    ///
    /// As for [`KeyBackend::import_signing_key`].
    fn import_encryption_key(&self, key: RecipientSecretKey) -> Result<KeyInfo>;

    /// Metadata of one key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`]; storage errors.
    fn key_info(&self, id: &PublicKeyId) -> Result<KeyInfo>;

    /// Metadata of every key, ordered by key id.
    ///
    /// # Errors
    ///
    /// Storage errors; [`CryptoError::Malformed`] for a corrupted entry.
    fn list(&self) -> Result<Vec<KeyInfo>>;

    /// Signs with a stored signing key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`]; [`CryptoError::KeyUnusable`] for a
    /// retired key or a key that is not a signing key; unwrap errors
    /// ([`CryptoError::VerificationFailed`] for a wrong passphrase).
    fn sign(&self, id: &PublicKeyId, context: &str, message: &[u8]) -> Result<Signature>;

    /// Decapsulates with a stored decryption key (retired keys included).
    ///
    /// # Errors
    ///
    /// As for [`KeyBackend::sign`], except that retirement is not an error.
    fn decapsulate(&self, id: &PublicKeyId, ciphertext: &KemCiphertext) -> Result<KemSharedSecret>;

    /// Retires a key (see [`KeyStatus::Retired`]). Retiring a retired key
    /// succeeds.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`]; storage errors.
    fn retire(&self, id: &PublicKeyId) -> Result<()>;

    /// The public key of a stored key.
    ///
    /// # Errors
    ///
    /// As for [`KeyBackend::key_info`].
    fn public_key(&self, id: &PublicKeyId) -> Result<PublicKeyMaterial> {
        Ok(self.key_info(id)?.public_key().clone())
    }
}

/// A stored signing key used through the [`Signer`] trait.
pub struct BackendSigner<'a, B: KeyBackend + ?Sized> {
    backend: &'a B,
    public: PublicKey,
}

impl<'a, B: KeyBackend + ?Sized> BackendSigner<'a, B> {
    /// Looks the key up in `backend`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`]; [`CryptoError::KeyUnusable`] when the
    /// key is not a signing key.
    pub fn new(backend: &'a B, id: PublicKeyId) -> Result<Self> {
        match backend.public_key(&id)? {
            PublicKeyMaterial::Signing(public) => Ok(Self { backend, public }),
            PublicKeyMaterial::Encryption(_) => Err(CryptoError::KeyUnusable {
                key_id: id.to_string(),
                reason: "not a signing key".into(),
            }),
        }
    }
}

impl<B: KeyBackend + ?Sized> std::fmt::Debug for BackendSigner<'_, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "BackendSigner({}, {})",
            self.backend.backend_name(),
            self.public.key_id()
        )
    }
}

impl<B: KeyBackend + ?Sized> Signer for BackendSigner<'_, B> {
    fn algorithm(&self) -> SignatureAlgorithm {
        self.public.algorithm()
    }

    fn key_id(&self) -> PublicKeyId {
        self.public.key_id()
    }

    fn public_key(&self) -> Result<PublicKey> {
        Ok(self.public.clone())
    }

    fn sign(&self, context: &str, message: &[u8]) -> Result<Signature> {
        self.backend.sign(&self.public.key_id(), context, message)
    }
}

/// A stored decryption key used through the [`Decapsulator`] trait.
pub struct BackendDecapsulator<'a, B: KeyBackend + ?Sized> {
    backend: &'a B,
    public: RecipientPublicKey,
}

impl<'a, B: KeyBackend + ?Sized> BackendDecapsulator<'a, B> {
    /// Looks the key up in `backend`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`]; [`CryptoError::KeyUnusable`] when the
    /// key is not an encryption key.
    pub fn new(backend: &'a B, id: PublicKeyId) -> Result<Self> {
        match backend.public_key(&id)? {
            PublicKeyMaterial::Encryption(public) => Ok(Self { backend, public }),
            PublicKeyMaterial::Signing(_) => Err(CryptoError::KeyUnusable {
                key_id: id.to_string(),
                reason: "not an encryption key".into(),
            }),
        }
    }
}

impl<B: KeyBackend + ?Sized> std::fmt::Debug for BackendDecapsulator<'_, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "BackendDecapsulator({}, {})",
            self.backend.backend_name(),
            self.public.key_id()
        )
    }
}

impl<B: KeyBackend + ?Sized> Decapsulator for BackendDecapsulator<'_, B> {
    fn algorithm(&self) -> KemAlgorithm {
        self.public.algorithm()
    }

    fn key_id(&self) -> PublicKeyId {
        self.public.key_id()
    }

    fn public_key(&self) -> Result<RecipientPublicKey> {
        Ok(self.public.clone())
    }

    fn decapsulate(&self, ciphertext: &KemCiphertext) -> Result<KemSharedSecret> {
        self.backend.decapsulate(&self.public.key_id(), ciphertext)
    }
}

/// A private key held by a software backend.
pub(crate) enum StoredSecret {
    Signing(SigningKey),
    Encryption(RecipientSecretKey),
}

impl StoredSecret {
    pub(crate) fn generate(spec: KeySpec) -> Result<Self> {
        Ok(match spec {
            KeySpec::Signing(alg) => StoredSecret::Signing(SigningKey::generate(alg)?),
            KeySpec::Encryption(alg) => {
                StoredSecret::Encryption(RecipientSecretKey::generate(alg)?)
            }
        })
    }

    /// The secret encoding, for wrapping by the software store.
    pub(crate) fn export(&self) -> crate::secret::SecretBytes {
        match self {
            StoredSecret::Signing(k) => k.export_secret(),
            StoredSecret::Encryption(k) => k.export_secret(),
        }
    }

    pub(crate) fn public(&self) -> PublicKeyMaterial {
        match self {
            StoredSecret::Signing(k) => PublicKeyMaterial::Signing(k.public_key().clone()),
            StoredSecret::Encryption(k) => PublicKeyMaterial::Encryption(k.public_key().clone()),
        }
    }

    pub(crate) fn sign(
        &self,
        id: &PublicKeyId,
        context: &str,
        message: &[u8],
    ) -> Result<Signature> {
        match self {
            StoredSecret::Signing(k) => k.sign(context, message),
            StoredSecret::Encryption(_) => Err(CryptoError::KeyUnusable {
                key_id: id.to_string(),
                reason: "not a signing key".into(),
            }),
        }
    }

    pub(crate) fn decapsulate(
        &self,
        id: &PublicKeyId,
        ciphertext: &KemCiphertext,
    ) -> Result<KemSharedSecret> {
        match self {
            StoredSecret::Encryption(k) => k.decapsulate(ciphertext),
            StoredSecret::Signing(_) => Err(CryptoError::KeyUnusable {
                key_id: id.to_string(),
                reason: "not an encryption key".into(),
            }),
        }
    }
}

/// The error for signing with a retired key.
pub(crate) fn retired(id: &PublicKeyId) -> CryptoError {
    CryptoError::KeyUnusable {
        key_id: id.to_string(),
        reason: "retired".into(),
    }
}

/// The error for an unknown key id.
pub(crate) fn not_found(id: &PublicKeyId) -> CryptoError {
    CryptoError::KeyNotFound {
        key_id: id.to_string(),
    }
}
