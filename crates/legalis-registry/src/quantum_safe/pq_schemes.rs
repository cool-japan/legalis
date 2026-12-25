//! The standardized post-quantum schemes: ML-DSA-65 (FIPS 204) and
//! SLH-DSA-SHA2-128s (FIPS 205) signatures over statute entries, and
//! ML-KEM-768 (FIPS 203) key encapsulation, all through legalis-crypto.
//!
//! Unlike [`super::hash_sig`] these signers keep no state: one key signs any
//! number of statutes. A [`PqSignedStatute`] names its algorithm and key id
//! but does not carry the public key; verification always takes the keys the
//! verifier trusts.
//!
//! [`PqStatuteSigner`] accepts every [`legalis_crypto::sign::Signer`], so the
//! hybrid Ed25519 + ML-DSA-65 key that legalis-crypto makes by default, or a
//! key held by a key store, signs statutes in the same format.
//!
//! # What is signed
//!
//! The context is [`crypto_contexts::STATUTE_SIGNATURE`](STATUTE_SIGNATURE)
//! and the message is the format version (one byte), then
//! `F(statute id) || u32be(version) || F(content digest) || F(signed_at)`
//! with `F(x) = u64be(len(x)) || x`; the content digest is the SHA-256 digest of
//! the canonical JSON of the whole entry (as for
//! [`SignedStatute`](super::SignedStatute)). legalis-crypto frames context,
//! algorithm and key id around it, so the raw signatures are not those of
//! FIPS 204/205 test vectors; the primitives are checked against those
//! vectors in legalis-crypto.
//!
//! `signed_at` is the signer's own claim. The signature protects it from
//! later change; it is not evidence of time.

use std::fmt;
use std::sync::Arc;

use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::kem::{
    Decapsulator, KemAlgorithm, KemCiphertext, KemSharedSecret, RecipientPublicKey,
    RecipientSecretKey,
};
use legalis_crypto::rand::SecureRandom;
use legalis_crypto::sign::{
    PublicKeyId, Signature, SignatureAlgorithm, Signer, SigningKey, Verifier,
};
use serde::{Deserialize, Serialize};

use super::agility::SignatureScheme;
use super::signatures::content_digest;
use super::{constant_time_eq, to_hex};
use crate::StatuteEntry;
use crate::crypto_contexts::STATUTE_SIGNATURE;
use crate::error::{ServiceError, ServiceResult};

/// The format version of [`PqSignedStatute`].
pub const PQ_SIGNED_STATUTE_VERSION: u8 = 1;

impl SignatureScheme {
    /// The legalis-crypto algorithm of a stateless scheme; `None` for the
    /// stateful Merkle scheme, which [`super::hash_sig`] implements.
    #[must_use]
    pub fn algorithm(&self) -> Option<SignatureAlgorithm> {
        match self {
            SignatureScheme::HashMerkleLamportSha256 => None,
            SignatureScheme::MlDsa65 => Some(SignatureAlgorithm::MlDsa65),
            SignatureScheme::SlhDsaSha2128s => Some(SignatureAlgorithm::SlhDsaSha2_128s),
        }
    }

    /// Whether signing consumes state that must be recorded durably.
    #[must_use]
    pub fn is_stateful(&self) -> bool {
        self.algorithm().is_none()
    }

    /// Generates a signing key of a stateless scheme from the system's
    /// random generator.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for the stateful Merkle scheme (use
    /// [`MerkleSigner::create`](super::MerkleSigner::create));
    /// [`ServiceError::Crypto`] when no randomness is available.
    pub fn generate_key(&self) -> ServiceResult<SigningKey> {
        Ok(SigningKey::generate(self.stateless_algorithm()?)?)
    }

    /// [`SignatureScheme::generate_key`] with the caller's generator.
    ///
    /// # Errors
    ///
    /// As [`SignatureScheme::generate_key`].
    pub fn generate_key_with(&self, rng: &mut dyn SecureRandom) -> ServiceResult<SigningKey> {
        Ok(SigningKey::generate_with(self.stateless_algorithm()?, rng)?)
    }

    fn stateless_algorithm(&self) -> ServiceResult<SignatureAlgorithm> {
        self.algorithm().ok_or_else(|| {
            ServiceError::invalid(format!(
                "{} is a stateful scheme; create its key with MerkleSigner::create",
                self.canonical_id()
            ))
        })
    }
}

