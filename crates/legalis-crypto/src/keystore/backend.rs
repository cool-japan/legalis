//! The key-backend abstraction and its adapters.

use std::time::SystemTime;

use super::data_key::{
    DataKeyDescriptor, GeneratedDataKey, decrypt_data_key_with, generate_data_key_with, open_with,
    seal_with,
};
use super::raw::{RawSignInput, RawSignatureScheme};
use crate::aead::{AeadAlgorithm, SymmetricKey};
use crate::classical::{
    ClassicalKeySpec, ClassicalKeyType, ClassicalPrivateKey, ClassicalPublicKey,
};
use crate::error::{CryptoError, Result};
use crate::kem::{
    Decapsulator, KemAlgorithm, KemCiphertext, KemSharedSecret, RecipientPublicKey,
    RecipientSecretKey,
};
use crate::rand::SystemRandom;
use crate::secret::SecretBytes;
use crate::sign::{PublicKey, PublicKeyId, Signature, SignatureAlgorithm, Signer, SigningKey};

/// What kind of key to generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeySpec {
    /// A signing key ([`crate::sign`]).
    Signing(SignatureAlgorithm),
    /// A decryption key for sealed boxes ([`crate::kem`]).
    Encryption(KemAlgorithm),
    /// A **classical-only** key ([`crate::classical`]): ECDSA P-256 /
    /// P-384 or RSA. Used through [`KeyBackend::sign_raw`] and
    /// [`KeyBackend::rsa_oaep_unwrap`]; never a default.
    Classical(ClassicalKeySpec),
    /// A symmetric 256-bit data key for the given AEAD, used through
    /// [`KeyBackend::seal`] / [`KeyBackend::open`] and
    /// [`KeyBackend::generate_data_key`]. The key never leaves the store.
    DataKey(AeadAlgorithm),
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
    /// A classical public key (classical only).
    Classical(ClassicalPublicKey),
    /// The descriptor of a symmetric data key (no key material).
    DataKey(DataKeyDescriptor),
}

impl PublicKeyMaterial {
    /// The key id.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        match self {
            PublicKeyMaterial::Signing(k) => k.key_id(),
            PublicKeyMaterial::Encryption(k) => k.key_id(),
            PublicKeyMaterial::Classical(k) => k.key_id(),
            PublicKeyMaterial::DataKey(d) => d.key_id(),
        }
    }

    /// The encoded public key ([`PublicKey::to_bytes`],
    /// [`RecipientPublicKey::to_bytes`], the SPKI DER of a classical key, or
    /// the [`DataKeyDescriptor::to_bytes`] of a data key).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            PublicKeyMaterial::Signing(k) => k.to_bytes(),
            PublicKeyMaterial::Encryption(k) => k.to_bytes(),
            PublicKeyMaterial::Classical(k) => k.to_spki_der().to_vec(),
            PublicKeyMaterial::DataKey(d) => d.to_bytes(),
        }
    }

    /// The classical public key, if this is one.
    #[must_use]
    pub fn as_classical(&self) -> Option<&ClassicalPublicKey> {
        match self {
            PublicKeyMaterial::Classical(k) => Some(k),
            _ => None,
        }
    }

    /// The data-key descriptor, if this is a data key.
    #[must_use]
    pub fn as_data_key(&self) -> Option<&DataKeyDescriptor> {
        match self {
            PublicKeyMaterial::DataKey(d) => Some(d),
            _ => None,
        }
    }

    /// The spec that generates a key of the same kind (for rotation).
    pub(crate) fn spec(&self) -> Result<KeySpec> {
        Ok(match self {
            PublicKeyMaterial::Signing(k) => KeySpec::Signing(k.algorithm()),
            PublicKeyMaterial::Encryption(k) => KeySpec::Encryption(k.algorithm()),
            PublicKeyMaterial::DataKey(d) => KeySpec::DataKey(d.algorithm()),
            PublicKeyMaterial::Classical(k) => {
                KeySpec::Classical(match (k.key_type(), k.rsa_bits()) {
                    (ClassicalKeyType::EcP256, _) => ClassicalKeySpec::EcP256,
                    (ClassicalKeyType::EcP384, _) => ClassicalKeySpec::EcP384,
                    (ClassicalKeyType::EcP521, _) => ClassicalKeySpec::EcP521,
                    (_, Some(2048)) => ClassicalKeySpec::Rsa2048,
                    (_, Some(3072)) => ClassicalKeySpec::Rsa3072,
                    (_, Some(4096)) => ClassicalKeySpec::Rsa4096,
                    (_, bits) => {
                        return Err(CryptoError::unsupported(format!(
                            "rotating an RSA key of {bits:?} bits (generation supports 2048, 3072, 4096)"
                        )));
                    }
                })
            }
        })
    }

    /// The signing key, if this is one.
    #[must_use]
    pub fn as_signing(&self) -> Option<&PublicKey> {
        match self {
            PublicKeyMaterial::Signing(k) => Some(k),
            _ => None,
        }
    }

    /// The encryption key, if this is one.
    #[must_use]
    pub fn as_encryption(&self) -> Option<&RecipientPublicKey> {
        match self {
            PublicKeyMaterial::Encryption(k) => Some(k),
            _ => None,
        }
    }
}

