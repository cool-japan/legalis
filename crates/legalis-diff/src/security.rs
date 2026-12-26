//! Security features for diff operations.
//!
//! - **Signing**: a [`KeyPair`] is a hybrid Ed25519 + ML-DSA-65 key of
//!   [`legalis_crypto::sign`]. A signature covers the diff, the time of
//!   signing and the public key of the signer.
//! - **Encryption**: an [`EncryptionKey`] encrypts with an authenticated
//!   cipher (XChaCha20-Poly1305 by default) in the envelope of
//!   [`legalis_crypto::aead`]; an altered ciphertext does not decrypt.
//! - **Audit trail**: every entry is signed over the entry before it, and a
//!   hash chain covers entries and signatures.
//! - **Access control**: role-based access control for diff operations.
//!
//! # Whose key?
//!
//! A signed diff names its signer itself, which proves nothing. Verify with
//! the key you expect ([`verify_signature`]) or with the keys you trust
//! ([`verify_with`], [`AuditTrail::verify_with`]).
//!
//! # Data of 0.1.6
//!
//! The signatures of 0.1.6 were unkeyed 8-byte hashes and its encryption an
//! XOR with the key. Such signatures are reported as
//! [`SignatureStatus::LegacyUnverifiable`] and never as valid;
//! [`re_sign_diff`] and [`AuditTrail::re_sign`] sign the content anew, on the
//! word of whoever holds the new key. [`decrypt_diff`] refuses such
//! ciphertexts; [`decrypt_legacy_v016`] reads them, without any proof of who
//! wrote them.
//!
//! # Examples
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType};
//! use legalis_diff::{diff, security::{sign_diff, verify_signature, KeyPair}};
//!
//! let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
//! let new = old.clone();
//! let diff_result = diff(&old, &new)?;
//!
//! let keypair = KeyPair::try_generate()?;
//! let signed = sign_diff(&diff_result, &keypair)?;
//! assert!(verify_signature(&signed, &keypair.public_key())?);
//!
//! let mut forged = signed.clone();
//! forged.diff.statute_id = "other".to_string();
//! assert!(!verify_signature(&forged, &keypair.public_key())?);
//! # Ok::<(), legalis_diff::DiffError>(())
//! ```

use crate::crypto_contexts::{AUDIT_CHAIN, AUDIT_ENTRY_SIGNATURE, DIFF_ENCRYPTION, DIFF_SIGNATURE};
use crate::digests::canonical_diff_bytes;
use crate::runtime::unix_seconds;
use crate::{DiffError, DiffResult, StatuteDiff};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::aead::{self, AeadAlgorithm, Envelope, KeyId, KeyRing, SymmetricKey};
use legalis_crypto::canonical::to_canonical_bytes;
use legalis_crypto::encoding::hex_encode;
use legalis_crypto::hash::{HashAlgorithm, PrefixedDigest};
use legalis_crypto::sign::{self, PublicKeyId, Signature, SigningKey, TrustStore};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Length of a signature and of a chain hash of 0.1.6.
const LEGACY_HASH_LEN: usize = 8;
/// What 0.1.6 wrote into every [`EncryptedDiff`].
const LEGACY_IV: &[u8] = b"initialization_v";
const LEGACY_ALGORITHM: &str = "AES-256-GCM";
/// Start of [`EncryptedDiff::algorithm`]; the name of the cipher follows.
const ENVELOPE_PREFIX: &str = "legalis-envelope-v1:";
/// Key id of envelopes made with a single [`EncryptionKey`].
const SINGLE_KEY_ID: &str = "legalis-diff";

/// A cryptographic key pair for signing diffs.
#[derive(Clone)]
pub struct KeyPair {
    /// `None` when no key could be made: signing then fails.
    key: Option<Arc<SigningKey>>,
}

impl KeyPair {
    /// Generate a new keypair.
    ///
    /// When the operating system gives no randomness, the pair has an empty
    /// public key and every signing operation fails; [`Self::try_generate`]
    /// reports that at once.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::KeyPair;
    ///
    /// let keypair = KeyPair::generate();
    /// assert!(!keypair.public_key().is_empty());
    /// ```
    pub fn generate() -> Self {
        Self::try_generate().unwrap_or(Self { key: None })
    }

    /// Generates a new hybrid Ed25519 + ML-DSA-65 key pair.
    ///
    /// # Errors
    ///
    /// When the operating system gives no randomness.
    pub fn try_generate() -> DiffResult<Self> {
        Ok(SigningKey::generate(Default::default())?.into())
    }

    /// The key, for storing it with [`SigningKey::export_secret`] or for the
    /// other uses of [`legalis_crypto::sign`].
    #[must_use]
    pub fn signing_key(&self) -> Option<&SigningKey> {
        self.key.as_deref()
    }

    /// Get the public key.
    pub fn public_key(&self) -> PublicKey {
        PublicKey {
            bytes: self
                .key
                .as_ref()
                .map(|key| key.public_key().to_bytes())
                .unwrap_or_default(),
        }
    }

    fn sign(&self, context: &str, message: &[u8]) -> DiffResult<Vec<u8>> {
        let key = self.key.as_ref().ok_or_else(|| {
            DiffError::UnsupportedOperation(
                "this key pair has no key: generating it failed".to_string(),
            )
        })?;
        Ok(key.sign(context, message)?.to_bytes())
    }
}

impl From<SigningKey> for KeyPair {
    fn from(key: SigningKey) -> Self {
        Self {
            key: Some(Arc::new(key)),
        }
    }
}

/// A public key for verifying signatures.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct PublicKey {
    bytes: Vec<u8>,
}

