//! [`ExternalPrivateKey`]: signatures in the bytes an external standard
//! dictates, from keys held in memory (PKCS #8, PKCS #1, seeds).

use std::fmt;

use pkcs8::der::{Decode, Reader as _, SliceReader, Tag, TagNumber, Tagged as _};
use zeroize::Zeroizing;

use super::ed25519::RawEd25519Signer;
use super::mldsa;
use super::oids;
use super::public::{ExternalPublicKey, PublicInner};
use super::scheme::{
    EcdsaEncoding, ExternalKeyPolicy, ExternalKeyType, ExternalScheme, MlDsaParameterSet,
    SchemeKind, check_raw_context,
};
use crate::classical::{ClassicalPrivateKey, MAX_CLASSICAL_DER_LEN, ecdsa_fixed_to_der};
use crate::encoding::pem_decode;
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

enum PrivateInner {
    Classical(Box<ClassicalPrivateKey>),
    Ed25519(RawEd25519Signer),
    MlDsa {
        set: MlDsaParameterSet,
        seed: Zeroizing<[u8; 32]>,
    },
}

/// A private key of an external standard: RSA, ECDSA P-256 / P-384 / P-521,
/// Ed25519 or ML-DSA-44 / 65 / 87, making signatures over the caller's
/// bytes exactly (X.509 / CMS software signers, service-account keys).
///
/// * PKCS #8 (RFC 5958, unencrypted, DER or PEM `PRIVATE KEY`): RSA
///   (`rsaEncryption`), EC (RFC 5915, named curve), Ed25519 (RFC 8410) and
///   ML-DSA (RFC 9881, the `seed` and `both` forms; in the `both` form the
///   seed is authoritative and the expanded key is not used; the
///   `expandedKey`-only form is [`CryptoError::Unsupported`]).
/// * PKCS #1 `RSAPrivateKey` (DER or PEM `RSA PRIVATE KEY`).
/// * Seeds: Ed25519 and ML-DSA keys from their 32-byte seeds; fresh
///   ML-DSA keys from the crate's CSPRNG.
///
/// RSA keys follow [`ExternalKeyPolicy`] (2048 bits and more by default).
/// Secrets are zeroised on drop and never printed. ECDSA signing is
/// deterministic (RFC 6979); RSA signing is blinded, PSS salts and ML-DSA
/// hedging come from the injected generator. Ed25519 and ML-DSA apply the
/// raw-path guards of [`super`]. SHA-1 schemes and Ed448 are never used to
/// sign.
pub struct ExternalPrivateKey {
    inner: PrivateInner,
}

fn malformed(reason: &'static str) -> CryptoError {
    CryptoError::malformed("PKCS#8 private key", reason)
}

fn seed32(bytes: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| malformed("the seed is not 32 bytes"))?;
    Ok(Zeroizing::new(array))
}

impl ExternalPrivateKey {
    /// Parses an unencrypted DER PKCS #8 `PrivateKeyInfo` /
    /// `OneAsymmetricKey`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid DER or key material, or an
    /// RSA key outside `policy`; [`CryptoError::Unsupported`] for another
    /// algorithm, curve or ML-DSA form; [`CryptoError::LimitExceeded`]
    /// above [`MAX_CLASSICAL_DER_LEN`].
    pub fn from_pkcs8_der(der: &[u8], policy: &ExternalKeyPolicy) -> Result<Self> {
        if der.len() > MAX_CLASSICAL_DER_LEN {
            return Err(CryptoError::limit("PKCS#8 DER too long"));
        }
        let info = pkcs8::PrivateKeyInfoRef::from_der(der)
            .map_err(|_| malformed("not a DER PrivateKeyInfo"))?;
        let oid = info.algorithm.oid.as_bytes();
        let no_parameters = || {
            if info.algorithm.parameters.is_some() {
                Err(malformed("EdDSA and ML-DSA keys take no parameters"))
            } else {
                Ok(())
            }
        };
        let key = info.private_key.as_bytes();
        if oid == oids::ED25519 {
            no_parameters()?;
            // CurvePrivateKey ::= OCTET STRING (RFC 8410 section 7).
            let inner = <&pkcs8::der::asn1::OctetStringRef>::from_der(key)
                .map_err(|_| malformed("invalid CurvePrivateKey"))?;
            let seed = seed32(inner.as_bytes())?;
            let parsed = Self {
                inner: PrivateInner::Ed25519(RawEd25519Signer::from_seed(&seed)),
            };
            return parsed.check_embedded_public(info.public_key.as_ref());
        }
        if let Some(set) = oids::ml_dsa_of(oid) {
            no_parameters()?;
            let seed = ml_dsa_seed(key)?;
            return Self::ml_dsa_from_seed(set, &seed)?
                .check_embedded_public(info.public_key.as_ref());
        }
        let key = ClassicalPrivateKey::from_pkcs8_der_with(der, policy.min_rsa_bits())?;
        Ok(Self::from_classical(key))
    }