/// A key-encapsulation scheme for agreeing on a symmetric key with the
/// holder of a public key.
///
/// To encrypt data to a recipient use [`legalis_crypto::kem::seal`], which
/// joins these schemes to authenticated encryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum KemScheme {
    /// ML-KEM-768 (FIPS 203) alone.
    #[serde(rename = "ml-kem-768")]
    MlKem768,
    /// X25519 and ML-KEM-768 combined: secure while either one is.
    #[serde(rename = "x25519+ml-kem-768")]
    X25519MlKem768,
}

impl KemScheme {
    /// The stable registry identifier.
    #[must_use]
    pub fn canonical_id(&self) -> &'static str {
        match self {
            KemScheme::MlKem768 => "ml-kem-768",
            KemScheme::X25519MlKem768 => "x25519+ml-kem-768",
        }
    }

    /// Parses a scheme from its canonical identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        [KemScheme::MlKem768, KemScheme::X25519MlKem768]
            .into_iter()
            .find(|scheme| scheme.canonical_id() == id)
    }

    /// The legalis-crypto algorithm.
    #[must_use]
    pub fn algorithm(&self) -> KemAlgorithm {
        match self {
            KemScheme::MlKem768 => KemAlgorithm::MlKem768,
            KemScheme::X25519MlKem768 => KemAlgorithm::X25519MlKem768,
        }
    }

    /// Generates a recipient key.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Crypto`] when no randomness is available.
    pub fn generate_key(&self) -> ServiceResult<RecipientSecretKey> {
        Ok(RecipientSecretKey::generate(self.algorithm())?)
    }

    /// Makes a shared secret for `recipient` and the ciphertext that lets
    /// the recipient recover it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when the key belongs to another
    /// scheme; [`ServiceError::Crypto`] otherwise.
    pub fn encapsulate(
        &self,
        recipient: &RecipientPublicKey,
    ) -> ServiceResult<(KemCiphertext, KemSharedSecret)> {
        self.check(recipient.algorithm())?;
        Ok(legalis_crypto::kem::encapsulate(recipient)?)
    }

    /// Recovers the shared secret of `ciphertext`.
    ///
    /// With a wrong key or a changed ciphertext ML-KEM returns an unrelated
    /// secret instead of an error (implicit rejection, FIPS 203 §6.3), so
    /// confirm the secret by using it in authenticated encryption.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when the key belongs to another
    /// scheme; [`ServiceError::Crypto`] for a malformed ciphertext.
    pub fn decapsulate(
        &self,
        key: &dyn Decapsulator,
        ciphertext: &KemCiphertext,
    ) -> ServiceResult<KemSharedSecret> {
        self.check(key.algorithm())?;
        Ok(key.decapsulate(ciphertext)?)
    }

    fn check(&self, algorithm: KemAlgorithm) -> ServiceResult<()> {
        if algorithm == self.algorithm() {
            Ok(())
        } else {
            Err(ServiceError::invalid(format!(
                "a {algorithm} key was given to {}",
                self.canonical_id()
            )))
        }
    }
}

/// A stateless post-quantum (or hybrid) signature over a statute entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PqSignedStatute {
    /// Format version ([`PQ_SIGNED_STATUTE_VERSION`]).
    pub format_version: u8,
    /// Identifier of the signed statute.
    pub statute_id: String,
    /// Version of the entry that was signed.
    pub version: u32,
    /// Lowercase-hex SHA-256 digest of the entry's canonical JSON.
    pub content_hash: String,
    /// The signature, which names its algorithm and key id.
    pub signature: Signature,
    /// RFC 3339 time of signing, as claimed by the signer.
    pub signed_at: String,
}

fn message(statute_id: &str, version: u32, digest: &[u8; 32], signed_at: &str) -> Vec<u8> {
    fn frame(out: &mut Vec<u8>, part: &[u8]) {
        out.extend_from_slice(&(part.len() as u64).to_be_bytes());
        out.extend_from_slice(part);
    }
    let mut out = Vec::with_capacity(statute_id.len() + signed_at.len() + 61);
    out.push(PQ_SIGNED_STATUTE_VERSION);
    frame(&mut out, statute_id.as_bytes());
    out.extend_from_slice(&version.to_be_bytes());
    frame(&mut out, digest);
    frame(&mut out, signed_at.as_bytes());
    out
}

