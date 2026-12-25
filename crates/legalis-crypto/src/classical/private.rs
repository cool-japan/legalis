//! Classical private keys: generation, PKCS#8, signing and RSA-OAEP
//! decryption.

use std::fmt;

use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use rsa::traits::PaddingScheme as _;
use rsa::{Generate as _, Pkcs1v15Sign};
use spki::der::Decode;
use subtle::ConstantTimeEq as _;
use zeroize::{Zeroize as _, Zeroizing};

use super::algorithm::{ClassicalAlgorithm, ClassicalDigest, ClassicalKeySpec, ClassicalKeyType};
use super::public::{
    ClassicalPublicKey, MAX_CLASSICAL_DER_LEN, OID_EC, OID_P256, OID_P384, OID_P521, OID_RSA,
    PublicInner, ecdsa_prehash,
};
use super::rsa_policy::MIN_RSA_BITS;
use super::signature::ClassicalSignature;
use crate::encoding::{pem_decode, pem_encode};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;
use crate::sign::PublicKeyId;

enum PrivateInner {
    P256(p256::ecdsa::SigningKey),
    P384(p384::ecdsa::SigningKey),
    P521(Box<p521::ecdsa::SigningKey>),
    Rsa(Box<rsa::PrivateKey>),
}

/// A classical private key: ECDSA P-256, P-384, P-521 or RSA. **Classical
/// only** (see [`crate::classical`]).
///
/// * Generation draws from an injected [`SecureRandom`] (RSA: 2048, 3072
///   or 4096 bits, exponent 65537).
/// * PKCS#8 (RFC 5958 `OneAsymmetricKey` v1) DER and PEM (`PRIVATE KEY`);
///   unencrypted: protect it with [`crate::keystore`] or an
///   [`crate::aead`] envelope.
/// * ECDSA signs deterministically (RFC 6979); RSA signing and OAEP
///   decryption are blinded with randomness from the injected generator.
///
/// The key material is zeroised on drop (the backends implement
/// `ZeroizeOnDrop`) and never shown in `Debug`.
///
/// # Example
///
/// ```
/// use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalPrivateKey};
///
/// let key = ClassicalPrivateKey::generate(ClassicalKeySpec::EcP256)?;
/// let pkcs8 = key.to_pkcs8_der()?;
/// let again = ClassicalPrivateKey::from_pkcs8_der(pkcs8.expose())?;
/// let sig = again.sign(ClassicalAlgorithm::EcdsaP256Sha256, b"m")?;
/// key.public_key().verify(ClassicalAlgorithm::EcdsaP256Sha256, b"m", &sig)?;
/// // RFC 6979: the same key and message give the same signature.
/// assert_eq!(sig, key.sign(ClassicalAlgorithm::EcdsaP256Sha256, b"m")?);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct ClassicalPrivateKey {
    inner: PrivateInner,
    public: ClassicalPublicKey,
}

impl ClassicalPrivateKey {
    fn from_inner(inner: PrivateInner) -> Result<Self> {
        Self::from_inner_with(inner, MIN_RSA_BITS)
    }

    fn from_inner_with(inner: PrivateInner, min_rsa_bits: usize) -> Result<Self> {
        let public = ClassicalPublicKey::from_inner_with(
            match &inner {
                PrivateInner::P256(k) => PublicInner::P256(*k.verifying_key()),
                PrivateInner::P384(k) => PublicInner::P384(*k.verifying_key()),
                PrivateInner::P521(k) => PublicInner::P521(Box::new(*k.verifying_key())),
                PrivateInner::Rsa(k) => PublicInner::Rsa(k.to_public_key()),
            },
            min_rsa_bits,
        )?;
        Ok(Self { inner, public })
    }

    /// A fresh key from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`] if randomness cannot be drawn.
    pub fn generate(spec: ClassicalKeySpec) -> Result<Self> {
        Self::generate_with(spec, &mut SystemRandom)
    }