impl PublicKey {
    /// Check if the public key is empty.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// The encoded key.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The key as [`legalis_crypto::sign`] uses it, for example to put it into
    /// a [`TrustStore`].
    ///
    /// # Errors
    ///
    /// [`DiffError::SerializationError`] when the bytes are not a public key;
    /// the placeholder key of 0.1.6 is none.
    pub fn to_key(&self) -> DiffResult<sign::PublicKey> {
        Ok(sign::PublicKey::from_bytes(&self.bytes)?)
    }
}

impl From<&sign::PublicKey> for PublicKey {
    fn from(key: &sign::PublicKey) -> Self {
        Self {
            bytes: key.to_bytes(),
        }
    }
}

/// A signed diff with cryptographic signature.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct SignedDiff {
    /// The diff data
    pub diff: StatuteDiff,
    /// Cryptographic signature
    pub signature: Vec<u8>,
    /// Public key of signer
    pub signer_public_key: PublicKey,
    /// Timestamp when signed
    pub signed_at: u64,
}

impl SignedDiff {
    /// Whether the signature is one of 0.1.6, which proves nothing.
    #[must_use]
    pub fn is_legacy(&self) -> bool {
        self.signature.len() == LEGACY_HASH_LEN
    }

    fn message(&self) -> DiffResult<Vec<u8>> {
        diff_message(&self.diff, self.signed_at, &self.signer_public_key)
    }
}

fn diff_message(diff: &StatuteDiff, signed_at: u64, signer: &PublicKey) -> DiffResult<Vec<u8>> {
    let diff = String::from_utf8(canonical_diff_bytes(diff)?)
        .map_err(|err| DiffError::SerializationError(err.to_string()))?;
    // The time as text: canonical JSON has no integers above 2^53.
    Ok(to_canonical_bytes(&(
        diff,
        signed_at.to_string(),
        hex_encode(&signer.bytes),
    ))?)
}

/// What is known about the signature of a [`SignedDiff`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignatureStatus {
    /// A trusted key signed exactly this content.
    Valid {
        /// The key.
        key_id: PublicKeyId,
    },
    /// The signature is not one of a trusted key over this content.
    Invalid {
        /// Why.
        reason: String,
    },
    /// A signature of 0.1.6. It was made without a key, so nobody can tell
    /// who made it. Treat the diff as unsigned.
    LegacyUnverifiable,
}

impl SignatureStatus {
    /// Whether a trusted key signed exactly this content.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }
}

/// Sign a diff with a keypair.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, security::{sign_diff, KeyPair}};
///
/// let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = old.clone();
/// let diff_result = diff(&old, &new).unwrap();
///
/// let keypair = KeyPair::generate();
/// let signed = sign_diff(&diff_result, &keypair).unwrap();
/// ```
///
/// # Errors
///
/// Returns an error if serialization or signing fails.
pub fn sign_diff(diff: &StatuteDiff, keypair: &KeyPair) -> DiffResult<SignedDiff> {
    sign_diff_at(diff, keypair, &SystemClock)
}

/// [`sign_diff`] with the time of a clock.
///
/// # Errors
///
/// As [`sign_diff`].
pub fn sign_diff_at(
    diff: &StatuteDiff,
    keypair: &KeyPair,
    clock: &dyn Clock,
) -> DiffResult<SignedDiff> {
    let signer_public_key = keypair.public_key();
    let signed_at = unix_seconds(clock);
    let message = diff_message(diff, signed_at, &signer_public_key)?;
    Ok(SignedDiff {
        diff: diff.clone(),
        signature: keypair.sign(DIFF_SIGNATURE, &message)?,
        signer_public_key,
        signed_at,
    })
}

/// Signs the content of an already signed diff with another key, at the time
/// of a clock. This is the way to bring a signature of 0.1.6 up to date: the
/// old one proves nothing, so the holder of the new key vouches for the
/// content from now on.
///
/// # Errors
///
/// As [`sign_diff`].
pub fn re_sign_diff(
    signed: &SignedDiff,
    keypair: &KeyPair,
    clock: &dyn Clock,
) -> DiffResult<SignedDiff> {
    sign_diff_at(&signed.diff, keypair, clock)
}

/// Verify the signature of a signed diff.
///
/// `true` means that the holder of `public_key` signed exactly this diff, at
/// the time the signer stated. A signature of 0.1.6 is never `true`; see
/// [`signature_status`] for the difference.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, security::{sign_diff, verify_signature, KeyPair}};
///
/// let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = old.clone();
/// let diff_result = diff(&old, &new).unwrap();
///
/// let keypair = KeyPair::generate();
/// let signed = sign_diff(&diff_result, &keypair).unwrap();
///
/// assert!(verify_signature(&signed, &keypair.public_key()).unwrap());
/// ```
///
/// # Errors
///
/// Returns an error if serialization fails, or if `public_key` is not a key.
pub fn verify_signature(signed: &SignedDiff, public_key: &PublicKey) -> DiffResult<bool> {
    if signed.is_legacy() {
        return Ok(false);
    }
    let key = public_key.to_key()?;
    let Ok(signature) = Signature::from_bytes(&signed.signature) else {
        return Ok(false);
    };
    Ok(signed.signer_public_key.bytes == public_key.bytes
        && key
            .verify(DIFF_SIGNATURE, &signed.message()?, &signature)
            .is_ok())
}

