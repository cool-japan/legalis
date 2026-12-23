//! Signing keys and public keys.

use std::fmt;

use zeroize::Zeroizing;

use super::algorithm::{Component, ED25519_PUBLIC_LEN, ED25519_SEED_LEN, SignatureAlgorithm};
use super::key_id::PublicKeyId;
use super::primitives::{
    MLDSA_CONTEXT, ed25519_check_public, ed25519_public_from_seed, ed25519_sign, ed25519_verify,
    mldsa_check_public, mldsa_public_from_seed, mldsa_sign, mldsa_verify,
};
use super::signature::Signature;
use super::slhdsa::{
    slhdsa_check_public, slhdsa_check_secret, slhdsa_keygen, slhdsa_sign, slhdsa_verify,
};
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
/// | 6 | n | key material: Ed25519 32 bytes (RFC 8032 encoding); ML-DSA-65 1952 or ML-DSA-87 2592 bytes (FIPS 204 `pkEncode`); SLH-DSA `PK.seed ‖ PK.root` (2n bytes, FIPS 205); hybrids = Ed25519 ‖ ML-DSA |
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
        for (component, part) in split(algorithm.components(), &material, Component::public_len)? {
            match component {
                Component::Ed25519 => {
                    let ed: [u8; ED25519_PUBLIC_LEN] =
                        part.try_into().map_err(|_| CryptoError::Internal {
                            context: "Ed25519 public key split",
                        })?;
                    ed25519_check_public(&ed)?;
                }
                Component::MlDsa(level) => mldsa_check_public(level, part)?,
                Component::SlhDsa(set) => slhdsa_check_public(set, part)?,
            }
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

    /// A public key of `algorithm` from its raw material (the encoded form
    /// without the `LGVK` header): for example the FIPS 204 encoding of an
    /// ML-DSA key held by a remote key service. Hybrid material is the
    /// Ed25519 key followed by the post-quantum key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for material of the wrong length or an
    /// invalid component.
    pub fn from_material_bytes(algorithm: SignatureAlgorithm, material: &[u8]) -> Result<Self> {
        Self::from_material(algorithm, material.to_vec())
    }

    /// The FIPS 204 message representative μ of the **framed** signature
    /// this ML-DSA key makes over `message` under `context` (the transcript
    /// of [`SigningKey::sign`], with this crate's FIPS 204 context
    /// `"legalis-crypto/sign/v1"`). A service that signs μ (AWS KMS
    /// `EXTERNAL_MU`) with the matching private key produces the material
    /// of a [`Signature`] that [`PublicKey::verify`] accepts; assemble it
    /// with [`Signature::from_parts`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] unless the algorithm is ML-DSA-65 or
    /// ML-DSA-87 (Ed25519 and SLH-DSA have no μ; a hybrid needs its
    /// Ed25519 half as well); [`CryptoError::Malformed`] for an invalid
    /// `context`.
    pub fn framed_ml_dsa_mu(
        &self,
        context: &str,
        message: &[u8],
    ) -> Result<crate::external::MlDsaMu> {
        if !matches!(
            self.algorithm,
            SignatureAlgorithm::MlDsa65 | SignatureAlgorithm::MlDsa87
        ) {
            return Err(CryptoError::unsupported(format!(
                "mu of a framed {} signature",
                self.algorithm
            )));
        }
        let tbs = super::tbs::to_be_signed(self.algorithm, &self.id, context, message)?;
        crate::external::ml_dsa_mu_unchecked(&self.material, MLDSA_CONTEXT, &tbs)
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

    /// The Ed25519 component, if the algorithm has one (always first).
    #[cfg(test)]
    pub(crate) fn ed25519_component(&self) -> Option<&[u8]> {
        self.algorithm
            .has_ed25519()
            .then(|| &self.material[..ED25519_PUBLIC_LEN])
    }

    /// Verifies `signature` over `message` under the domain-separation
    /// `context` it was made with.
    ///
    /// Every component of the algorithm is verified (both halves of a
    /// hybrid); an algorithm without components cannot verify anything.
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
        let components = self.algorithm.components();
        let keys = split(components, &self.material, Component::public_len)?;
        let sigs = split(components, signature.material(), Component::signature_len)?;
        // Evaluate every component before deciding, so the time taken does
        // not reveal which component failed. Zero checked components is a
        // failure, never a vacuous success.
        let mut checked = 0usize;
        let mut all_ok = true;
        for ((component, pk), (_, sig)) in keys.into_iter().zip(sigs) {
            let ok = match component {
                Component::Ed25519 => ed25519_verify(pk, &tbs, sig).is_ok(),
                Component::MlDsa(level) => {
                    mldsa_verify(level, pk, &tbs, MLDSA_CONTEXT, sig).is_ok()
                }
                Component::SlhDsa(set) => slhdsa_verify(set, pk, &tbs, MLDSA_CONTEXT, sig).is_ok(),
            };
            all_ok &= ok;
            checked += 1;
        }
        if all_ok && checked == components.len() && checked > 0 {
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
/// §5.1.5), 32 bytes `ξ` for ML-DSA (FIPS 204 Algorithm 6), both for a
/// hybrid; for SLH-DSA the FIPS 205 private key `SK.seed ‖ SK.prf ‖ PK.seed
/// ‖ PK.root` (4n bytes, `PK.root` recomputed and checked on parse). It is
/// zeroised on drop and redacted in `Debug`.
///
/// # Secret key byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGSK"` |
/// | 4 | 1 | format version `0x01` |
/// | 5 | 1 | algorithm id |
/// | 6 | [`SignatureAlgorithm::secret_len`] | the components' secrets in order: Ed25519 seed, ML-DSA seed, SLH-DSA private key |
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
    /// The components' secrets, concatenated in component order.
    secret: Zeroizing<Vec<u8>>,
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
        let mut secret = Zeroizing::new(Vec::with_capacity(algorithm.secret_len()));
        for &component in algorithm.components() {
            match component {
                Component::Ed25519 | Component::MlDsa(_) => {
                    let mut seed = Zeroizing::new(vec![0u8; component.secret_len()]);
                    rng.fill_bytes(&mut seed)?;
                    secret.extend_from_slice(&seed);
                }
                Component::SlhDsa(set) => {
                    // FIPS 205 Algorithm 21: three n-byte seeds.
                    let n = set.n();
                    let mut seeds = Zeroizing::new(vec![0u8; 3 * n]);
                    rng.fill_bytes(&mut seeds)?;
                    let sk = slhdsa_keygen(set, &seeds[..n], &seeds[n..2 * n], &seeds[2 * n..])?;
                    secret.extend_from_slice(&sk);
                }
            }
        }
        Self::from_seeds(algorithm, &secret)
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
        let mut material = Vec::with_capacity(algorithm.public_key_len());
        for (component, part) in split(algorithm.components(), seeds, Component::secret_len)? {
            match component {
                Component::Ed25519 => {
                    material.extend_from_slice(&ed25519_public_from_seed(seed32(part)?));
                }
                Component::MlDsa(level) => {
                    material.extend_from_slice(&mldsa_public_from_seed(level, seed32(part)?)?);
                }
                Component::SlhDsa(set) => {
                    material.extend_from_slice(&slhdsa_check_secret(set, part)?);
                }
            }
        }
        let public = PublicKey::from_material(algorithm, material)?;
        Ok(Self {
            algorithm,
            secret: Zeroizing::new(seeds.to_vec()),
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
        out.extend_from_slice(&self.secret);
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
        if self.algorithm.has_ed25519() {
            self.secret.get(..ED25519_SEED_LEN)?.try_into().ok()
        } else {
            None
        }
    }

    /// Signs `message` for the purpose named by `context` (a domain tag such
    /// as `legalis/audit/record/v1`, 1 to 255 printable ASCII bytes). ML-DSA
    /// and SLH-DSA signing is hedged with fresh randomness from the system
    /// CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid context;
    /// [`CryptoError::RandomnessUnavailable`] if hedging randomness cannot
    /// be drawn.
    pub fn sign(&self, context: &str, message: &[u8]) -> Result<Signature> {
        self.sign_with(&mut SystemRandom, context, message)
    }

    /// As [`SigningKey::sign`], drawing the ML-DSA / SLH-DSA hedging randomness from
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
        let parts = split(
            self.algorithm.components(),
            &self.secret,
            Component::secret_len,
        )?;
        for (component, part) in parts {
            match component {
                Component::Ed25519 => {
                    material.extend_from_slice(&ed25519_sign(seed32(part)?, &tbs)?);
                }
                Component::MlDsa(level) => {
                    let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
                    material.extend_from_slice(&mldsa_sign(
                        level,
                        seed32(part)?,
                        &tbs,
                        MLDSA_CONTEXT,
                        &mut op_rng,
                    )?);
                }
                Component::SlhDsa(set) => {
                    let mut opt_rand = Zeroizing::new(vec![0u8; set.n()]);
                    rng.fill_bytes(&mut opt_rand)?;
                    material.extend_from_slice(&slhdsa_sign(
                        set,
                        part,
                        &tbs,
                        MLDSA_CONTEXT,
                        Some(&opt_rand),
                    )?);
                }
            }
        }
        Signature::new(self.algorithm, id, material)
    }
}

impl SigningKey {
    /// Signs exactly `message`, without this crate's transcript framing and
    /// with an empty FIPS 204 / FIPS 205 context: pure Ed25519 (RFC 8032),
    /// `ML-DSA.Sign(sk, M, ctx = "")` or `slh_sign(M, ctx = "", sk)`, hedged
    /// with randomness from `rng`. Only for interoperability (a peer that
    /// verifies plain FIPS / RFC signatures); hybrids have no unframed form.
    ///
    /// An Ed25519 message that begins with `F("legalis-crypto/sign/v1")`
    /// (the first 30 bytes of every framed transcript) is refused with
    /// [`CryptoError::KeyUnusable`], so the raw path can never produce a
    /// signature that verifies as a framed one.
    pub(crate) fn sign_unframed(
        &self,
        rng: &mut dyn SecureRandom,
        message: &[u8],
    ) -> Result<Vec<u8>> {
        let parts = split(
            self.algorithm.components(),
            &self.secret,
            Component::secret_len,
        )?;
        let [(component, part)] = parts.as_slice() else {
            return Err(CryptoError::unsupported(format!(
                "unframed signing with the hybrid {}",
                self.algorithm
            )));
        };
        match *component {
            Component::Ed25519 => {
                // Framed Ed25519 is pure Ed25519 over a public transcript
                // that always starts with F(SIGN_TAG); signing such bytes
                // here would mint a valid framed signature for a context and
                // message of the caller's choosing.
                if super::tbs::starts_like_transcript(message) {
                    return Err(CryptoError::KeyUnusable {
                        key_id: self.key_id().to_string(),
                        reason: "a raw Ed25519 message may not begin with this crate's \
                                 signing transcript prefix"
                            .into(),
                    });
                }
                Ok(ed25519_sign(seed32(part)?, message)?.to_vec())
            }
            // ML-DSA and SLH-DSA need no guard: framed signing passes the
            // FIPS context "legalis-crypto/sign/v1", raw signing the empty
            // context, so neither can stand in for the other.
            Component::MlDsa(level) => {
                let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
                mldsa_sign(level, seed32(part)?, message, b"", &mut op_rng)
            }
            Component::SlhDsa(set) => {
                let mut opt_rand = Zeroizing::new(vec![0u8; set.n()]);
                rng.fill_bytes(&mut opt_rand)?;
                slhdsa_sign(set, part, message, b"", Some(&opt_rand))
            }
        }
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

/// Splits `bytes` into the components' parts, by the given length function.
/// Fails unless the lengths add up exactly and there is at least one
/// component.
fn split<'a>(
    components: &'static [Component],
    bytes: &'a [u8],
    len: fn(Component) -> usize,
) -> Result<Vec<(Component, &'a [u8])>> {
    if components.is_empty() {
        return Err(CryptoError::Internal {
            context: "signature algorithm without components",
        });
    }
    let mut out = Vec::with_capacity(components.len());
    let mut rest = bytes;
    for &component in components {
        let n = len(component);
        if rest.len() < n {
            return Err(CryptoError::malformed("signature material", "too short"));
        }
        let (part, tail) = rest.split_at(n);
        out.push((component, part));
        rest = tail;
    }
    if !rest.is_empty() {
        return Err(CryptoError::malformed("signature material", "too long"));
    }
    Ok(out)
}

/// A 32-byte seed from a component part of that length.
fn seed32(part: &[u8]) -> Result<&[u8; 32]> {
    part.try_into().map_err(|_| CryptoError::Internal {
        context: "32-byte seed split",
    })
}