    /// A fresh key from the given generator (a seeded generator gives a
    /// reproducible key, for tests).
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPrivateKey::generate`].
    pub fn generate_with(spec: ClassicalKeySpec, rng: &mut dyn SecureRandom) -> Result<Self> {
        let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
        let inner = match (spec.key_type(), spec.rsa_bits()) {
            (ClassicalKeyType::EcP256, _) => {
                PrivateInner::P256(p256::ecdsa::SigningKey::generate_from_rng(&mut op_rng))
            }
            (ClassicalKeyType::EcP384, _) => {
                PrivateInner::P384(p384::ecdsa::SigningKey::generate_from_rng(&mut op_rng))
            }
            (ClassicalKeyType::EcP521, _) => PrivateInner::P521(Box::new(
                p521::ecdsa::SigningKey::generate_from_rng(&mut op_rng),
            )),
            (_, Some(bits)) => PrivateInner::Rsa(Box::new(
                rsa::PrivateKey::new(&mut op_rng, bits).map_err(|_| CryptoError::Internal {
                    context: "RSA key generation",
                })?,
            )),
            (_, None) => return Err(CryptoError::unsupported(format!("key spec {spec}"))),
        };
        Self::from_inner(inner)
    }

    /// Parses an unencrypted PKCS#8 DER private key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid DER, an inconsistent RSA key
    /// or one outside the RSA policy; [`CryptoError::Unsupported`] for
    /// another algorithm or curve (and for encrypted PKCS#8);
    /// [`CryptoError::LimitExceeded`] above [`MAX_CLASSICAL_DER_LEN`].
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self> {
        Self::from_pkcs8_der_with(der, MIN_RSA_BITS)
    }

    /// As [`ClassicalPrivateKey::from_pkcs8_der`] with an RSA floor of
    /// `min_rsa_bits` (at least the legacy 1024).
    pub(crate) fn from_pkcs8_der_with(der: &[u8], min_rsa_bits: usize) -> Result<Self> {
        if der.len() > MAX_CLASSICAL_DER_LEN {
            return Err(CryptoError::limit("PKCS#8 DER too long"));
        }
        let info = pkcs8::PrivateKeyInfoRef::from_der(der)
            .map_err(|_| CryptoError::malformed("PKCS#8", "not a DER PrivateKeyInfo"))?;
        let bad = |_| CryptoError::malformed("PKCS#8", "invalid private key");
        let inner = match info.algorithm.oid.as_bytes() {
            OID_RSA => {
                let key = rsa::PrivateKey::from_pkcs8_der(der).map_err(bad)?;
                key.validate()
                    .map_err(|_| CryptoError::malformed("PKCS#8", "inconsistent RSA key"))?;
                PrivateInner::Rsa(Box::new(key))
            }
            OID_EC => {
                let curve = info.algorithm.parameters_oid().map_err(|_| {
                    CryptoError::malformed("PKCS#8", "EC key without a named curve")
                })?;
                match curve.as_bytes() {
                    OID_P256 => PrivateInner::P256(
                        p256::ecdsa::SigningKey::from_pkcs8_der(der).map_err(bad)?,
                    ),
                    OID_P384 => PrivateInner::P384(
                        p384::ecdsa::SigningKey::from_pkcs8_der(der).map_err(bad)?,
                    ),
                    OID_P521 => PrivateInner::P521(Box::new(
                        p521::ecdsa::SigningKey::from_pkcs8_der(der).map_err(bad)?,
                    )),
                    _ => {
                        return Err(CryptoError::unsupported(format!(
                            "EC curve {curve} (only P-256, P-384 and P-521)"
                        )));
                    }
                }
            }
            _ => {
                return Err(CryptoError::unsupported(format!(
                    "PKCS#8 algorithm {}",
                    info.algorithm.oid
                )));
            }
        };
        Self::from_inner_with(inner, min_rsa_bits)
    }

    /// Parses a PEM `PRIVATE KEY` document.
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPrivateKey::from_pkcs8_der`], plus PEM errors
    /// (an `ENCRYPTED PRIVATE KEY` or `RSA PRIVATE KEY` label is refused).
    pub fn from_pkcs8_pem(pem: &str) -> Result<Self> {
        let der = Zeroizing::new(pem_decode(pem, "PRIVATE KEY")?);
        Self::from_pkcs8_der(&der)
    }

    /// Parses a DER PKCS #1 `RSAPrivateKey` (RFC 8017 appendix A.1.2; two
    /// primes), the form of `-----BEGIN RSA PRIVATE KEY-----` files and of
    /// some service-account keys. The key must pass the RSA policy and be
    /// consistent.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid DER, an inconsistent key or
    /// one outside the RSA policy; [`CryptoError::LimitExceeded`] above
    /// [`MAX_CLASSICAL_DER_LEN`].
    pub fn rsa_from_pkcs1_der(der: &[u8]) -> Result<Self> {
        Self::rsa_from_pkcs1_der_with(der, MIN_RSA_BITS)
    }

    /// Parses a PEM `RSA PRIVATE KEY` document (PKCS #1).
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPrivateKey::rsa_from_pkcs1_der`], plus PEM errors.
    pub fn rsa_from_pkcs1_pem(pem: &str) -> Result<Self> {
        let der = Zeroizing::new(pem_decode(pem, "RSA PRIVATE KEY")?);
        Self::rsa_from_pkcs1_der(&der)
    }

    /// As [`ClassicalPrivateKey::rsa_from_pkcs1_der`] with an RSA floor.
    pub(crate) fn rsa_from_pkcs1_der_with(der: &[u8], min_rsa_bits: usize) -> Result<Self> {
        use rsa::pkcs1::DecodeRsaPrivateKey as _;
        if der.len() > MAX_CLASSICAL_DER_LEN {
            return Err(CryptoError::limit("RSAPrivateKey DER too long"));
        }
        let key = rsa::PrivateKey::from_pkcs1_der(der)
            .map_err(|_| CryptoError::malformed("RSA private key", "not a valid RSAPrivateKey"))?;
        key.validate()
            .map_err(|_| CryptoError::malformed("RSA private key", "inconsistent RSA key"))?;
        Self::from_inner_with(PrivateInner::Rsa(Box::new(key)), min_rsa_bits)
    }

    /// The unencrypted PKCS#8 DER encoding. Handle with care.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] if the backend cannot encode the key.
    pub fn to_pkcs8_der(&self) -> Result<SecretBytes> {
        let err = |_| CryptoError::Internal {
            context: "PKCS#8 encoding",
        };
        let doc = match &self.inner {
            PrivateInner::P256(k) => k.to_pkcs8_der().map_err(err)?,
            PrivateInner::P384(k) => k.to_pkcs8_der().map_err(err)?,
            PrivateInner::P521(k) => k.to_pkcs8_der().map_err(err)?,
            PrivateInner::Rsa(k) => k.to_pkcs8_der().map_err(err)?,
        };
        Ok(SecretBytes::from_slice(doc.as_bytes()))
    }

    /// The unencrypted PKCS#8 PEM encoding (`-----BEGIN PRIVATE KEY-----`),
    /// as UTF-8 bytes. Handle with care.
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPrivateKey::to_pkcs8_der`].
    pub fn to_pkcs8_pem(&self) -> Result<SecretBytes> {
        let der = self.to_pkcs8_der()?;
        Ok(SecretBytes::from_vec(
            pem_encode("PRIVATE KEY", der.expose())?.into_bytes(),
        ))
    }

    /// The matching public key.
    #[must_use]
    pub fn public_key(&self) -> &ClassicalPublicKey {
        &self.public
    }

    /// The key id of the public key.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.public.key_id()
    }

    /// The key type.
    #[must_use]
    pub fn key_type(&self) -> ClassicalKeyType {
        self.public.key_type()
    }

    /// The private scalar of an EC key (big-endian, field width), for JWK
    /// export.
    pub(crate) fn ec_scalar(&self) -> Option<SecretBytes> {
        // The backend returns the scalar in a plain array: copy it out and
        // wipe the array before it drops.
        fn take(scalar: &mut [u8]) -> SecretBytes {
            let out = SecretBytes::from_slice(scalar);
            scalar.zeroize();
            out
        }
        match &self.inner {
            PrivateInner::P256(k) => Some(take(k.to_bytes().as_mut_slice())),
            PrivateInner::P384(k) => Some(take(k.to_bytes().as_mut_slice())),
            PrivateInner::P521(k) => Some(take(k.to_bytes().as_mut_slice())),
            PrivateInner::Rsa(_) => None,
        }
    }

    /// The RSA private components `[n, e, d, p, q, dp, dq, qi]`, minimal
    /// big-endian (JWK, RFC 7518 §6.3.2). `None` for an EC key.
    pub(crate) fn rsa_private_components(&self) -> Result<Option<[SecretBytes; 8]>> {
        use rsa::traits::{PrivateKeyParts as _, PublicKeyParts as _};
        let PrivateInner::Rsa(k) = &self.inner else {
            return Ok(None);
        };
        let [p, q] = k.primes() else {
            return Err(CryptoError::unsupported("multi-prime RSA private JWK"));
        };
        let missing = || CryptoError::Internal {
            context: "RSA CRT values",
        };
        // Copies of secret values and their byte encodings are wiped when
        // they drop (`BoxedUint` and `Box<[u8]>` do not wipe themselves).
        let qi = Zeroizing::new(k.crt_coefficient().ok_or_else(missing)?);
        let dp = Zeroizing::new(k.dp().ok_or_else(missing)?.clone());
        let dq = Zeroizing::new(k.dq().ok_or_else(missing)?.clone());
        let n = k.n().as_ref().clone();
        let e = k.e().clone();
        let values: [&rsa::BoxedUint; 8] = [&n, &e, k.d(), p.as_ref(), q.as_ref(), &dp, &dq, &qi];
        Ok(Some(values.map(|v| {
            let bytes = Zeroizing::new(v.to_be_bytes());
            minimal(&bytes)
        })))
    }

    /// An RSA key from its JWK components (two primes). `dp`, `dq` and
    /// `qi` must equal the values the key derives.
    pub(crate) fn from_rsa_private_components(parts: &[Zeroizing<Vec<u8>>; 8]) -> Result<Self> {
        let [n, e, d, p, q, ..] = parts;
        let bad = || CryptoError::malformed("RSA private key", "inconsistent components");
        // The public values may be decoded in variable time. The secret ones
        // (d, p, q) are decoded at the precision of the public modulus, so
        // their limb count never depends on their own length; a component
        // longer than the modulus is refused.
        let public = |b: &[u8]| rsa::BoxedUint::from_be_slice_vartime(b);
        let precision = u32::try_from(n.len().saturating_mul(8))
            .map_err(|_| CryptoError::limit("RSA modulus too long"))?;
        let secret = |b: &[u8]| {
            rsa::BoxedUint::from_be_slice(b, precision)
                .map_err(|_| CryptoError::malformed("RSA private key", "component longer than n"))
        };
        let key = rsa::PrivateKey::from_components(
            public(n),
            public(e),
            secret(d)?,
            vec![secret(p)?, secret(q)?],
        )
        .map_err(|_| bad())?;
        let made = Self::from_inner(PrivateInner::Rsa(Box::new(key)))?;
        let derived = made.rsa_private_components()?.ok_or_else(bad)?;
        let mut same = subtle::Choice::from(1u8);
        for (given, ours) in parts.iter().zip(derived.iter()) {
            same &= minimal(given).expose().ct_eq(ours.expose());
        }
        if !bool::from(same) {
            return Err(bad());
        }
        Ok(made)
    }

    /// An EC key from its private scalar (JWK `d`).
    pub(crate) fn from_ec_scalar(curve: ClassicalKeyType, scalar: &[u8]) -> Result<Self> {
        let bad = |_| CryptoError::malformed("EC private key", "scalar out of range");
        let inner = match curve {
            ClassicalKeyType::EcP256 => {
                PrivateInner::P256(p256::ecdsa::SigningKey::from_slice(scalar).map_err(bad)?)
            }
            ClassicalKeyType::EcP384 => {
                PrivateInner::P384(p384::ecdsa::SigningKey::from_slice(scalar).map_err(bad)?)
            }
            ClassicalKeyType::EcP521 => PrivateInner::P521(Box::new(
                p521::ecdsa::SigningKey::from_slice(scalar).map_err(bad)?,
            )),
            ClassicalKeyType::Rsa => {
                return Err(CryptoError::unsupported("RSA private key from a scalar"));
            }
        };
        Self::from_inner(inner)
    }

    /// Signs `message` (hashed with the scheme's digest), drawing RSA
    /// blinding and PSS salt from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] when the key cannot make `algorithm`
    /// signatures; [`CryptoError::RandomnessUnavailable`].
    pub fn sign(
        &self,
        algorithm: ClassicalAlgorithm,
        message: &[u8],
    ) -> Result<ClassicalSignature> {
        self.sign_with(&mut SystemRandom, algorithm, message)
    }

    /// As [`ClassicalPrivateKey::sign`] with the given generator.
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPrivateKey::sign`].
    pub fn sign_with(
        &self,
        rng: &mut dyn SecureRandom,
        algorithm: ClassicalAlgorithm,
        message: &[u8],
    ) -> Result<ClassicalSignature> {
        self.sign_digest_with(rng, algorithm, &algorithm.digest().digest(message))
    }

    /// Signs a caller-computed digest: the raw interface (X.509 TBS, CMS
    /// signed attributes, KMS `Sign` with `MessageType: DIGEST`). The
    /// digest is signed as given, without this crate's domain framing.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a digest of the wrong length;
    /// otherwise as for [`ClassicalPrivateKey::sign`].
    pub fn sign_digest(
        &self,
        algorithm: ClassicalAlgorithm,
        digest: &[u8],
    ) -> Result<ClassicalSignature> {
        self.sign_digest_with(&mut SystemRandom, algorithm, digest)
    }

    /// As [`ClassicalPrivateKey::sign_digest`] with the given generator.
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPrivateKey::sign_digest`].
    pub fn sign_digest_with(
        &self,
        rng: &mut dyn SecureRandom,
        algorithm: ClassicalAlgorithm,
        digest: &[u8],
    ) -> Result<ClassicalSignature> {
        if digest.len() != algorithm.digest_len() {
            return Err(CryptoError::malformed(
                "digest",
                format!("{algorithm} signs a {}-byte digest", algorithm.digest_len()),
            ));
        }
        if !self.public.supports(algorithm) {
            return Err(CryptoError::unsupported(format!(
                "{algorithm} with a {} key",
                self.key_type()
            )));
        }
        let bytes = if algorithm.is_rsa() {
            if algorithm.is_pss() {
                self.sign_rsa_pss_prehash(rng, algorithm.digest(), digest)?
            } else {
                self.sign_rsa_pkcs1v15_prehash(rng, algorithm.digest(), digest)?
            }
        } else {
            self.sign_ecdsa_prehash(algorithm.digest(), digest)?
        };
        Ok(ClassicalSignature::new_unchecked(algorithm, bytes))
    }

    /// ECDSA (RFC 6979) over a prehash of any length (see
    /// [`ecdsa_prehash`]); returns the fixed `r ‖ s` form.
    pub(crate) fn sign_ecdsa_prehash(
        &self,
        hash: ClassicalDigest,
        prehash: &[u8],
    ) -> Result<Vec<u8>> {
        let field_len = self
            .key_type()
            .field_len()
            .ok_or_else(|| CryptoError::unsupported("ECDSA with an RSA key"))?;
        if prehash.len() != hash.len() {
            return Err(CryptoError::malformed(
                "ECDSA prehash",
                "wrong length for the hash",
            ));
        }
        let padded = ecdsa_prehash(field_len, prehash)?;
        Ok(match &self.inner {
            PrivateInner::P256(k) => rfc6979(k, hash, &padded)?.to_vec(),
            PrivateInner::P384(k) => rfc6979(k, hash, &padded)?.to_vec(),
            PrivateInner::P521(k) => rfc6979(k, hash, &padded)?.to_vec(),
            PrivateInner::Rsa(_) => {
                return Err(CryptoError::unsupported("ECDSA with an RSA key"));
            }
        })
    }

    /// RSASSA-PKCS1-v1_5 over a caller digest (never SHA-1), blinded.
    pub(crate) fn sign_rsa_pkcs1v15_prehash(
        &self,
        rng: &mut dyn SecureRandom,
        hash: ClassicalDigest,
        digest: &[u8],
    ) -> Result<Vec<u8>> {
        let PrivateInner::Rsa(k) = &self.inner else {
            return Err(CryptoError::unsupported("RSA signing with an EC key"));
        };
        if digest.len() != hash.len() {
            return Err(CryptoError::malformed(
                "digest",
                "wrong length for the hash",
            ));
        }
        let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
        match hash {
            ClassicalDigest::Sha1 => {
                return Err(CryptoError::unsupported("signing with SHA-1"));
            }
            ClassicalDigest::Sha256 => k.sign_with_rng(
                &mut op_rng,
                Pkcs1v15Sign::new::<rsa::sha2::Sha256>(),
                digest,
            ),
            ClassicalDigest::Sha384 => k.sign_with_rng(
                &mut op_rng,
                Pkcs1v15Sign::new::<rsa::sha2::Sha384>(),
                digest,
            ),
            ClassicalDigest::Sha512 => k.sign_with_rng(
                &mut op_rng,
                Pkcs1v15Sign::new::<rsa::sha2::Sha512>(),
                digest,
            ),
        }
        .map_err(|_| CryptoError::Internal {
            context: "RSA signing",
        })
    }

    /// RSASSA-PSS over a caller digest with MGF1 over the same hash and a
    /// salt as long as the digest (never SHA-1), blinded; the salt comes
    /// from `rng`.
    pub(crate) fn sign_rsa_pss_prehash(
        &self,
        rng: &mut dyn SecureRandom,
        hash: ClassicalDigest,
        digest: &[u8],
    ) -> Result<Vec<u8>> {
        let PrivateInner::Rsa(k) = &self.inner else {
            return Err(CryptoError::unsupported("RSA signing with an EC key"));
        };
        if digest.len() != hash.len() {
            return Err(CryptoError::malformed(
                "digest",
                "wrong length for the hash",
            ));
        }
        let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
        match hash {
            ClassicalDigest::Sha1 => {
                return Err(CryptoError::unsupported("signing with SHA-1"));
            }
            ClassicalDigest::Sha256 => {
                k.pss_sign_prehash_with_rng::<rsa::sha2::Sha256, _>(&mut op_rng, digest)
            }
            ClassicalDigest::Sha384 => {
                k.pss_sign_prehash_with_rng::<rsa::sha2::Sha384, _>(&mut op_rng, digest)
            }
            ClassicalDigest::Sha512 => {
                k.pss_sign_prehash_with_rng::<rsa::sha2::Sha512, _>(&mut op_rng, digest)
            }
        }
        .map_err(|_| CryptoError::Internal {
            context: "RSA signing",
        })
    }

    /// RSA-OAEP decryption (SHA-256, MGF1-SHA-256, empty label), blinded
    /// with randomness from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for an EC key;
    /// [`CryptoError::VerificationFailed`] for any invalid ciphertext (one
    /// error for every padding failure).
    pub fn rsa_oaep_decrypt(&self, ciphertext: &[u8]) -> Result<SecretBytes> {
        self.rsa_oaep_decrypt_with(&mut SystemRandom, ciphertext)
    }

    /// As [`ClassicalPrivateKey::rsa_oaep_decrypt`] with the given generator
    /// for blinding.
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPrivateKey::rsa_oaep_decrypt`].
    pub fn rsa_oaep_decrypt_with(
        &self,
        rng: &mut dyn SecureRandom,
        ciphertext: &[u8],
    ) -> Result<SecretBytes> {
        self.rsa_oaep_decrypt_with_label_and_rng(rng, ciphertext, b"")
    }

    /// Decrypts what
    /// [`ClassicalPublicKey::rsa_oaep_encrypt_with_label`] produced with the
    /// same `label` (RFC 8017 §7.1.2), blinded with randomness from the
    /// system CSPRNG.
    ///
    /// # Errors
    ///
    /// As for [`ClassicalPrivateKey::rsa_oaep_decrypt`]; another label is
    /// the same [`CryptoError::VerificationFailed`] as an invalid
    /// ciphertext.
    pub fn rsa_oaep_decrypt_with_label(
        &self,
        ciphertext: &[u8],
        label: &[u8],
    ) -> Result<SecretBytes> {
        self.rsa_oaep_decrypt_with_label_and_rng(&mut SystemRandom, ciphertext, label)
    }

    fn rsa_oaep_decrypt_with_label_and_rng(
        &self,
        rng: &mut dyn SecureRandom,
        ciphertext: &[u8],
        label: &[u8],
    ) -> Result<SecretBytes> {
        let PrivateInner::Rsa(k) = &self.inner else {
            return Err(CryptoError::unsupported("RSA-OAEP with an EC key"));
        };
        // RFC 8017 §7.1.2 step 1: the ciphertext is exactly k bytes (the
        // backend would accept leading zero bytes).
        if ciphertext.len() != rsa::traits::PublicKeyParts::size(k.as_ref()) {
            return Err(CryptoError::verification("RSA-OAEP ciphertext"));
        }
        let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
        let decoded = rsa::Oaep::<rsa::sha2::Sha256>::new_with_label(label).decrypt(
            Some(&mut op_rng),
            k,
            ciphertext,
        );
        // RFC 8017 §7.1.2 step 3g: the leading octet Y of the encoded
        // message must be 0. The `rsa` 0.10.0 OAEP decoder does not check
        // it (Wycheproof tcId 23 "First byte is 1" decrypts), so this crate
        // recomputes the blinded RSA decryption and checks Y in constant
        // time. Both results are combined before deciding, and every
        // failure is the same error.
        let y_is_zero = oaep_leading_octet_is_zero(k, &mut op_rng, ciphertext);
        match decoded {
            Ok(plain) if y_is_zero => Ok(SecretBytes::from_vec(plain)),
            Ok(mut plain) => {
                zeroize::Zeroize::zeroize(&mut plain);
                Err(CryptoError::verification("RSA-OAEP ciphertext"))
            }
            Err(_) => Err(CryptoError::verification("RSA-OAEP ciphertext")),
        }
    }
}

/// `true` when the RSA decryption of `ciphertext` (exactly k bytes) is below
/// 2^(8(k−1)), i.e. its k-byte encoding starts with 0x00. Blinded; the
/// comparison is constant-time.
fn oaep_leading_octet_is_zero(
    key: &rsa::PrivateKey,
    rng: &mut rand_chacha::ChaCha20Rng,
    ciphertext: &[u8],
) -> bool {
    use rsa::traits::PublicKeyParts;
    use subtle::ConstantTimeEq;
    let k = key.size();
    let Ok(c) = rsa::BoxedUint::from_be_slice(ciphertext, key.n_bits_precision()) else {
        return false;
    };
    let Ok(mut m) = rsa::hazmat::rsa_decrypt_and_check(key, Some(rng), &c) else {
        return false;
    };
    let em = Zeroizing::new(m.to_be_bytes().into_vec());
    zeroize::Zeroize::zeroize(&mut m);
    // `em` is the precision width (≥ k); every byte before the last k − 1
    // must be zero.
    let Some(split) = em.len().checked_sub(k - 1) else {
        return false;
    };
    let high = em[..split].iter().fold(0u8, |acc, &b| acc | b);
    bool::from(high.ct_eq(&0))
}

impl fmt::Debug for ClassicalPrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClassicalPrivateKey({:?}, redacted)", self.public)
    }
}

/// Big-endian bytes without leading zeros (at least one byte).
fn minimal(bytes: &[u8]) -> SecretBytes {
    let start = bytes
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(bytes.len().saturating_sub(1));
    SecretBytes::from_slice(&bytes[start..])
}

/// Deterministic ECDSA (RFC 6979 section 3.2) whose HMAC-DRBG uses the
/// same hash as the message digest, as the RFC specifies (its test vectors
/// pair every curve with every hash). SHA-1 is never used to sign.
fn rfc6979<C>(
    key: &ecdsa::SigningKey<C>,
    hash: ClassicalDigest,
    prehash: &[u8],
) -> Result<ecdsa::Signature<C>>
where
    C: ecdsa::EcdsaCurve + ecdsa::elliptic_curve::CurveArithmetic,
{
    use ecdsa::hazmat::sign_prehashed_rfc6979;
    let d = key.as_nonzero_scalar();
    Ok(match hash {
        ClassicalDigest::Sha256 => sign_prehashed_rfc6979::<C, sha2::Sha256>(d, prehash, &[]).0,
        ClassicalDigest::Sha384 => sign_prehashed_rfc6979::<C, sha2::Sha384>(d, prehash, &[]).0,
        ClassicalDigest::Sha512 => sign_prehashed_rfc6979::<C, sha2::Sha512>(d, prehash, &[]).0,
        ClassicalDigest::Sha1 => {
            return Err(CryptoError::unsupported(
                "ECDSA signing with SHA-1 (verification only)",
            ));
        }
    })
}