/// Checks a signed diff against the keys the caller trusts, each at the time
/// the signer stated.
///
/// The time of signing is the signer's own word. A key that was revoked
/// because it leaked can still sign with an earlier time; anchor the diff
/// ([`crate::blockchain::anchoring`]) where that matters.
///
/// # Errors
///
/// [`DiffError::SerializationError`] when the diff cannot be serialized.
pub fn signature_status(signed: &SignedDiff, trusted: &TrustStore) -> DiffResult<SignatureStatus> {
    if signed.is_legacy() {
        return Ok(SignatureStatus::LegacyUnverifiable);
    }
    let message = signed.message()?;
    let verified = Signature::from_bytes(&signed.signature)
        .map_err(|err| err.to_string())
        .and_then(|signature| {
            let at = instant(signed.signed_at).ok_or("the time of signing is out of range")?;
            trusted
                .verify_at(at, DIFF_SIGNATURE, &message, &signature)
                .map_err(|err| err.to_string())
        });
    let signer = signed.signer_public_key.to_key().map(|key| key.key_id());
    Ok(match (verified, signer) {
        (Ok(key_id), Ok(signer)) if key_id == signer => SignatureStatus::Valid { key_id },
        (Ok(_), _) => SignatureStatus::Invalid {
            reason: "the diff names another signer than its signature".to_string(),
        },
        (Err(reason), _) => SignatureStatus::Invalid { reason },
    })
}

/// [`signature_status`] as a result: the key that signed the diff.
///
/// # Errors
///
/// [`DiffError::AuthenticationFailed`] unless the status is
/// [`SignatureStatus::Valid`].
pub fn verify_with(signed: &SignedDiff, trusted: &TrustStore) -> DiffResult<PublicKeyId> {
    match signature_status(signed, trusted)? {
        SignatureStatus::Valid { key_id } => Ok(key_id),
        SignatureStatus::Invalid { reason } => Err(DiffError::AuthenticationFailed(reason)),
        SignatureStatus::LegacyUnverifiable => Err(DiffError::AuthenticationFailed(
            "a signature of 0.1.6 cannot be verified; use re_sign_diff".to_string(),
        )),
    }
}

fn instant(seconds: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

/// Detect if a diff has been tampered with.
///
/// `false` means that the signature of `public_key` covers exactly this diff.
/// `true` means that this is not proven, also for a signature of 0.1.6.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, security::{sign_diff, detect_tampering, KeyPair}};
///
/// let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = old.clone();
/// let diff_result = diff(&old, &new).unwrap();
///
/// let keypair = KeyPair::generate();
/// let signed = sign_diff(&diff_result, &keypair).unwrap();
///
/// // Should not be tampered
/// assert!(!detect_tampering(&signed, &keypair.public_key()).unwrap());
/// ```
///
/// # Errors
///
/// As [`verify_signature`].
pub fn detect_tampering(signed: &SignedDiff, public_key: &PublicKey) -> DiffResult<bool> {
    Ok(!verify_signature(signed, public_key)?)
}

/// Encrypted diff data.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct EncryptedDiff {
    /// The envelope of [`legalis_crypto::aead::Envelope`]: version, cipher,
    /// key id, nonce, ciphertext and tag
    pub ciphertext: Vec<u8>,
    /// Initialization vector (IV): a copy of the nonce in the envelope
    pub iv: Vec<u8>,
    /// Encryption algorithm used: `legalis-envelope-v1:` and the name of the
    /// cipher
    pub algorithm: String,
}

impl EncryptedDiff {
    /// Whether this was written by 0.1.6 (an XOR with the key).
    #[must_use]
    pub fn is_legacy(&self) -> bool {
        self.algorithm == LEGACY_ALGORITHM && self.iv == LEGACY_IV
    }

    fn seal(envelope: &Envelope) -> Self {
        Self {
            ciphertext: envelope.to_bytes(),
            iv: envelope.nonce().to_vec(),
            algorithm: format!("{ENVELOPE_PREFIX}{}", envelope.algorithm().name()),
        }
    }

    fn envelope(&self) -> DiffResult<Envelope> {
        if self.is_legacy() {
            return Err(DiffError::AuthenticationFailed(
                "this diff was written by 0.1.6, whose encryption was not one; \
                 decrypt_legacy_v016 reads it"
                    .to_string(),
            ));
        }
        let envelope = Envelope::from_bytes(&self.ciphertext)?;
        if self.iv != envelope.nonce()
            || self.algorithm != format!("{ENVELOPE_PREFIX}{}", envelope.algorithm().name())
        {
            return Err(DiffError::AuthenticationFailed(
                "the encrypted diff states another algorithm or nonce than its envelope"
                    .to_string(),
            ));
        }
        Ok(envelope)
    }
}

/// Encryption key for diff encryption.
pub struct EncryptionKey {
    /// `None` when the key could not be made: every use then fails.
    key: Option<SymmetricKey>,
}

impl EncryptionKey {
    /// Generate a new encryption key.
    ///
    /// When the operating system gives no randomness, every use of the key
    /// fails; [`Self::try_generate`] reports that at once.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::EncryptionKey;
    ///
    /// let key = EncryptionKey::generate();
    /// ```
    pub fn generate() -> Self {
        Self::try_generate().unwrap_or(Self { key: None })
    }

    /// Generates a new key.
    ///
    /// # Errors
    ///
    /// When the operating system gives no randomness.
    pub fn try_generate() -> DiffResult<Self> {
        Ok(SymmetricKey::generate(AeadAlgorithm::default())?.into())
    }

