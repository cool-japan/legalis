//! Encoded signatures.

use std::fmt;

use super::algorithm::{ED25519_SIG_LEN, SignatureAlgorithm};
use super::key_id::PublicKeyId;
use super::keys::SIGN_FORMAT_VERSION;
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};

/// Magic bytes of an encoded signature: `"LGSG"`.
pub const SIGNATURE_MAGIC: [u8; 4] = *b"LGSG";

/// A signature that says how to verify it: algorithm and signer key id
/// travel with the signature bytes.
///
/// # Byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGSG"` |
/// | 4 | 1 | format version `0x01` |
/// | 5 | 1 | algorithm id ([`SignatureAlgorithm::id`]) |
/// | 6 | 32 | key id of the signer ([`PublicKeyId`]) |
/// | 38 | n | signature material: Ed25519 64 bytes; ML-DSA-65 3309 bytes; ML-DSA-87 4627 bytes; hybrids = Ed25519 ‖ ML-DSA |
///
/// Text form (`Display`, `FromStr`, serde): unpadded base64url.
///
/// The header fields are not trusted on their own: verification recomputes
/// the signed transcript with the verifier's key, algorithm and key id, so
/// editing them only makes the signature fail.
///
/// # Example
///
/// ```
/// use legalis_crypto::sign::{Signature, SigningKey, SignatureAlgorithm};
///
/// let key = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
/// let sig = key.sign("legalis/example/v1", b"m")?;
/// let parsed: Signature = sig.to_string().parse()?;
/// assert_eq!(parsed.algorithm(), SignatureAlgorithm::Ed25519);
/// assert_eq!(parsed.key_id(), key.key_id());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Signature {
    algorithm: SignatureAlgorithm,
    key_id: PublicKeyId,
    material: Vec<u8>,
}

impl Signature {
    pub(crate) fn new(
        algorithm: SignatureAlgorithm,
        key_id: PublicKeyId,
        material: Vec<u8>,
    ) -> Result<Self> {
        if material.len() != algorithm.signature_len() {
            return Err(CryptoError::malformed(
                "signature",
                format!(
                    "{algorithm} signature must be {} bytes, found {}",
                    algorithm.signature_len(),
                    material.len()
                ),
            ));
        }
        Ok(Self {
            algorithm,
            key_id,
            material,
        })
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad magic, wrong length or trailing
    /// bytes; [`CryptoError::UnsupportedVersion`] /
    /// [`CryptoError::UnsupportedAlgorithm`] for unknown header bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("signature", bytes);
        r.header(&SIGNATURE_MAGIC, SIGN_FORMAT_VERSION)?;
        let algorithm = SignatureAlgorithm::from_id(r.u8()?)?;
        let key_id = PublicKeyId::from_bytes(r.array()?);
        let material = r.take(algorithm.signature_len())?.to_vec();
        r.finish()?;
        Self::new(algorithm, key_id, material)
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(38 + self.material.len());
        out.extend_from_slice(&SIGNATURE_MAGIC);
        out.push(SIGN_FORMAT_VERSION);
        out.push(self.algorithm.id());
        out.extend_from_slice(self.key_id.as_bytes());
        out.extend_from_slice(&self.material);
        out
    }

    /// The algorithm that made the signature.
    #[must_use]
    pub fn algorithm(&self) -> SignatureAlgorithm {
        self.algorithm
    }

    /// The id of the key that made the signature.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.key_id
    }

    /// The raw signature material without the header.
    #[must_use]
    pub fn material(&self) -> &[u8] {
        &self.material
    }

    /// The (Ed25519, ML-DSA-65) components present in this signature.
    pub(crate) fn components(&self) -> (Option<&[u8]>, Option<&[u8]>) {
        match (
            self.algorithm.has_ed25519(),
            self.algorithm.mldsa_level().is_some(),
        ) {
            (true, true) => {
                let (ed, ml) = self.material.split_at(ED25519_SIG_LEN);
                (Some(ed), Some(ml))
            }
            (true, false) => (Some(&self.material), None),
            (false, _) => (None, Some(&self.material)),
        }
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Signature({}, key {}, {} bytes)",
            self.algorithm,
            self.key_id,
            self.material.len()
        )
    }
}

base64url_text_impls!(Signature, "a base64url-encoded signature");