/// Lifecycle state of a stored key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyStatus {
    /// Usable for every operation.
    Active,
    /// Retired: refuses to sign, seal or issue data keys; still
    /// decapsulates, unwraps, opens and decrypts data keys (so data
    /// protected by it stays readable) and still exports its public key.
    /// Irreversible.
    Retired,
}

/// Public metadata of a stored key. Never contains private material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    public_key: PublicKeyMaterial,
    created_at: SystemTime,
    status: KeyStatus,
    predecessor: Option<PublicKeyId>,
}

impl KeyInfo {
    /// Builds key metadata (for backend implementations in other crates).
    #[must_use]
    pub fn new(public_key: PublicKeyMaterial, created_at: SystemTime, status: KeyStatus) -> Self {
        Self {
            public_key,
            created_at,
            status,
            predecessor: None,
        }
    }

    /// Records the key this one replaced ([`KeyBackend::rotate`]).
    #[must_use]
    pub fn with_predecessor(mut self, predecessor: Option<PublicKeyId>) -> Self {
        self.predecessor = predecessor;
        self
    }

    /// The key this one replaced, when it was made by
    /// [`KeyBackend::rotate`]. Follow the chain to find every older
    /// version (each stays usable for verification and decryption).
    #[must_use]
    pub fn predecessor(&self) -> Option<PublicKeyId> {
        self.predecessor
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
    /// Backend-specific; a backend that cannot import (a remote service
    /// whose keys are created inside it) returns
    /// [`CryptoError::Unsupported`], as every optional method's default
    /// does. [`CryptoError::NotConfigured`] is for a backend that could
    /// import but lacks its configuration.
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

    /// Stores an existing **classical-only** private key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] unless the backend implements it.
    fn import_classical_key(&self, key: ClassicalPrivateKey) -> Result<KeyInfo> {
        let _ = key;
        Err(unsupported(self, "classical keys"))
    }

    /// Signs exactly the caller's bytes with a stored key, **without** this
    /// crate's transcript framing (see [`RawSignatureScheme`]); for
    /// interoperability only, never the default. Returns the raw signature
    /// bytes (ECDSA `r ‖ s`).
    ///
    /// A raw signature must never verify as one of this crate's framed
    /// signatures. For [`RawSignatureScheme::Ed25519`] that means refusing a
    /// message that begins with `F("legalis-crypto/sign/v1")` (the 30-byte
    /// prefix of every framed transcript); implementations outside this
    /// crate must apply the same rule (see [`RawSignatureScheme`]).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] unless the backend implements it, or
    /// for a scheme the key cannot make (a hybrid key, a digest for a
    /// non-classical scheme); [`CryptoError::KeyUnusable`] for a retired
    /// key or a raw Ed25519 message that begins with the framed-transcript
    /// prefix; [`CryptoError::Malformed`] for a digest of the wrong length.
    fn sign_raw(
        &self,
        id: &PublicKeyId,
        scheme: RawSignatureScheme,
        input: RawSignInput<'_>,
    ) -> Result<Vec<u8>> {
        let _ = (id, scheme, input);
        Err(unsupported(self, "raw signing"))
    }

    /// RSA-OAEP (SHA-256, MGF1-SHA-256, empty label) decryption with a
    /// stored RSA key, typically to unwrap a key wrapped by a cloud KMS or
    /// a peer that only speaks RSA. Retired keys still unwrap. Classical
    /// only.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] unless the backend implements it (which
    /// then also answers [`KeyBackend::can_rsa_oaep_unwrap`]);
    /// [`CryptoError::KeyUnusable`] for a key that is not RSA;
    /// [`CryptoError::VerificationFailed`] for an invalid ciphertext.
    fn rsa_oaep_unwrap(&self, id: &PublicKeyId, ciphertext: &[u8]) -> Result<SecretBytes> {
        let _ = (id, ciphertext);
        Err(unsupported(self, "RSA-OAEP unwrap"))
    }

    /// Whether [`KeyBackend::rsa_oaep_unwrap`] works with the stored key `id`:
    /// `false` for a key that is not RSA, and for an RSA key that a remote
    /// key service keeps for signing only. Ask before encrypting to a stored
    /// key: encryption needs only the public key and always succeeds, also
    /// when nothing could decrypt the result.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] for an unknown key.
    fn can_rsa_oaep_unwrap(&self, id: &PublicKeyId) -> Result<bool> {
        let _ = id;
        Ok(false)
    }

    /// Whether [`KeyBackend::rsa_oaep_unwrap_with_label`] takes a non-empty
    /// label. Ask before encrypting with one: encryption needs only the public
    /// key and always succeeds, also when nothing could decrypt the result.
    fn supports_rsa_oaep_labels(&self) -> bool {
        false
    }

    /// As [`KeyBackend::rsa_oaep_unwrap`] for a ciphertext made with the
    /// OAEP label `label`
    /// ([`ClassicalPublicKey::rsa_oaep_encrypt_with_label`]).
    ///
    /// An empty label is [`KeyBackend::rsa_oaep_unwrap`]. The cloud key
    /// services offer no label, so a remote backend keeps the default for
    /// any other.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for a non-empty label unless the
    /// backend implements it (which then also says so in
    /// [`KeyBackend::supports_rsa_oaep_labels`]); otherwise as for
    /// [`KeyBackend::rsa_oaep_unwrap`], another label being an invalid
    /// ciphertext.
    fn rsa_oaep_unwrap_with_label(
        &self,
        id: &PublicKeyId,
        ciphertext: &[u8],
        label: &[u8],
    ) -> Result<SecretBytes> {
        if label.is_empty() {
            return self.rsa_oaep_unwrap(id, ciphertext);
        }
        Err(unsupported(self, "RSA-OAEP labels"))
    }

    /// Encrypts `plaintext` under a stored data key, binding
    /// `associated_data`. The format of the result is the backend's own;
    /// only [`KeyBackend::open`] of the same backend reads it. This
    /// crate's stores return an [`crate::aead::Envelope`] (`LGAE…`) naming
    /// the data key's id, with associated data
    /// `F("legalis-crypto/keystore/seal/v1") || F(associated_data)`; a
    /// remote key service returns its own envelope (for example the
    /// service's ciphertext blob).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] unless the backend implements it;
    /// [`CryptoError::KeyUnusable`] for a retired key or one that is not a
    /// data key.
    fn seal(&self, id: &PublicKeyId, plaintext: &[u8], associated_data: &[u8]) -> Result<Vec<u8>> {
        let _ = (id, plaintext, associated_data);
        Err(unsupported(self, "data keys"))
    }

    /// Decrypts what [`KeyBackend::seal`] produced (retired keys included).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] unless the backend implements it;
    /// [`CryptoError::VerificationFailed`] for altered data or associated
    /// data; [`CryptoError::KeyNotFound`] for an envelope naming another
    /// key.
    fn open(&self, id: &PublicKeyId, sealed: &[u8], associated_data: &[u8]) -> Result<SecretBytes> {
        let _ = (id, sealed, associated_data);
        Err(unsupported(self, "data keys"))
    }

    /// Envelope encryption: a fresh data-encryption key, returned in
    /// plaintext and wrapped under the stored key, bound to `context`.
    /// Encrypt locally with the plaintext key, drop it, and keep the
    /// wrapped key next to the data. The wrapped form is the backend's own
    /// (only [`KeyBackend::decrypt_data_key`] of the same backend reads
    /// it): this crate's stores make a key of the stored data key's
    /// algorithm and wrap it as an `LGAE` envelope with associated data
    /// `F("legalis-crypto/keystore/data-key/v1") || F(context)`; a remote
    /// key service returns its own ciphertext. Backends outside this crate
    /// build the result with [`GeneratedDataKey::new`].
    ///
    /// # Errors
    ///
    /// As for [`KeyBackend::seal`].
    fn generate_data_key(&self, id: &PublicKeyId, context: &[u8]) -> Result<GeneratedDataKey> {
        let _ = (id, context);
        Err(unsupported(self, "data keys"))
    }

    /// Unwraps a key made by [`KeyBackend::generate_data_key`] (retired
    /// keys included).
    ///
    /// # Errors
    ///
    /// As for [`KeyBackend::open`].
    fn decrypt_data_key(
        &self,
        id: &PublicKeyId,
        wrapped: &[u8],
        context: &[u8],
    ) -> Result<SymmetricKey> {
        let _ = (id, wrapped, context);
        Err(unsupported(self, "data keys"))
    }

    /// Rotates a key: generates a new key of the same kind and algorithm
    /// whose [`KeyInfo::predecessor`] is `id` (recorded in authenticated
    /// metadata), then retires `id`. The old version stays in the store for
    /// verification, decapsulation, unwrapping and opening.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] unless the backend implements it (or
    /// for an RSA size that cannot be generated);
    /// [`CryptoError::KeyUnusable`] when `id` is already retired.
    fn rotate(&self, id: &PublicKeyId) -> Result<KeyInfo> {
        let _ = id;
        Err(unsupported(self, "key rotation"))
    }
}

fn unsupported<B: KeyBackend + ?Sized>(backend: &B, what: &str) -> CryptoError {
    CryptoError::unsupported(format!(
        "{what} in the {} key backend",
        backend.backend_name()
    ))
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
            _ => Err(CryptoError::KeyUnusable {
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
            _ => Err(CryptoError::KeyUnusable {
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
    Classical(ClassicalPrivateKey),
    DataKey {
        descriptor: DataKeyDescriptor,
        key: SymmetricKey,
    },
}

fn unusable(id: &PublicKeyId, reason: &'static str) -> CryptoError {
    CryptoError::KeyUnusable {
        key_id: id.to_string(),
        reason: reason.into(),
    }
}

impl StoredSecret {
    pub(crate) fn generate(spec: KeySpec) -> Result<Self> {
        Ok(match spec {
            KeySpec::Signing(alg) => StoredSecret::Signing(SigningKey::generate(alg)?),
            KeySpec::Encryption(alg) => {
                StoredSecret::Encryption(RecipientSecretKey::generate(alg)?)
            }
            KeySpec::Classical(spec) => {
                StoredSecret::Classical(ClassicalPrivateKey::generate(spec)?)
            }
            KeySpec::DataKey(alg) => StoredSecret::DataKey {
                descriptor: DataKeyDescriptor::generate(alg)?,
                key: SymmetricKey::generate(alg)?,
            },
        })
    }

    /// The secret encoding, for wrapping by the software store: `LGSK…`,
    /// `LGDK…`, PKCS#8 DER, or the 32 data-key bytes.
    pub(crate) fn export(&self) -> Result<SecretBytes> {
        Ok(match self {
            StoredSecret::Signing(k) => k.export_secret(),
            StoredSecret::Encryption(k) => k.export_secret(),
            StoredSecret::Classical(k) => k.to_pkcs8_der()?,
            StoredSecret::DataKey { key, .. } => SecretBytes::from_slice(key.expose_secret()),
        })
    }

    pub(crate) fn public(&self) -> PublicKeyMaterial {
        match self {
            StoredSecret::Signing(k) => PublicKeyMaterial::Signing(k.public_key().clone()),
            StoredSecret::Encryption(k) => PublicKeyMaterial::Encryption(k.public_key().clone()),
            StoredSecret::Classical(k) => PublicKeyMaterial::Classical(k.public_key().clone()),
            StoredSecret::DataKey { descriptor, .. } => {
                PublicKeyMaterial::DataKey(descriptor.clone())
            }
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
            StoredSecret::Classical(_) => Err(unusable(
                id,
                "a classical key makes only raw signatures (sign_raw)",
            )),
            _ => Err(unusable(id, "not a signing key")),
        }
    }

    pub(crate) fn decapsulate(
        &self,
        id: &PublicKeyId,
        ciphertext: &KemCiphertext,
    ) -> Result<KemSharedSecret> {
        match self {
            StoredSecret::Encryption(k) => k.decapsulate(ciphertext),
            _ => Err(unusable(id, "not an encryption key")),
        }
    }

    /// Raw signing; the caller has checked the key is not retired.
    pub(crate) fn sign_raw(
        &self,
        id: &PublicKeyId,
        scheme: RawSignatureScheme,
        input: RawSignInput<'_>,
    ) -> Result<Vec<u8>> {
        match (self, scheme, input) {
            (StoredSecret::Classical(k), RawSignatureScheme::Classical(alg), input) => {
                let sig = match input {
                    RawSignInput::Message(m) => k.sign(alg, m)?,
                    RawSignInput::Digest(d) => k.sign_digest(alg, d)?,
                };
                Ok(sig.as_bytes().to_vec())
            }
            (StoredSecret::Signing(k), scheme, RawSignInput::Message(m)) => {
                let fits = match scheme {
                    RawSignatureScheme::Ed25519 => k.algorithm() == SignatureAlgorithm::Ed25519,
                    RawSignatureScheme::MlDsa => matches!(
                        k.algorithm(),
                        SignatureAlgorithm::MlDsa65 | SignatureAlgorithm::MlDsa87
                    ),
                    RawSignatureScheme::SlhDsa => {
                        !k.algorithm().is_hybrid() && k.algorithm().name().starts_with("slh-dsa-")
                    }
                    _ => false,
                };
                if !fits {
                    return Err(CryptoError::unsupported(format!(
                        "raw {scheme:?} signature with a {} key",
                        k.algorithm()
                    )));
                }
                k.sign_unframed(&mut SystemRandom, m)
            }
            (StoredSecret::Signing(_), _, _) => Err(CryptoError::unsupported(
                "raw signing of a digest with a non-classical key",
            )),
            (StoredSecret::Classical(_), _, _) => Err(CryptoError::unsupported(
                "a classical key signs only with RawSignatureScheme::Classical",
            )),
            _ => Err(unusable(id, "not a signing key")),
        }
    }

    pub(crate) fn is_rsa(&self) -> bool {
        matches!(self, StoredSecret::Classical(k) if k.key_type() == ClassicalKeyType::Rsa)
    }

    pub(crate) fn rsa_oaep_unwrap(
        &self,
        id: &PublicKeyId,
        ciphertext: &[u8],
        label: &[u8],
    ) -> Result<SecretBytes> {
        match self {
            StoredSecret::Classical(k) if k.key_type() == ClassicalKeyType::Rsa => {
                k.rsa_oaep_decrypt_with_label(ciphertext, label)
            }
            _ => Err(unusable(id, "not an RSA key")),
        }
    }

    fn data_key(&self, id: &PublicKeyId) -> Result<(&DataKeyDescriptor, &SymmetricKey)> {
        match self {
            StoredSecret::DataKey { descriptor, key } => Ok((descriptor, key)),
            _ => Err(unusable(id, "not a data key")),
        }
    }

    pub(crate) fn seal(&self, id: &PublicKeyId, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let (d, k) = self.data_key(id)?;
        seal_with(d, k, plaintext, aad)
    }

    pub(crate) fn open(&self, id: &PublicKeyId, sealed: &[u8], aad: &[u8]) -> Result<SecretBytes> {
        let (d, k) = self.data_key(id)?;
        open_with(d, k, sealed, aad)
    }

    pub(crate) fn generate_data_key(
        &self,
        id: &PublicKeyId,
        context: &[u8],
    ) -> Result<GeneratedDataKey> {
        let (d, k) = self.data_key(id)?;
        generate_data_key_with(d, k, context)
    }

    pub(crate) fn decrypt_data_key(
        &self,
        id: &PublicKeyId,
        wrapped: &[u8],
        context: &[u8],
    ) -> Result<SymmetricKey> {
        let (d, k) = self.data_key(id)?;
        decrypt_data_key_with(d, k, wrapped, context)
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