    /// Create an encryption key from bytes.
    ///
    /// The key must be 32 random bytes. With any other length every use of
    /// the key fails; [`Self::try_from_bytes`] reports that at once.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self::try_from_bytes(&bytes).unwrap_or(Self { key: None })
    }

    /// Creates a key from 32 random bytes. To get a key from a password or
    /// from other material, use [`SymmetricKey::from_password`] or
    /// [`SymmetricKey::derive`].
    ///
    /// # Errors
    ///
    /// When there are not exactly 32 bytes.
    pub fn try_from_bytes(bytes: &[u8]) -> DiffResult<Self> {
        Ok(SymmetricKey::from_slice(AeadAlgorithm::default(), bytes)?.into())
    }

    fn usable(&self) -> DiffResult<&SymmetricKey> {
        self.key.as_ref().ok_or_else(|| {
            DiffError::UnsupportedOperation(
                "this encryption key is unusable: it was not made from 32 bytes, or generating \
                 it failed"
                    .to_string(),
            )
        })
    }
}

impl From<SymmetricKey> for EncryptionKey {
    fn from(key: SymmetricKey) -> Self {
        Self { key: Some(key) }
    }
}

/// Encrypt a diff.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, security::{encrypt_diff, EncryptionKey}};
///
/// let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = old.clone();
/// let diff_result = diff(&old, &new).unwrap();
///
/// let key = EncryptionKey::generate();
/// let encrypted = encrypt_diff(&diff_result, &key).unwrap();
/// ```
///
/// # Errors
///
/// Returns an error if the key is unusable or if encryption or serialization
/// fails.
pub fn encrypt_diff(diff: &StatuteDiff, key: &EncryptionKey) -> DiffResult<EncryptedDiff> {
    let envelope = aead::seal(
        key.usable()?,
        &KeyId::new(SINGLE_KEY_ID)?,
        &canonical_diff_bytes(diff)?,
        DIFF_ENCRYPTION.as_bytes(),
    )?;
    Ok(EncryptedDiff::seal(&envelope))
}

/// Encrypts a diff with the primary key of a key ring, for keys that are
/// rotated: the envelope names its key.
///
/// # Errors
///
/// As [`encrypt_diff`], and when the ring has no primary key.
pub fn encrypt_diff_with(diff: &StatuteDiff, keys: &KeyRing) -> DiffResult<EncryptedDiff> {
    let envelope = keys.encrypt(&canonical_diff_bytes(diff)?, DIFF_ENCRYPTION.as_bytes())?;
    Ok(EncryptedDiff::seal(&envelope))
}

/// Decrypt an encrypted diff.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, security::{encrypt_diff, decrypt_diff, EncryptionKey}};
///
/// let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = old.clone();
/// let diff_result = diff(&old, &new).unwrap();
///
/// let key = EncryptionKey::generate();
/// let encrypted = encrypt_diff(&diff_result, &key).unwrap();
/// let decrypted = decrypt_diff(&encrypted, &key).unwrap();
///
/// assert_eq!(diff_result.statute_id, decrypted.statute_id);
/// ```
///
/// # Errors
///
/// [`DiffError::AuthenticationFailed`] when the key is another one, when
/// anything was altered, and for data of 0.1.6 (see [`decrypt_legacy_v016`]).
pub fn decrypt_diff(encrypted: &EncryptedDiff, key: &EncryptionKey) -> DiffResult<StatuteDiff> {
    let plaintext = aead::open(
        key.usable()?,
        &KeyId::new(SINGLE_KEY_ID)?,
        &encrypted.envelope()?,
        DIFF_ENCRYPTION.as_bytes(),
    )?;
    parse_diff(&plaintext)
}

/// Decrypts a diff with the key of a key ring that its envelope names.
///
/// # Errors
///
/// As [`decrypt_diff`], and when the ring does not have the key.
pub fn decrypt_diff_with(encrypted: &EncryptedDiff, keys: &KeyRing) -> DiffResult<StatuteDiff> {
    parse_diff(&keys.decrypt(&encrypted.envelope()?, DIFF_ENCRYPTION.as_bytes())?)
}

/// Reads a diff that 0.1.6 "encrypted" (an XOR with the repeated key, under
/// the name AES-256-GCM).
///
/// The content was neither secret nor protected against changes: anyone could
/// read and alter it. Check it, encrypt it anew with [`encrypt_diff`], and do
/// not use the old key again. For the key of 0.1.6's
/// `EncryptionKey::generate()`, which was a constant, pass
/// [`LEGACY_V016_GENERATED_KEY`].
///
/// # Errors
///
/// [`DiffError::InvalidComparison`] for data that 0.1.6 did not write or an
/// empty key, [`DiffError::SerializationError`] when the result is not a diff
/// (the key is another one).
pub fn decrypt_legacy_v016(encrypted: &EncryptedDiff, key: &[u8]) -> DiffResult<StatuteDiff> {
    if !encrypted.is_legacy() || key.is_empty() {
        return Err(DiffError::InvalidComparison(
            "not a diff encrypted by 0.1.6, or an empty key".to_string(),
        ));
    }
    let plaintext: Vec<u8> = encrypted
        .ciphertext
        .iter()
        .zip(key.iter().cycle())
        .map(|(byte, key)| byte ^ key)
        .collect();
    parse_diff(&plaintext)
}

/// The key that every `EncryptionKey::generate()` of 0.1.6 returned.
pub const LEGACY_V016_GENERATED_KEY: &[u8] = b"encryption_key_32_bytes_long!!!";

fn parse_diff(json: &[u8]) -> DiffResult<StatuteDiff> {
    serde_json::from_slice(json)
        .map_err(|e| DiffError::SerializationError(format!("Failed to deserialize diff: {}", e)))
}

/// Audit trail entry.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct AuditEntry {
    /// Timestamp
    pub timestamp: u64,
    /// User who performed the action
    pub user: String,
    /// Action performed
    pub action: String,
    /// Diff ID
    pub diff_id: String,
    /// Signature of this entry and of everything before it
    pub signature: Vec<u8>,
}