    /// A PKCS #8 v2 (`OneAsymmetricKey`, RFC 5958) `publicKey` must be the
    /// key the private key derives; a different one is refused rather than
    /// ignored.
    fn check_embedded_public(
        self,
        embedded: Option<&pkcs8::der::asn1::BitStringRef<'_>>,
    ) -> Result<Self> {
        let Some(bits) = embedded else {
            return Ok(self);
        };
        let embedded = bits
            .as_bytes()
            .ok_or_else(|| malformed("publicKey BIT STRING with unused bits"))?;
        let public = self.public_key()?;
        if public.raw_bytes() == Some(embedded) {
            Ok(self)
        } else {
            Err(malformed("the publicKey does not match the private key"))
        }
    }

    /// Parses the single PEM `PRIVATE KEY` block of `text`.
    ///
    /// # Errors
    ///
    /// As for [`ExternalPrivateKey::from_pkcs8_der`], plus PEM errors.
    pub fn from_pkcs8_pem(text: &str, policy: &ExternalKeyPolicy) -> Result<Self> {
        let der = Zeroizing::new(pem_decode(text, "PRIVATE KEY")?);
        Self::from_pkcs8_der(&der, policy)
    }

    /// Parses a DER PKCS #1 `RSAPrivateKey`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid DER, an inconsistent key or
    /// one outside `policy`.
    pub fn rsa_from_pkcs1_der(der: &[u8], policy: &ExternalKeyPolicy) -> Result<Self> {
        Ok(Self::from_classical(
            ClassicalPrivateKey::rsa_from_pkcs1_der_with(der, policy.min_rsa_bits())?,
        ))
    }

    /// Parses a PEM `RSA PRIVATE KEY` document.
    ///
    /// # Errors
    ///
    /// As for [`ExternalPrivateKey::rsa_from_pkcs1_der`], plus PEM errors.
    pub fn rsa_from_pkcs1_pem(text: &str, policy: &ExternalKeyPolicy) -> Result<Self> {
        let der = Zeroizing::new(pem_decode(text, "RSA PRIVATE KEY")?);
        Self::rsa_from_pkcs1_der(&der, policy)
    }

    /// An Ed25519 key from its 32-byte seed.
    #[must_use]
    pub fn ed25519_from_seed(seed: &[u8; 32]) -> Self {
        Self {
            inner: PrivateInner::Ed25519(RawEd25519Signer::from_seed(seed)),
        }
    }

    /// An ML-DSA key from its 32-byte seed `ξ` (FIPS 204 Algorithm 6).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] if the backend refuses the seed.
    pub fn ml_dsa_from_seed(set: MlDsaParameterSet, seed: &[u8; 32]) -> Result<Self> {
        // Derive once so that an unusable seed fails here, not when signing.
        mldsa::public_from_seed(set, seed)?;
        Ok(Self {
            inner: PrivateInner::MlDsa {
                set,
                seed: Zeroizing::new(*seed),
            },
        })
    }

