//! Object-safe signer and verifier traits.

use super::algorithm::SignatureAlgorithm;
use super::key_id::PublicKeyId;
use super::keys::{PublicKey, SigningKey};
use super::signature::Signature;
use crate::error::Result;

/// Something that can sign: an in-memory [`SigningKey`], a key held by a
/// [`crate::keystore::KeyBackend`], or (in adapter crates) a hardware or
/// remote signer.
///
/// The trait is object-safe; APIs take `&dyn Signer`.
///
/// # Example
///
/// ```
/// use legalis_crypto::sign::{SignatureAlgorithm, Signer, SigningKey, Verifier};
///
/// let key = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
/// let signer: &dyn Signer = &key;
/// let sig = signer.sign("legalis/example/v1", b"m")?;
/// let public = signer.public_key()?;
/// let verifier: &dyn Verifier = &public;
/// assert_eq!(verifier.verify("legalis/example/v1", b"m", &sig)?, key.key_id());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub trait Signer: Send + Sync {
    /// The algorithm of the signatures this signer makes.
    fn algorithm(&self) -> SignatureAlgorithm;

    /// The id of the signing key.
    fn key_id(&self) -> PublicKeyId;

    /// The public key. Fallible because a remote signer may have to fetch
    /// it.
    ///
    /// # Errors
    ///
    /// Implementation-specific; the in-memory key never fails.
    fn public_key(&self) -> Result<PublicKey>;

    /// Signs `message` under the domain-separation `context`.
    ///
    /// # Errors
    ///
    /// [`crate::CryptoError::Malformed`] for an invalid context; other
    /// variants as the implementation documents (for a key store:
    /// [`crate::CryptoError::KeyUnusable`] for a retired key).
    fn sign(&self, context: &str, message: &[u8]) -> Result<Signature>;
}

/// Something that verifies signatures and reports which key verified.
///
/// Implemented by [`PublicKey`] (one key) and by
/// [`super::TrustStoreAt`] (a trust store at a point in time).
pub trait Verifier: Send + Sync {
    /// Verifies `signature` over `message` under `context` and returns the
    /// id of the key that verified it.
    ///
    /// # Errors
    ///
    /// [`crate::CryptoError::VerificationFailed`] when the signature does not
    /// verify; for a trust store also [`crate::CryptoError::KeyNotFound`]
    /// and [`crate::CryptoError::KeyUnusable`].
    fn verify(&self, context: &str, message: &[u8], signature: &Signature) -> Result<PublicKeyId>;
}

impl Signer for SigningKey {
    fn algorithm(&self) -> SignatureAlgorithm {
        SigningKey::algorithm(self)
    }

    fn key_id(&self) -> PublicKeyId {
        SigningKey::key_id(self)
    }

    fn public_key(&self) -> Result<PublicKey> {
        Ok(SigningKey::public_key(self).clone())
    }

    fn sign(&self, context: &str, message: &[u8]) -> Result<Signature> {
        SigningKey::sign(self, context, message)
    }
}

impl Verifier for PublicKey {
    fn verify(&self, context: &str, message: &[u8], signature: &Signature) -> Result<PublicKeyId> {
        PublicKey::verify(self, context, message, signature)?;
        Ok(self.key_id())
    }
}
