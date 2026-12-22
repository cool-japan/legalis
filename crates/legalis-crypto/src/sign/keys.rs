//! Signing keys and public keys.

use std::fmt;

use zeroize::Zeroizing;

use super::algorithm::{ED25519_PUBLIC_LEN, ED25519_SEED_LEN, SignatureAlgorithm};
use super::key_id::PublicKeyId;
use super::primitives::{
    MLDSA_CONTEXT, ed25519_check_public, ed25519_public_from_seed, ed25519_sign, ed25519_verify,
    mldsa_check_public, mldsa_public_from_seed, mldsa_sign, mldsa_verify,
};
use super::signature::Signature;
use super::tbs::to_be_signed;
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

/// Magic bytes of an encoded signature public key: `"LGVK"`.
pub const PUBLIC_KEY_MAGIC: [u8; 4] = *b"LGVK";
/// Magic bytes of an encoded signing (secret) key: `"LGSK"`.
pub const SECRET_KEY_MAGIC: [u8; 4] = *b"LGSK";
/// Format version of encoded keys and signatures written by this crate.
pub const SIGN_FORMAT_VERSION: u8 = 1;

/// A signature verification key, tagged with its algorithm.
///
/// # Byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGVK"` |
/// | 4 | 1 | format version `0x01` |
/// | 5 | 1 | algorithm id ([`SignatureAlgorithm::id`]) |
/// | 6 | n | key material: Ed25519 32 bytes (RFC 8032 encoding); ML-DSA-65 1952 or ML-DSA-87 2592 bytes (FIPS 204 `pkEncode`); hybrids = Ed25519 ‖ ML-DSA |
///
/// Text form (`Display`, `FromStr`, serde): unpadded base64url of the bytes.
/// Parsing validates lengths and that the Ed25519 component is a curve point
/// of large order.
///
/// # Example
///
/// ```
/// use legalis_crypto::sign::{PublicKey, SigningKey, SignatureAlgorithm};
///
/// let key = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
/// let text = key.public_key().to_string();
/// let public: PublicKey = text.parse()?;
/// let sig = key.sign("legalis/example/v1", b"hello")?;
/// public.verify("legalis/example/v1", b"hello", &sig)?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey {
    algorithm: SignatureAlgorithm,
    material: Vec<u8>,
    id: PublicKeyId,
}

impl PublicKey {
    /// Builds a key from raw material after validating it.
    fn from_material(algorithm: SignatureAlgorithm, material: Vec<u8>) -> Result<Self> {
        if material.len() != algorithm.public_key_len() {
            return Err(CryptoError::malformed(
                "signature public key",
                format!(
                    "{algorithm} key material must be {} bytes, found {}",
                    algorithm.public_key_len(),
                    material.len()
                ),
            ));
        }
        let mut offset = 0;
        if algorithm.has_ed25519() {
            let mut ed = [0u8; ED25519_PUBLIC_LEN];
            ed.copy_from_slice(&material[..ED25519_PUBLIC_LEN]);
            ed25519_check_public(&ed)?;
            offset = ED25519_PUBLIC_LEN;
        }
        if let Some(level) = algorithm.mldsa_level() {
            mldsa_check_public(level, &material[offset..])?;
        }
        let mut encoded = Vec::with_capacity(6 + material.len());
        encoded.extend_from_slice(&PUBLIC_KEY_MAGIC);
        encoded.push(SIGN_FORMAT_VERSION);
        encoded.push(algorithm.id());
        encoded.extend_from_slice(&material);
        let id = PublicKeyId::of_encoding(&encoded)?;
        Ok(Self {
            algorithm,
            material,
            id,
        })
    }

    /// An Ed25519 public key from its 32-byte RFC 8032 encoding.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the bytes are not a curve point of
    /// large order.
    pub fn from_ed25519(public: [u8; 32]) -> Result<Self> {
        Self::from_material(SignatureAlgorithm::Ed25519, public.to_vec())
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad magic, truncation, trailing bytes
    /// or invalid key material; [`CryptoError::UnsupportedVersion`] and
    /// [`CryptoError::UnsupportedAlgorithm`] for unknown version or
    /// algorithm bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("signature public key", bytes);
        r.header(&PUBLIC_KEY_MAGIC, SIGN_FORMAT_VERSION)?;
        let algorithm = SignatureAlgorithm::from_id(r.u8()?)?;
        let material = r.take(algorithm.public_key_len())?.to_vec();
        r.finish()?;
        Self::from_material(algorithm, material)
    }

    /// The encoded form (see the type documentation).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(6 + self.material.len());
        out.extend_from_slice(&PUBLIC_KEY_MAGIC);
        out.push(SIGN_FORMAT_VERSION);
        out.push(self.algorithm.id());
        out.extend_from_slice(&self.material);
        out
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> SignatureAlgorithm {
        self.algorithm
    }

