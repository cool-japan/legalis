//! Classical public keys: parsing (SPKI, SEC1, RSA components),
//! verification and RSA-OAEP encryption.

use std::fmt;

use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::pkcs8::{DecodePublicKey, EncodePublicKey};
use rsa::traits::PublicKeyParts;
use rsa::{BoxedUint, Pkcs1v15Sign};
use spki::der::Decode;

use super::algorithm::{ClassicalAlgorithm, ClassicalDigest, ClassicalKeyType};
use super::rsa_policy::check_rsa_public;
use super::signature::ClassicalSignature;
use crate::encoding::{pem_decode, pem_encode};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::sign::PublicKeyId;

/// Largest SPKI or PKCS#8 DER accepted (an 8192-bit RSA private key in
/// PKCS#8 is about 4.8 KiB).
pub const MAX_CLASSICAL_DER_LEN: usize = 16 * 1024;

/// DER of OID 1.2.840.113549.1.1.1 (rsaEncryption).
pub(crate) const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// DER of OID 1.2.840.10045.2.1 (id-ecPublicKey).
pub(crate) const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
/// DER of OID 1.2.840.10045.3.1.7 (prime256v1 / P-256).
pub(crate) const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
/// DER of OID 1.3.132.0.34 (secp384r1 / P-384).
pub(crate) const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];

#[derive(Clone)]
pub(crate) enum PublicInner {
    P256(p256::ecdsa::VerifyingKey),
    P384(p384::ecdsa::VerifyingKey),
    Rsa(rsa::PublicKey),
}

/// A classical public key: ECDSA P-256, ECDSA P-384 or RSA. **Classical
/// only** (see [`crate::classical`]).
///
/// Formats:
///
/// * SPKI (RFC 5280 `SubjectPublicKeyInfo`) DER and PEM (`PUBLIC KEY`);
///   parsing requires the canonical DER and refuses other algorithms and
///   curves with [`CryptoError::Unsupported`];
/// * JWK (RFC 7517 / 7518): `{"kty":"EC","crv":"P-256"|"P-384","x","y"}`
///   or `{"kty":"RSA","n","e"}`;
/// * SEC1 points (compressed or uncompressed) and RSA `n` / `e`.
///
/// Every RSA key passes the policy of [`MIN_RSA_BITS`](super::MIN_RSA_BITS)
/// … [`MAX_RSA_BITS`](super::MAX_RSA_BITS) and an odd exponent of at most
/// 32 bits; every EC point is on the curve and not the identity.
///
/// The [`key_id`](ClassicalPublicKey::key_id) is the crate's
/// [`PublicKeyId`] transcript over the SPKI DER. SPKI starts with `0x30`,
/// never with an `LG..` magic, so it cannot collide with the id of a
/// [`crate::sign::PublicKey`] or [`crate::kem::RecipientPublicKey`].
///
/// # Example
///
/// ```
/// use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalPrivateKey, ClassicalPublicKey};
///
/// let key = ClassicalPrivateKey::generate(ClassicalKeySpec::EcP384)?;
/// let pem = key.public_key().to_spki_pem()?;
/// let public = ClassicalPublicKey::from_spki_pem(&pem)?;
/// let sig = key.sign(ClassicalAlgorithm::EcdsaP384Sha384, b"record")?;
/// public.verify(ClassicalAlgorithm::EcdsaP384Sha384, b"record", &sig)?;
/// assert_eq!(public.key_id(), key.public_key().key_id());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct ClassicalPublicKey {
    inner: PublicInner,
    spki: Vec<u8>,
    id: PublicKeyId,
}

impl PartialEq for ClassicalPublicKey {
    fn eq(&self, other: &Self) -> bool {
        self.spki == other.spki
    }
}

impl Eq for ClassicalPublicKey {}

fn rsa_from_parts(n: &[u8], e: &[u8]) -> Result<rsa::PublicKey> {
    check_rsa_public(n, e)?;
    rsa::PublicKey::new(
        BoxedUint::from_be_slice_vartime(n),
        BoxedUint::from_be_slice_vartime(e),
    )
    .map_err(|_| CryptoError::malformed("RSA public key", "rejected by the RSA backend"))
}