/// Audit trail with integrity verification.
///
/// Each entry is signed together with the chain hash before it, so an entry
/// cannot be altered, removed from the middle, inserted or moved without the
/// signing key. Entries cut off at the end leave a shorter trail that is
/// valid in itself: compare [`AuditTrail::chain_hash`] with a copy kept
/// elsewhere, or anchor it ([`crate::blockchain::anchoring`]).
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct AuditTrail {
    /// List of audit entries
    pub entries: Vec<AuditEntry>,
    /// Chain hash for integrity
    pub chain_hash: Vec<u8>,
}

impl AuditTrail {
    /// Create a new audit trail.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::AuditTrail;
    ///
    /// let trail = AuditTrail::new();
    /// assert!(trail.entries.is_empty());
    /// ```
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            chain_hash: Vec::new(),
        }
    }

    /// Whether the trail was written by 0.1.6, whose signatures and chain hash
    /// prove nothing. [`Self::re_sign`] brings it up to date.
    #[must_use]
    pub fn is_legacy(&self) -> bool {
        self.chain_hash.len() == LEGACY_HASH_LEN
    }

    /// Add an entry to the audit trail.
    ///
    /// When the entry cannot be signed, or the trail is one of 0.1.6, the
    /// action is still recorded, but the trail loses its chain hash and never
    /// verifies again.
    #[deprecated(
        since = "0.1.7",
        note = "cannot report a failure; use try_add_entry or try_add_entry_at"
    )]
    pub fn add_entry(&mut self, user: &str, action: &str, diff_id: &str, keypair: &KeyPair) {
        if self.try_add_entry(user, action, diff_id, keypair).is_err() {
            self.entries.push(AuditEntry {
                timestamp: unix_seconds(&SystemClock),
                user: user.to_string(),
                action: action.to_string(),
                diff_id: diff_id.to_string(),
                signature: Vec::new(),
            });
            self.chain_hash.clear();
        }
    }

    /// Adds a signed entry.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::{AuditTrail, KeyPair};
    ///
    /// let mut trail = AuditTrail::new();
    /// let keypair = KeyPair::try_generate()?;
    ///
    /// trail.try_add_entry("alice", "view_diff", "diff-123", &keypair)?;
    /// assert_eq!(trail.entries.len(), 1);
    /// # Ok::<(), legalis_diff::DiffError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// When signing fails, or when the trail has no chain hash of this version
    /// to continue. Nothing is recorded then.
    pub fn try_add_entry(
        &mut self,
        user: &str,
        action: &str,
        diff_id: &str,
        keypair: &KeyPair,
    ) -> DiffResult<()> {
        self.try_add_entry_at(user, action, diff_id, keypair, &SystemClock)
    }

    /// [`Self::try_add_entry`] with the time of a clock.
    ///
    /// # Errors
    ///
    /// As [`Self::try_add_entry`].
    pub fn try_add_entry_at(
        &mut self,
        user: &str,
        action: &str,
        diff_id: &str,
        keypair: &KeyPair,
        clock: &dyn Clock,
    ) -> DiffResult<()> {
        let previous = self.head()?;
        self.append(
            unix_seconds(clock),
            [user, action, diff_id],
            keypair,
            previous,
        )
    }

    fn append(
        &mut self,
        timestamp: u64,
        [user, action, diff_id]: [&str; 3],
        keypair: &KeyPair,
        previous: Option<PrefixedDigest>,
    ) -> DiffResult<()> {
        let mut entry = AuditEntry {
            timestamp,
            user: user.to_string(),
            action: action.to_string(),
            diff_id: diff_id.to_string(),
            signature: Vec::new(),
        };
        let index = self.entries.len();
        let message = entry_message(index, previous.as_ref(), &entry)?;
        entry.signature = keypair.sign(AUDIT_ENTRY_SIGNATURE, &message)?;
        let head = link(index, previous.as_ref(), &entry)?;
        self.chain_hash = head.as_bytes().to_vec();
        self.entries.push(entry);
        Ok(())
    }

    /// The chain hash as a digest; `None` for an empty trail.
    fn head(&self) -> DiffResult<Option<PrefixedDigest>> {
        if self.entries.is_empty() && self.chain_hash.is_empty() {
            return Ok(None);
        }
        if self.is_legacy() {
            return Err(DiffError::ChainIntegrity(
                "the trail was written by 0.1.6; use re_sign first".to_string(),
            ));
        }
        PrefixedDigest::new(HashAlgorithm::Sha256, self.chain_hash.clone())
            .map(Some)
            .map_err(|_| DiffError::ChainIntegrity("the trail has no chain hash".to_string()))
    }

    /// Always `false`: without a trusted key nobody can tell who wrote the
    /// entries.
    #[deprecated(
        since = "0.1.7",
        note = "always false: no trusted key; use verify_with (or verify_consistency for the hash chain alone)"
    )]
    pub fn verify_integrity(&self) -> bool {
        false
    }

    /// Checks the hash chain, and nothing else: whoever altered the trail
    /// could have computed the chain anew. Use [`Self::verify_with`] to know
    /// who wrote it.
    ///
    /// # Errors
    ///
    /// [`DiffError::ChainIntegrity`] when the chain hash is not the one of the
    /// entries, also for a trail of 0.1.6.
    pub fn verify_consistency(&self) -> DiffResult<()> {
        self.walk(|_, _, _| Ok(()))
    }

    /// Checks the hash chain, and the signature of every entry against the
    /// keys the caller trusts at the time of the entry.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_crypto::sign::{TrustStore, Validity};
    /// use legalis_diff::security::{AuditTrail, KeyPair};
    ///
    /// let keypair = KeyPair::try_generate()?;
    /// let mut trusted = TrustStore::new();
    /// trusted.insert(keypair.public_key().to_key()?, Validity::unbounded())?;
    ///
    /// let mut trail = AuditTrail::new();
    /// trail.try_add_entry("alice", "view_diff", "diff-123", &keypair)?;
    /// assert!(trail.verify_with(&trusted).is_ok());
    ///
    /// trail.entries[0].user = "bob".to_string();
    /// assert!(trail.verify_with(&trusted).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`DiffError::ChainIntegrity`] as [`Self::verify_consistency`],
    /// [`DiffError::AuthenticationFailed`] when an entry is not signed by a
    /// trusted key.
    pub fn verify_with(&self, trusted: &TrustStore) -> DiffResult<()> {
        self.walk(|index, previous, entry| {
            let failed = |reason: String| {
                DiffError::AuthenticationFailed(format!("entry {}: {reason}", index + 1))
            };
            let signature =
                Signature::from_bytes(&entry.signature).map_err(|err| failed(err.to_string()))?;
            let at = instant(entry.timestamp)
                .ok_or_else(|| failed("the time is out of range".to_string()))?;
            let message = entry_message(index, previous, entry)?;
            trusted
                .verify_at(at, AUDIT_ENTRY_SIGNATURE, &message, &signature)
                .map_err(|err| failed(err.to_string()))?;
            Ok(())
        })
    }

    fn walk(
        &self,
        mut check: impl FnMut(usize, Option<&PrefixedDigest>, &AuditEntry) -> DiffResult<()>,
    ) -> DiffResult<()> {
        let stated = self.head()?;
        let mut previous = None;
        for (index, entry) in self.entries.iter().enumerate() {
            check(index, previous.as_ref(), entry)?;
            previous = Some(link(index, previous.as_ref(), entry)?);
        }
        if previous == stated {
            Ok(())
        } else {
            Err(DiffError::ChainIntegrity(
                "the chain hash is not the one of the entries".to_string(),
            ))
        }
    }

    /// A copy of the trail with the same entries, signed with `keypair`: the
    /// way to bring a trail of 0.1.6 up to date. The old signatures prove
    /// nothing, so the holder of the key vouches for the entries; a last entry
    /// (`re_sign_audit_trail`, by `user`) records that.
    ///
    /// # Errors
    ///
    /// When signing fails.
    pub fn re_sign(&self, user: &str, keypair: &KeyPair, clock: &dyn Clock) -> DiffResult<Self> {
        let mut trail = Self::new();
        for entry in &self.entries {
            let fields = [
                entry.user.as_str(),
                entry.action.as_str(),
                entry.diff_id.as_str(),
            ];
            let previous = trail.head()?;
            trail.append(entry.timestamp, fields, keypair, previous)?;
        }
        let source = hex_encode(&self.chain_hash);
        trail.try_add_entry_at(user, "re_sign_audit_trail", &source, keypair, clock)?;
        Ok(trail)
    }
}