    /// The key id (digest of [`PublicKey::to_bytes`]).
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.id
    }

    /// The raw key material without the header (for example the 32 bytes
    /// of an Ed25519 key, as used in a JWK `x` member).
    #[must_use]
    pub fn material(&self) -> &[u8] {
        &self.material
    }

    /// The Ed25519 component, if the algorithm has one.
    pub(crate) fn ed25519_component(&self) -> Option<&[u8]> {
        self.algorithm
            .has_ed25519()
            .then(|| &self.material[..ED25519_PUBLIC_LEN])
    }

    /// The ML-DSA-65 component, if the algorithm has one.
    pub(crate) fn mldsa_component(&self) -> Option<&[u8]> {
        let offset = if self.algorithm.has_ed25519() {
            ED25519_PUBLIC_LEN
        } else {
            0
        };
        self.algorithm
            .mldsa_level()
            .is_some()
            .then(|| &self.material[offset..])
    }

    /// Verifies `signature` over `message` under the domain-separation
    /// `context` it was made with.
    ///
    /// For the hybrid algorithm both component signatures must verify.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the signature is for another
    /// algorithm or key, or any component does not verify;
    /// [`CryptoError::Malformed`] for an invalid `context`.
    pub fn verify(&self, context: &str, message: &[u8], signature: &Signature) -> Result<()> {
        if signature.algorithm() != self.algorithm {
            return Err(CryptoError::verification(
                "signature algorithm does not match the key",
            ));
        }
        if signature.key_id() != self.id {
            return Err(CryptoError::verification("signature names a different key"));
        }
        let tbs = to_be_signed(self.algorithm, &self.id, context, message)?;
        let (ed_sig, ml_sig) = signature.components();
        // Evaluate every component before deciding, so the time taken does
        // not reveal which component failed.
        let ed_ok = match (self.ed25519_component(), ed_sig) {
            (Some(pk), Some(sig)) => ed25519_verify(pk, &tbs, sig).is_ok(),
            (None, None) => true,
            _ => false,
        };
        let ml_ok = match (self.mldsa_component(), ml_sig) {
            (Some(pk), Some(sig)) => match self.algorithm.mldsa_level() {
                Some(level) => mldsa_verify(level, pk, &tbs, MLDSA_CONTEXT, sig).is_ok(),
                None => false,
            },
            (None, None) => true,
            _ => false,
        };
        if ed_ok && ml_ok {
            Ok(())
        } else {
            Err(CryptoError::verification("signature"))
        }
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({}, {})", self.algorithm, self.id)
    }
}

base64url_text_impls!(PublicKey, "a base64url-encoded signature public key");

/// A private signing key, tagged with its algorithm.
///
/// The secret is the algorithm's seed: 32 bytes for Ed25519 (RFC 8032
/// §5.1.5), 32 bytes `ξ` for ML-DSA-65 (FIPS 204 Algorithm 6), both for the
/// hybrid. It is zeroised on drop and redacted in `Debug`.
///
/// # Secret key byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGSK"` |
/// | 4 | 1 | format version `0x01` |
/// | 5 | 1 | algorithm id |
/// | 6 | 32 or 64 | seed(s): Ed25519 seed, then ML-DSA-65 seed |
///
/// Prefer a [`crate::keystore`] backend over handling this encoding: the
/// software key store wraps it under a passphrase-derived key.
///
/// # Example
///
/// ```
/// use legalis_crypto::sign::{SigningKey, SignatureAlgorithm};
///
/// let key = SigningKey::generate(SignatureAlgorithm::default())?;
/// assert_eq!(key.algorithm(), SignatureAlgorithm::Ed25519MlDsa65);
/// let sig = key.sign("legalis/audit/record/v1", b"record 17")?;
/// key.public_key().verify("legalis/audit/record/v1", b"record 17", &sig)?;
/// // The same signature does not verify for another purpose.
/// assert!(key.public_key().verify("legalis/core/statute/v1", b"record 17", &sig).is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct SigningKey {
    algorithm: SignatureAlgorithm,
    ed25519_seed: Option<Zeroizing<[u8; 32]>>,
    mldsa_seed: Option<Zeroizing<[u8; 32]>>,
    public: PublicKey,
}

impl SigningKey {
    /// A fresh key from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`] if randomness cannot be drawn.
    pub fn generate(algorithm: SignatureAlgorithm) -> Result<Self> {
        Self::generate_with(algorithm, &mut SystemRandom)
    }

    /// A fresh key from the given generator.
    ///
    /// # Errors
    ///
    /// As for [`SigningKey::generate`].
    pub fn generate_with(
        algorithm: SignatureAlgorithm,
        rng: &mut dyn SecureRandom,
    ) -> Result<Self> {
        let mut seeds = Zeroizing::new(vec![0u8; algorithm.secret_len()]);
        rng.fill_bytes(&mut seeds)?;
        Self::from_seeds(algorithm, &seeds)
    }