    /// A fresh ML-DSA key from the crate's CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate_ml_dsa(set: MlDsaParameterSet) -> Result<Self> {
        Self::generate_ml_dsa_with(set, &mut SystemRandom)
    }

    /// A fresh ML-DSA key from `rng` (a seeded generator gives a
    /// reproducible key, for tests).
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate_ml_dsa_with(
        set: MlDsaParameterSet,
        rng: &mut dyn SecureRandom,
    ) -> Result<Self> {
        let mut seed = Zeroizing::new([0u8; 32]);
        rng.fill_bytes(seed.as_mut_slice())?;
        Self::ml_dsa_from_seed(set, &seed)
    }

    /// A key of [`crate::classical`] (RSA, P-256, P-384, P-521).
    #[must_use]
    pub fn from_classical(key: ClassicalPrivateKey) -> Self {
        Self {
            inner: PrivateInner::Classical(Box::new(key)),
        }
    }

    /// The key type.
    #[must_use]
    pub fn key_type(&self) -> ExternalKeyType {
        match &self.inner {
            PrivateInner::Classical(k) => {
                ExternalPublicKey::from_classical(k.public_key().clone()).key_type()
            }
            PrivateInner::Ed25519(_) => ExternalKeyType::Ed25519,
            PrivateInner::MlDsa { set, .. } => ExternalKeyType::MlDsa(*set),
        }
    }

    /// The matching public key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] if an ML-DSA seed cannot be expanded.
    pub fn public_key(&self) -> Result<ExternalPublicKey> {
        Ok(match &self.inner {
            PrivateInner::Classical(k) => ExternalPublicKey::from_classical(k.public_key().clone()),
            PrivateInner::Ed25519(k) => ExternalPublicKey {
                inner: PublicInner::Ed25519(k.public_key()),
            },
            PrivateInner::MlDsa { set, seed } => ExternalPublicKey {
                inner: PublicInner::MlDsa(*set, mldsa::public_from_seed(*set, seed)?),
            },
        })
    }

    /// The unencrypted PKCS #8 DER encoding (ML-DSA in the RFC 9881 seed
    /// form). Handle with care.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] if the encoder fails.
    pub fn to_pkcs8_der(&self) -> Result<SecretBytes> {
        let (oid, private_key) = match &self.inner {
            PrivateInner::Classical(k) => return k.to_pkcs8_der(),
            PrivateInner::Ed25519(k) => {
                let mut inner = Zeroizing::new(Vec::with_capacity(34));
                oids::tlv(&mut inner, 0x04, k.expose_seed().expose())?;
                (oids::ED25519, inner)
            }
            PrivateInner::MlDsa { set, seed } => {
                let mut inner = Zeroizing::new(Vec::with_capacity(34));
                oids::tlv(&mut inner, 0x80, seed.as_slice())?;
                (oids::ml_dsa(*set), inner)
            }
        };
        let mut body = Zeroizing::new(Vec::with_capacity(private_key.len() + 32));
        oids::tlv(&mut body, 0x02, &[0])?;
        let mut algorithm = Vec::with_capacity(16);
        oids::tlv(&mut algorithm, 0x06, oid)?;
        oids::tlv(&mut body, 0x30, &algorithm)?;
        oids::tlv(&mut body, 0x04, &private_key)?;
        let mut out = Zeroizing::new(Vec::with_capacity(body.len() + 4));
        oids::tlv(&mut out, 0x30, &body)?;
        Ok(SecretBytes::from_slice(&out))
    }

    /// Signs `message` under `scheme`, drawing RSA blinding, PSS salts and
    /// ML-DSA hedging from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] when the key cannot make `scheme`
    /// signatures, for SHA-1 and Ed448, and for an RSASSA-PSS salt length
    /// other than the digest length; [`CryptoError::KeyUnusable`] for a raw
    /// Ed25519 message that begins with the crate's framed-transcript
    /// prefix; [`CryptoError::RandomnessUnavailable`].
    pub fn sign(&self, scheme: &ExternalScheme, message: &[u8]) -> Result<Vec<u8>> {
        self.sign_with(&mut SystemRandom, scheme, message)
    }

    /// As [`ExternalPrivateKey::sign`] with the given generator.
    ///
    /// # Errors
    ///
    /// As for [`ExternalPrivateKey::sign`].
    pub fn sign_with(
        &self,
        rng: &mut dyn SecureRandom,
        scheme: &ExternalScheme,
        message: &[u8],
    ) -> Result<Vec<u8>> {
        match scheme.hash() {
            Some(hash) => self.sign_digest_with(rng, scheme, &hash.digest(message)),
            None => match (&scheme.kind, &self.inner) {
                (SchemeKind::Ed25519, PrivateInner::Ed25519(k)) => Ok(k.sign(message)?.to_vec()),
                (SchemeKind::MlDsa { set, context }, PrivateInner::MlDsa { set: own, seed }) => {
                    if set != own {
                        return Err(mismatch(scheme));
                    }
                    check_raw_context(context)?;
                    let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
                    mldsa::sign(*set, seed, message, context, &mut op_rng)
                }
                _ => Err(mismatch(scheme)),
            },
        }
    }

    /// Signs a caller-computed digest with an RSA or ECDSA scheme.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a digest of the wrong length;
    /// otherwise as for [`ExternalPrivateKey::sign`].
    pub fn sign_digest(&self, scheme: &ExternalScheme, digest: &[u8]) -> Result<Vec<u8>> {
        self.sign_digest_with(&mut SystemRandom, scheme, digest)
    }

    /// As [`ExternalPrivateKey::sign_digest`] with the given generator.
    ///
    /// # Errors
    ///
    /// As for [`ExternalPrivateKey::sign_digest`].
    pub fn sign_digest_with(
        &self,
        rng: &mut dyn SecureRandom,
        scheme: &ExternalScheme,
        digest: &[u8],
    ) -> Result<Vec<u8>> {
        if scheme.is_legacy() {
            return Err(CryptoError::unsupported(format!(
                "signing with {scheme} (SHA-1 is for verification only)"
            )));
        }
        let PrivateInner::Classical(key) = &self.inner else {
            return Err(mismatch(scheme));
        };
        let is_rsa = key.public_key().rsa_bits().is_some();
        match &scheme.kind {
            SchemeKind::RsaPkcs1v15(hash) if is_rsa => {
                key.sign_rsa_pkcs1v15_prehash(rng, *hash, digest)
            }
            SchemeKind::RsaPss { hash, salt_len } if is_rsa => {
                if *salt_len != hash.len() {
                    return Err(CryptoError::unsupported(
                        "RSASSA-PSS signing with a salt other than the digest length",
                    ));
                }
                key.sign_rsa_pss_prehash(rng, *hash, digest)
            }
            SchemeKind::Ecdsa { hash, encoding } if !is_rsa => {
                if digest.len() != hash.len() {
                    return Err(CryptoError::malformed(
                        "digest",
                        "wrong length for the hash",
                    ));
                }
                let fixed = key.sign_ecdsa_prehash(*hash, digest)?;
                match encoding {
                    EcdsaEncoding::Fixed => Ok(fixed),
                    EcdsaEncoding::Der => {
                        ecdsa_fixed_to_der(key.key_type(), &fixed).ok_or(CryptoError::Internal {
                            context: "ECDSA DER encoding",
                        })
                    }
                }
            }
            _ => Err(mismatch(scheme)),
        }
    }

    /// **Mock services only** (`test-util`): signs a precomputed ML-DSA μ
    /// with this key, hedged with randomness from `rng`. Any μ is signed,
    /// including the μ of one of this crate's framed signatures, so this is
    /// a signing oracle: it exists for in-process mocks of services that
    /// sign μ (AWS KMS `EXTERNAL_MU`) and is never compiled into a
    /// production build.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for a non-ML-DSA key.
    #[cfg(any(test, feature = "test-util"))]
    pub fn sign_ml_dsa_external_mu_for_mock(
        &self,
        rng: &mut dyn SecureRandom,
        mu: &super::MlDsaMu,
    ) -> Result<Vec<u8>> {
        let PrivateInner::MlDsa { set, seed } = &self.inner else {
            return Err(CryptoError::unsupported("mu signing with a non-ML-DSA key"));
        };
        let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
        mldsa::sign_mu(*set, seed, mu, &mut op_rng)
    }
}