/// What the signature of an entry covers.
fn entry_message(
    index: usize,
    previous: Option<&PrefixedDigest>,
    entry: &AuditEntry,
) -> DiffResult<Vec<u8>> {
    Ok(to_canonical_bytes(&(
        index.to_string(),
        previous.map(ToString::to_string),
        entry.timestamp.to_string(),
        &entry.user,
        &entry.action,
        &entry.diff_id,
    ))?)
}

fn link(
    index: usize,
    previous: Option<&PrefixedDigest>,
    entry: &AuditEntry,
) -> DiffResult<PrefixedDigest> {
    let record = (
        entry.timestamp.to_string(),
        &entry.user,
        &entry.action,
        &entry.diff_id,
        hex_encode(&entry.signature),
    );
    let previous = previous.map(ToString::to_string);
    Ok(legalis_crypto::chain::link_digest(
        HashAlgorithm::Sha256,
        AUDIT_CHAIN,
        index as u64,
        previous.as_deref(),
        &record,
    )?)
}

impl Default for AuditTrail {
    fn default() -> Self {
        Self::new()
    }
}

/// Role-based access control for diff operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// Can only view diffs
    Viewer,
    /// Can view and create diffs
    Analyst,
    /// Can view, create, and modify diffs
    Editor,
    /// Full access to all operations
    Admin,
}

/// Permission for a specific operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    ViewDiff,
    CreateDiff,
    ModifyDiff,
    DeleteDiff,
    SignDiff,
    EncryptDiff,
}

impl Role {
    /// Check if a role has a specific permission.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::{Role, Permission};
    ///
    /// assert!(Role::Admin.has_permission(Permission::DeleteDiff));
    /// assert!(!Role::Viewer.has_permission(Permission::DeleteDiff));
    /// ```
    pub fn has_permission(&self, permission: Permission) -> bool {
        match (self, permission) {
            (_, Permission::ViewDiff) => true, // All roles can view
            (Role::Viewer, _) => false,        // Viewers can only view
            (Role::Analyst, Permission::CreateDiff) => true,
            (Role::Analyst, _) => false,
            (Role::Editor, Permission::DeleteDiff) => false, // Editors can't delete
            (Role::Editor, _) => true,
            (Role::Admin, _) => true, // Admins can do everything
        }
    }
}

/// Access control context for operations.
#[derive(Clone)]
pub struct AccessControl {
    user_roles: std::collections::HashMap<String, Role>,
}

impl AccessControl {
    /// Create a new access control system.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::AccessControl;
    ///
    /// let ac = AccessControl::new();
    /// ```
    pub fn new() -> Self {
        Self {
            user_roles: std::collections::HashMap::new(),
        }
    }