    fn from_seeds(algorithm: SignatureAlgorithm, seeds: &[u8]) -> Result<Self> {
        if seeds.len() != algorithm.secret_len() {
            return Err(CryptoError::malformed(
                "signing key",
                format!(
                    "{algorithm} secret must be {} bytes, found {}",
                    algorithm.secret_len(),
                    seeds.len()
                ),
            ));
        }
        let mut offset = 0;
        let mut material = Vec::with_capacity(algorithm.public_key_len());
        let mut ed25519_seed = None;
        let mut mldsa_seed = None;
        if algorithm.has_ed25519() {
            let mut seed = Zeroizing::new([0u8; 32]);
            seed.copy_from_slice(&seeds[..ED25519_SEED_LEN]);
            material.extend_from_slice(&ed25519_public_from_seed(&seed));
            ed25519_seed = Some(seed);
            offset = ED25519_SEED_LEN;
        }
        if let Some(level) = algorithm.mldsa_level() {
            let mut seed = Zeroizing::new([0u8; 32]);
            seed.copy_from_slice(&seeds[offset..offset + 32]);
            material.extend_from_slice(&mldsa_public_from_seed(level, &seed)?);
            mldsa_seed = Some(seed);
        }
        let public = PublicKey::from_material(algorithm, material)?;
        Ok(Self {
            algorithm,
            ed25519_seed,
            mldsa_seed,
            public,
        })
    }

    /// An Ed25519 key from its 32-byte RFC 8032 seed.
    ///
    /// # Errors
    ///
    /// Never for well-formed input; the `Result` mirrors the other
    /// constructors.
    pub fn from_ed25519_seed(seed: &[u8; 32]) -> Result<Self> {
        Self::from_seeds(SignatureAlgorithm::Ed25519, seed)
    }

    /// Parses the secret encoding written by [`SigningKey::export_secret`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`], [`CryptoError::UnsupportedVersion`] or
    /// [`CryptoError::UnsupportedAlgorithm`] for a bad encoding.
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("signing key", bytes);
        r.header(&SECRET_KEY_MAGIC, SIGN_FORMAT_VERSION)?;
        let algorithm = SignatureAlgorithm::from_id(r.u8()?)?;
        let seeds = r.take(algorithm.secret_len())?;
        r.finish()?;
        Self::from_seeds(algorithm, seeds)
    }

    /// The secret encoding (see the type documentation). Handle with care:
    /// whoever holds these bytes can sign as this key.
    #[must_use]
    pub fn export_secret(&self) -> SecretBytes {
        let mut out = Vec::with_capacity(6 + self.algorithm.secret_len());
        out.extend_from_slice(&SECRET_KEY_MAGIC);
        out.push(SIGN_FORMAT_VERSION);
        out.push(self.algorithm.id());
        if let Some(seed) = &self.ed25519_seed {
            out.extend_from_slice(seed.as_slice());
        }
        if let Some(seed) = &self.mldsa_seed {
            out.extend_from_slice(seed.as_slice());
        }
        SecretBytes::from_vec(out)
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> SignatureAlgorithm {
        self.algorithm
    }

    /// The matching public key.
    #[must_use]
    pub fn public_key(&self) -> &PublicKey {
        &self.public
    }

    /// The key id of the public key.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.public.key_id()
    }

    /// The Ed25519 seed, for raw (unframed) signing by [`crate::jwt`].
    pub(crate) fn ed25519_seed(&self) -> Option<&[u8; 32]> {
        self.ed25519_seed.as_deref()
    }

    /// Signs `message` for the purpose named by `context` (a domain tag such
    /// as `legalis/audit/record/v1`, 1 to 255 printable ASCII bytes). ML-DSA
    /// signing is hedged with fresh randomness from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid context;
    /// [`CryptoError::RandomnessUnavailable`] if hedging randomness cannot
    /// be drawn.
    pub fn sign(&self, context: &str, message: &[u8]) -> Result<Signature> {
        self.sign_with(&mut SystemRandom, context, message)
    }

    /// As [`SigningKey::sign`], drawing the ML-DSA hedging randomness from
    /// `rng` (pass a seeded generator for reproducible test signatures).
    ///
    /// # Errors
    ///
    /// As for [`SigningKey::sign`].
    pub fn sign_with(
        &self,
        rng: &mut dyn SecureRandom,
        context: &str,
        message: &[u8],
    ) -> Result<Signature> {
        let id = self.key_id();
        let tbs = to_be_signed(self.algorithm, &id, context, message)?;
        let mut material = Vec::with_capacity(self.algorithm.signature_len());
        if let Some(seed) = &self.ed25519_seed {
            material.extend_from_slice(&ed25519_sign(seed, &tbs)?);
        }
        if let (Some(seed), Some(level)) = (&self.mldsa_seed, self.algorithm.mldsa_level()) {
            let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
            material.extend_from_slice(&mldsa_sign(level, seed, &tbs, MLDSA_CONTEXT, &mut op_rng)?);
        }
        Signature::new(self.algorithm, id, material)
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SigningKey({}, {}, redacted)",
            self.algorithm,
            self.key_id()
        )
    }
}