impl ClassicalPublicKey {
    pub(crate) fn from_inner(inner: PublicInner) -> Result<Self> {
        let encode_err = |_| CryptoError::Internal {
            context: "SPKI encoding",
        };
        let spki = match &inner {
            PublicInner::P256(k) => k.to_public_key_der().map_err(encode_err)?.into_vec(),
            PublicInner::P384(k) => k.to_public_key_der().map_err(encode_err)?.into_vec(),
            PublicInner::Rsa(k) => {
                check_rsa_public(&k.n_bytes(), &k.e_bytes())?;
                k.to_public_key_der().map_err(encode_err)?.into_vec()
            }
        };
        let id = PublicKeyId::of_encoding(&spki)?;
        Ok(Self { inner, spki, id })
    }

    /// Parses an SPKI DER public key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid or non-canonical DER, an
    /// invalid point or an RSA key outside the policy;
    /// [`CryptoError::Unsupported`] for another algorithm or curve;
    /// [`CryptoError::LimitExceeded`] above [`MAX_CLASSICAL_DER_LEN`].
    pub fn from_spki_der(der: &[u8]) -> Result<Self> {
        if der.len() > MAX_CLASSICAL_DER_LEN {
            return Err(CryptoError::limit("SPKI DER too long"));
        }
        let info = spki::SubjectPublicKeyInfoRef::from_der(der)
            .map_err(|_| CryptoError::malformed("SPKI", "not a DER SubjectPublicKeyInfo"))?;
        let bad = |_| CryptoError::malformed("SPKI", "invalid public key");
        let inner = match info.algorithm.oid.as_bytes() {
            OID_RSA => PublicInner::Rsa(rsa::PublicKey::from_public_key_der(der).map_err(bad)?),
            OID_EC => {
                let curve = info
                    .algorithm
                    .parameters_oid()
                    .map_err(|_| CryptoError::malformed("SPKI", "EC key without a named curve"))?;
                match curve.as_bytes() {
                    OID_P256 => PublicInner::P256(
                        p256::ecdsa::VerifyingKey::from_public_key_der(der).map_err(bad)?,
                    ),
                    OID_P384 => PublicInner::P384(
                        p384::ecdsa::VerifyingKey::from_public_key_der(der).map_err(bad)?,
                    ),
                    _ => {
                        return Err(CryptoError::unsupported(format!(
                            "EC curve {curve} (only P-256 and P-384)"
                        )));
                    }
                }
            }
            _ => {
                return Err(CryptoError::unsupported(format!(
                    "SPKI algorithm {}",
                    info.algorithm.oid
                )));
            }
        };
        let key = Self::from_inner(inner)?;
        if key.spki != der {
            return Err(CryptoError::malformed(
                "SPKI",
                "not the canonical encoding (compressed point, extra fields or non-minimal DER)",
            ));
        }
        Ok(key)
    }