impl PqSignedStatute {
    /// The algorithm of the signature.
    #[must_use]
    pub fn algorithm(&self) -> SignatureAlgorithm {
        self.signature.algorithm()
    }

    /// The id of the key the signature names.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.signature.key_id()
    }

    /// Verifies the signature over `entry` with keys the caller trusts: one
    /// [`PublicKey`](legalis_crypto::sign::PublicKey), or a
    /// [`TrustStore`](legalis_crypto::sign::TrustStore) at a point in time
    /// (with validity windows and revocation). Returns the id of the key
    /// that verified it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Integrity`] when the record is of another format
    /// version, or names another statute, version or content than `entry`;
    /// [`ServiceError::Refused`] when the signature does not verify under a
    /// trusted key; [`ServiceError::Registry`] when the entry cannot be
    /// encoded.
    pub fn verify(
        &self,
        entry: &StatuteEntry,
        trusted: &dyn Verifier,
    ) -> ServiceResult<PublicKeyId> {
        if self.format_version != PQ_SIGNED_STATUTE_VERSION {
            return Err(ServiceError::Integrity(format!(
                "signed statute of unknown format version {}",
                self.format_version
            )));
        }
        if entry.statute.id != self.statute_id || entry.version != self.version {
            return Err(ServiceError::Integrity(format!(
                "the signature is for '{}' version {}, not '{}' version {}",
                self.statute_id, self.version, entry.statute.id, entry.version
            )));
        }
        let digest = content_digest(entry)?;
        if !constant_time_eq(to_hex(&digest).as_bytes(), self.content_hash.as_bytes()) {
            return Err(ServiceError::Integrity(
                "the entry's content differs from the signed content".into(),
            ));
        }
        trusted
            .verify(
                STATUTE_SIGNATURE,
                &message(&self.statute_id, self.version, &digest, &self.signed_at),
                &self.signature,
            )
            .map_err(|err| ServiceError::Refused(format!("statute signature: {err}")))
    }
}

/// Signs statute entries with a stateless key.
#[derive(Clone)]
pub struct PqStatuteSigner {
    signer: Arc<dyn Signer>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for PqStatuteSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PqStatuteSigner")
            .field("algorithm", &self.signer.algorithm())
            .field("key_id", &self.signer.key_id())
            .finish_non_exhaustive()
    }
}

impl PqStatuteSigner {
    /// Signs with `signer`: a [`SigningKey`] from
    /// [`SignatureScheme::generate_key`], a hybrid key, or a key-store key.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a key whose algorithm has no
    /// post-quantum component.
    pub fn new(signer: Arc<dyn Signer>) -> ServiceResult<Self> {
        let algorithm = signer.algorithm();
        if algorithm == SignatureAlgorithm::Ed25519 {
            return Err(ServiceError::invalid(format!(
                "{algorithm} is not post-quantum; use ml-dsa-65, slh-dsa-sha2-128s or a hybrid key"
            )));
        }
        Ok(Self {
            signer,
            clock: Arc::new(SystemClock),
        })
    }

    /// Takes `signed_at` from `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The public key verifiers must be given over a trusted channel.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Crypto`] when a remote signer cannot provide it.
    pub fn public_key(&self) -> ServiceResult<legalis_crypto::sign::PublicKey> {
        Ok(self.signer.public_key()?)
    }

    /// Signs `entry`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Registry`] when the entry cannot be encoded;
    /// [`ServiceError::Crypto`] when signing fails.
    pub fn sign_entry(&self, entry: &StatuteEntry) -> ServiceResult<PqSignedStatute> {
        let digest = content_digest(entry)?;
        let signed_at = self.clock.now().to_rfc3339();
        let signature = self.signer.sign(
            STATUTE_SIGNATURE,
            &message(&entry.statute.id, entry.version, &digest, &signed_at),
        )?;
        Ok(PqSignedStatute {
            format_version: PQ_SIGNED_STATUTE_VERSION,
            statute_id: entry.statute.id.clone(),
            version: entry.version,
            content_hash: to_hex(&digest),
            signature,
            signed_at,
        })
    }
}