    /// Grant a role to a user.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::{AccessControl, Role};
    ///
    /// let mut ac = AccessControl::new();
    /// ac.grant_role("alice", Role::Admin);
    /// ```
    pub fn grant_role(&mut self, user: &str, role: Role) {
        self.user_roles.insert(user.to_string(), role);
    }

    /// Check if a user has permission for an operation.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::{AccessControl, Role, Permission};
    ///
    /// let mut ac = AccessControl::new();
    /// ac.grant_role("alice", Role::Admin);
    ///
    /// assert!(ac.check_permission("alice", Permission::DeleteDiff).unwrap());
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the user has no role assigned.
    pub fn check_permission(&self, user: &str, permission: Permission) -> DiffResult<bool> {
        let role = self.user_roles.get(user).ok_or_else(|| {
            DiffError::UnsupportedOperation(format!("User '{}' has no assigned role", user))
        })?;

        Ok(role.has_permission(permission))
    }

    /// Revoke a user's role.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::security::{AccessControl, Role};
    ///
    /// let mut ac = AccessControl::new();
    /// ac.grant_role("alice", Role::Admin);
    /// ac.revoke_role("alice");
    /// ```
    pub fn revoke_role(&mut self, user: &str) {
        self.user_roles.remove(user);
    }

    /// Get a user's role.
    pub fn get_role(&self, user: &str) -> Option<Role> {
        self.user_roles.get(user).copied()
    }
}

impl Default for AccessControl {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff;
    use legalis_core::clock::FixedClock;
    use legalis_core::{Effect, EffectType, Statute};

    fn test_statute() -> Statute {
        Statute::new(
            "test-statute",
            "Test Statute",
            Effect::new(EffectType::Grant, "Test effect"),
        )
    }

    fn changed() -> StatuteDiff {
        let mut new = test_statute();
        new.title = "Modified Title".to_string();
        diff(&test_statute(), &new).unwrap()
    }

    fn clock() -> FixedClock {
        FixedClock::from_unix_seconds(1_700_000_000).unwrap()
    }

    fn trusting(keypair: &KeyPair) -> TrustStore {
        let mut trusted = TrustStore::new();
        trusted
            .insert(
                keypair.public_key().to_key().unwrap(),
                sign::Validity::unbounded(),
            )
            .unwrap();
        trusted
    }

    #[test]
    fn a_signature_covers_every_field() {
        let keypair = KeyPair::generate();
        let signed = sign_diff_at(&changed(), &keypair, &clock()).unwrap();
        assert_eq!(signed.signed_at, 1_700_000_000);
        let trusted = trusting(&keypair);
        assert!(verify_signature(&signed, &keypair.public_key()).unwrap());
        assert!(!detect_tampering(&signed, &keypair.public_key()).unwrap());
        assert!(signature_status(&signed, &trusted).unwrap().is_valid());

        let stranger = KeyPair::generate();
        let tamper: [fn(&mut SignedDiff, &KeyPair); 5] = [
            |s, _| s.diff.changes.clear(),
            |s, _| s.diff.impact.notes.push("x".into()),
            |s, _| s.signed_at += 1,
            |s, other| s.signer_public_key = other.public_key(),
            |s, _| {
                let last = s.signature.len() - 1;
                s.signature[last] ^= 1;
            },
        ];
        for change in tamper {
            let mut forged = signed.clone();
            change(&mut forged, &stranger);
            assert!(!verify_signature(&forged, &keypair.public_key()).unwrap());
            assert!(verify_with(&forged, &trusted).is_err());
        }
        assert!(!verify_signature(&signed, &stranger.public_key()).unwrap());
        assert!(verify_with(&signed, &trusting(&stranger)).is_err());
        assert!(verify_with(&signed, &TrustStore::new()).is_err());
    }

    #[test]
    fn two_keys_are_different() {
        let (one, two) = (KeyPair::generate(), KeyPair::generate());
        assert_ne!(one.public_key().as_bytes(), two.public_key().as_bytes());
        let key = EncryptionKey::generate();
        let encrypted = encrypt_diff(&changed(), &key).unwrap();
        assert!(decrypt_diff(&encrypted, &EncryptionKey::generate()).is_err());
    }

    #[test]
    fn an_unusable_key_fails_and_does_not_panic() {
        let no_pair = KeyPair { key: None };
        assert!(no_pair.public_key().is_empty());
        assert!(sign_diff(&changed(), &no_pair).is_err());
        for bytes in [vec![], vec![7; 31], vec![7; 33]] {
            assert!(EncryptionKey::try_from_bytes(&bytes).is_err());
            let key = EncryptionKey::from_bytes(bytes);
            assert!(encrypt_diff(&changed(), &key).is_err());
        }
    }

    #[test]
    fn an_altered_ciphertext_does_not_decrypt() {
        let key = EncryptionKey::from_bytes(vec![7; 32]);
        let encrypted = encrypt_diff(&changed(), &key).unwrap();
        let decrypted = decrypt_diff(&encrypted, &key).unwrap();
        assert_eq!(
            canonical_diff_bytes(&decrypted).unwrap(),
            canonical_diff_bytes(&changed()).unwrap()
        );
        let again = encrypt_diff(&changed(), &key).unwrap();
        assert_ne!(encrypted.ciphertext, again.ciphertext, "fresh nonce");
        for at in 0..encrypted.ciphertext.len() {
            let mut altered = encrypted.clone();
            altered.ciphertext[at] ^= 1;
            assert!(decrypt_diff(&altered, &key).is_err(), "byte {at}");
        }
        let mut altered = encrypted.clone();
        altered.iv[0] ^= 1;
        assert!(decrypt_diff(&altered, &key).is_err());
        let mut altered = encrypted;
        altered.algorithm = "AES-256-GCM".to_string();
        assert!(decrypt_diff(&altered, &key).is_err());
    }