fn mismatch(scheme: &ExternalScheme) -> CryptoError {
    CryptoError::unsupported(format!("{scheme} with this key"))
}

/// The seed of an RFC 9881 `ML-DSA-PrivateKey`:
/// `CHOICE { seed [0] IMPLICIT OCTET STRING (SIZE (32)), expandedKey OCTET
/// STRING, both SEQUENCE { seed OCTET STRING (SIZE (32)), expandedKey
/// OCTET STRING } }`.
fn ml_dsa_seed(key: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let any =
        pkcs8::der::AnyRef::from_der(key).map_err(|_| malformed("invalid ML-DSA private key"))?;
    match any.tag() {
        Tag::ContextSpecific {
            constructed: false,
            number: TagNumber(0),
        } => seed32(any.value()),
        Tag::Sequence => {
            let mut reader = SliceReader::new(any.value())
                .map_err(|_| malformed("invalid ML-DSA private key"))?;
            let seed = <&pkcs8::der::asn1::OctetStringRef>::decode(&mut reader)
                .map_err(|_| malformed("invalid ML-DSA seed"))?;
            <&pkcs8::der::asn1::OctetStringRef>::decode(&mut reader)
                .map_err(|_| malformed("invalid ML-DSA expanded key"))?;
            reader
                .finish()
                .map_err(|_| malformed("trailing data in the ML-DSA private key"))?;
            seed32(seed.as_bytes())
        }
        Tag::OctetString => Err(CryptoError::unsupported(
            "ML-DSA private keys in the expandedKey-only form (use the seed form)",
        )),
        _ => Err(malformed("invalid ML-DSA private key")),
    }
}

impl fmt::Debug for ExternalPrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExternalPrivateKey({}, redacted)", self.key_type())
    }
}