    /// Parses a PEM `PUBLIC KEY` document (RFC 7468).
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPublicKey::from_spki_der`], plus PEM errors.
    pub fn from_spki_pem(pem: &str) -> Result<Self> {
        Self::from_spki_der(&pem_decode(pem, "PUBLIC KEY")?)
    }

    /// The SPKI DER encoding.
    #[must_use]
    pub fn to_spki_der(&self) -> &[u8] {
        &self.spki
    }

    /// The SPKI PEM encoding (`-----BEGIN PUBLIC KEY-----`).
    ///
    /// # Errors
    ///
    /// Never in practice; the `Result` comes from the PEM encoder.
    pub fn to_spki_pem(&self) -> Result<String> {
        pem_encode("PUBLIC KEY", &self.spki)
    }

    /// An EC key from a SEC1 point (compressed `02/03 ‖ x` or uncompressed
    /// `04 ‖ x ‖ y`).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a point not on the curve or the
    /// identity; [`CryptoError::Unsupported`] for [`ClassicalKeyType::Rsa`].
    pub fn from_sec1(curve: ClassicalKeyType, point: &[u8]) -> Result<Self> {
        let bad = |_| CryptoError::malformed("EC public key", "not a point on the curve");
        let inner = match curve {
            ClassicalKeyType::EcP256 => {
                PublicInner::P256(p256::ecdsa::VerifyingKey::from_sec1_bytes(point).map_err(bad)?)
            }
            ClassicalKeyType::EcP384 => {
                PublicInner::P384(p384::ecdsa::VerifyingKey::from_sec1_bytes(point).map_err(bad)?)
            }
            ClassicalKeyType::Rsa => {
                return Err(CryptoError::unsupported("SEC1 encoding of an RSA key"));
            }
        };
        Self::from_inner(inner)
    }

    /// An RSA key from its big-endian modulus `n` and exponent `e` (minimal
    /// encodings, as JWK requires).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] / [`CryptoError::LimitExceeded`] for a
    /// key outside the RSA policy.
    pub fn from_rsa_components(n: &[u8], e: &[u8]) -> Result<Self> {
        Self::from_inner(PublicInner::Rsa(rsa_from_parts(n, e)?))
    }

    /// The key type.
    #[must_use]
    pub fn key_type(&self) -> ClassicalKeyType {
        match self.inner {
            PublicInner::P256(_) => ClassicalKeyType::EcP256,
            PublicInner::P384(_) => ClassicalKeyType::EcP384,
            PublicInner::Rsa(_) => ClassicalKeyType::Rsa,
        }
    }

    /// The key id ([`PublicKeyId`] transcript over the SPKI DER).
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.id
    }

    /// The modulus size of an RSA key in bits.
    #[must_use]
    pub fn rsa_bits(&self) -> Option<usize> {
        match &self.inner {
            PublicInner::Rsa(k) => Some(k.n().bit_width_vartime() as usize),
            _ => None,
        }
    }

    /// The minimal big-endian modulus and exponent of an RSA key.
    #[must_use]
    pub fn rsa_components(&self) -> Option<(Vec<u8>, Vec<u8>)> {
        match &self.inner {
            PublicInner::Rsa(k) => Some((k.n_bytes().into_vec(), k.e_bytes().into_vec())),
            _ => None,
        }
    }

    /// The SEC1 point of an EC key.
    #[must_use]
    pub fn ec_point(&self, compressed: bool) -> Option<Vec<u8>> {
        match &self.inner {
            PublicInner::P256(k) => Some(k.to_sec1_point(compressed).as_bytes().to_vec()),
            PublicInner::P384(k) => Some(k.to_sec1_point(compressed).as_bytes().to_vec()),
            PublicInner::Rsa(_) => None,
        }
    }

    /// `true` when this key can verify (or its private key make) `algorithm`
    /// signatures.
    #[must_use]
    pub fn supports(&self, algorithm: ClassicalAlgorithm) -> bool {
        match algorithm.ec_curve() {
            Some(curve) => curve == self.key_type(),
            None => self.key_type() == ClassicalKeyType::Rsa,
        }
    }

    /// Verifies `signature` over `message` (hashed with the scheme's
    /// digest).
    ///
    /// ECDSA signatures are malleable: both `(r, s)` and `(r, n − s)`
    /// verify (as X.509 and JWS require), and anyone can compute the second
    /// from the first. Do not use signature bytes as an identifier or a
    /// de-duplication key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the signature does not
    /// verify, names another scheme, or the key cannot verify `algorithm`.
    pub fn verify(
        &self,
        algorithm: ClassicalAlgorithm,
        message: &[u8],
        signature: &ClassicalSignature,
    ) -> Result<()> {
        self.verify_digest(algorithm, &algorithm.digest().digest(message), signature)
    }

    /// Verifies `signature` over a caller-computed digest (the raw
    /// interface of an HSM, cloud KMS or X.509 toolkit).
    ///
    /// ECDSA signatures are malleable, as for
    /// [`ClassicalPublicKey::verify`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a digest of the wrong length;
    /// otherwise as for [`ClassicalPublicKey::verify`].
    pub fn verify_digest(
        &self,
        algorithm: ClassicalAlgorithm,
        digest: &[u8],
        signature: &ClassicalSignature,
    ) -> Result<()> {
        if digest.len() != algorithm.digest_len() {
            return Err(CryptoError::malformed(
                "digest",
                format!("{algorithm} signs a {}-byte digest", algorithm.digest_len()),
            ));
        }
        if signature.algorithm() != algorithm || !self.supports(algorithm) {
            return Err(CryptoError::verification(
                "classical signature algorithm does not match",
            ));
        }
        let fail = |_| CryptoError::verification("classical signature");
        let sig = signature.as_bytes();
        match &self.inner {
            PublicInner::P256(k) => {
                let s = p256::ecdsa::Signature::from_slice(sig).map_err(fail)?;
                k.verify_prehash(digest, &s).map_err(fail)
            }
            PublicInner::P384(k) => {
                let s = p384::ecdsa::Signature::from_slice(sig).map_err(fail)?;
                k.verify_prehash(digest, &s).map_err(fail)
            }
            PublicInner::Rsa(k) => {
                if sig.len() != k.size() {
                    return Err(CryptoError::verification(
                        "RSA signature length differs from the modulus length",
                    ));
                }
                let result = match (algorithm.is_pss(), algorithm.digest()) {
                    (false, ClassicalDigest::Sha256) => {
                        k.verify(Pkcs1v15Sign::new::<rsa::sha2::Sha256>(), digest, sig)
                    }
                    (false, ClassicalDigest::Sha384) => {
                        k.verify(Pkcs1v15Sign::new::<rsa::sha2::Sha384>(), digest, sig)
                    }
                    (false, ClassicalDigest::Sha512) => {
                        k.verify(Pkcs1v15Sign::new::<rsa::sha2::Sha512>(), digest, sig)
                    }
                    // Salt length = digest length, enforced (no auto-detect).
                    (true, ClassicalDigest::Sha256) => {
                        k.pss_verify_prehash::<rsa::sha2::Sha256>(digest, sig)
                    }
                    (true, ClassicalDigest::Sha384) => {
                        k.pss_verify_prehash::<rsa::sha2::Sha384>(digest, sig)
                    }
                    (true, ClassicalDigest::Sha512) => {
                        k.pss_verify_prehash::<rsa::sha2::Sha512>(digest, sig)
                    }
                };
                result.map_err(|_| CryptoError::verification("classical signature"))
            }
        }
    }

    /// RSA-OAEP encryption (RFC 8017 §7.1) with SHA-256, MGF1-SHA-256 and
    /// an empty label, drawing the seed from the system CSPRNG. **Classical
    /// only**: prefer [`crate::kem`] for anything new.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for an EC key;
    /// [`CryptoError::Malformed`] for a plaintext longer than
    /// `modulus length − 66` bytes.
    pub fn rsa_oaep_encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>> {
        self.rsa_oaep_encrypt_with(&mut SystemRandom, plaintext)
    }

    /// As [`ClassicalPublicKey::rsa_oaep_encrypt`] with the given generator.
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPublicKey::rsa_oaep_encrypt`].
    pub fn rsa_oaep_encrypt_with(
        &self,
        rng: &mut dyn SecureRandom,
        plaintext: &[u8],
    ) -> Result<Vec<u8>> {
        let PublicInner::Rsa(k) = &self.inner else {
            return Err(CryptoError::unsupported("RSA-OAEP with an EC key"));
        };
        if plaintext.len() + 2 * 32 + 2 > k.size() {
            return Err(CryptoError::malformed(
                "RSA-OAEP plaintext",
                format!("at most {} bytes for this key", k.size().saturating_sub(66)),
            ));
        }
        let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
        k.oaep_encrypt_with_rng::<rsa::sha2::Sha256, _>(&mut op_rng, plaintext)
            .map_err(|_| CryptoError::Internal {
                context: "RSA-OAEP encryption",
            })
    }
}

impl fmt::Debug for ClassicalPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.rsa_bits() {
            Some(bits) => write!(f, "ClassicalPublicKey(rsa-{bits}, {})", self.id),
            None => write!(f, "ClassicalPublicKey({}, {})", self.key_type(), self.id),
        }
    }
}