    #[test]
    fn a_key_ring_reads_what_its_older_key_wrote() {
        let algorithm = AeadAlgorithm::Aes256Gcm;
        let key = |fill: u8| SymmetricKey::from_bytes(algorithm, [fill; 32]);
        let mut ring = KeyRing::new();
        ring.insert_primary(KeyId::new("2025").unwrap(), key(1))
            .unwrap();
        let old = encrypt_diff_with(&changed(), &ring).unwrap();
        ring.insert_primary(KeyId::new("2026").unwrap(), key(2))
            .unwrap();
        let new = encrypt_diff_with(&changed(), &ring).unwrap();
        assert!(decrypt_diff_with(&old, &ring).is_ok());
        assert!(decrypt_diff_with(&new, &ring).is_ok());
        ring.remove(&KeyId::new("2025").unwrap()).unwrap();
        assert!(decrypt_diff_with(&old, &ring).is_err());
        assert_eq!(new.algorithm, "legalis-envelope-v1:aes-256-gcm");
    }

    fn trail(keypair: &KeyPair) -> AuditTrail {
        let mut trail = AuditTrail::new();
        for (user, diff_id) in [("alice", "d1"), ("bob", "d2"), ("carol", "d3")] {
            trail
                .try_add_entry_at(user, "view_diff", diff_id, keypair, &clock())
                .unwrap();
        }
        trail
    }

    #[test]
    fn an_audit_trail_detects_every_change() {
        let keypair = KeyPair::generate();
        let trusted = trusting(&keypair);
        let trail = trail(&keypair);
        assert!(trail.verify_consistency().is_ok());
        assert!(trail.verify_with(&trusted).is_ok());
        assert!(trail.verify_with(&TrustStore::new()).is_err());

        let rebuild = |entries: Vec<AuditEntry>| {
            // Whoever alters the trail can compute the hash chain anew.
            let mut previous = None;
            for (index, entry) in entries.iter().enumerate() {
                previous = Some(link(index, previous.as_ref(), entry).unwrap());
            }
            AuditTrail {
                chain_hash: previous.map(|p| p.as_bytes().to_vec()).unwrap_or_default(),
                entries,
            }
        };
        let tamper: [fn(&mut Vec<AuditEntry>); 6] = [
            |e| e[0].action = "delete_diff".into(),
            |e| e[1].timestamp += 1,
            |e| e[2].signature[40] ^= 1,
            |e| e.swap(0, 1),
            |e| drop(e.remove(1)),
            |e| {
                let copy = e[0].clone();
                e.push(copy);
            },
        ];
        for change in tamper {
            let mut entries = trail.entries.clone();
            change(&mut entries);
            let naive = AuditTrail {
                entries: entries.clone(),
                chain_hash: trail.chain_hash.clone(),
            };
            assert!(naive.verify_consistency().is_err());
            let forged = rebuild(entries);
            assert!(forged.verify_consistency().is_ok());
            assert!(matches!(
                forged.verify_with(&trusted),
                Err(DiffError::AuthenticationFailed(_))
            ));
        }
    }

    #[test]
    #[allow(deprecated)]
    fn the_old_entry_points_claim_nothing() {
        let keypair = KeyPair::generate();
        let mut trail = trail(&keypair);
        assert!(!trail.verify_integrity());
        trail.add_entry("dave", "view_diff", "d4", &keypair);
        assert!(trail.verify_with(&trusting(&keypair)).is_ok());
        trail.add_entry("eve", "view_diff", "d5", &KeyPair { key: None });
        assert_eq!(trail.entries.len(), 5, "the action is recorded");
        assert!(trail.verify_consistency().is_err());
        trail.add_entry("eve", "view_diff", "d6", &keypair);
        assert!(trail.verify_consistency().is_err());
    }

    #[test]
    fn test_access_control() {
        let mut ac = AccessControl::new();

        ac.grant_role("alice", Role::Admin);
        ac.grant_role("bob", Role::Viewer);
        ac.grant_role("charlie", Role::Analyst);

        assert!(
            ac.check_permission("alice", Permission::DeleteDiff)
                .unwrap()
        );
        assert!(!ac.check_permission("bob", Permission::DeleteDiff).unwrap());
        assert!(
            ac.check_permission("charlie", Permission::CreateDiff)
                .unwrap()
        );
        assert!(
            !ac.check_permission("charlie", Permission::DeleteDiff)
                .unwrap()
        );
    }

    #[test]
    fn test_role_permissions() {
        assert!(Role::Admin.has_permission(Permission::DeleteDiff));
        assert!(Role::Editor.has_permission(Permission::ModifyDiff));
        assert!(!Role::Editor.has_permission(Permission::DeleteDiff));
        assert!(Role::Analyst.has_permission(Permission::CreateDiff));
        assert!(!Role::Analyst.has_permission(Permission::ModifyDiff));
        assert!(Role::Viewer.has_permission(Permission::ViewDiff));
        assert!(!Role::Viewer.has_permission(Permission::CreateDiff));
    }

    #[test]
    fn test_revoke_role() {
        let mut ac = AccessControl::new();
        ac.grant_role("alice", Role::Admin);

        assert!(
            ac.check_permission("alice", Permission::DeleteDiff)
                .unwrap()
        );

        ac.revoke_role("alice");

        assert!(
            ac.check_permission("alice", Permission::DeleteDiff)
                .is_err()
        );
    }
}
