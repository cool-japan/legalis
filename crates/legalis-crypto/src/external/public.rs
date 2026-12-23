//! [`ExternalPublicKey`]: verification of signatures in the bytes an
//! external standard dictates.

use std::fmt;

use super::mldsa::{self, MlDsaMu};
use super::scheme::{
    EcdsaEncoding, ExternalKeyPolicy, ExternalKeyType, ExternalScheme, MlDsaParameterSet,
    SchemeKind, check_raw_context,
};
use crate::classical::{
    ClassicalKeyType, ClassicalPublicKey, LEGACY_MIN_RSA_BITS, MAX_CLASSICAL_DER_LEN,
    ec_der_to_fixed,
};
use crate::error::{CryptoError, Result};
use crate::sign::primitives::{ed25519_check_public, ed25519_verify};

/// Ed448 public key length (RFC 8032 §5.2.5).
pub const ED448_PUBLIC_KEY_LEN: usize = 57;
/// Ed448 signature length.
pub const ED448_SIGNATURE_LEN: usize = 114;
/// Ed25519 signature length.
pub const ED25519_SIGNATURE_LEN: usize = 64;

#[derive(Clone)]
pub(crate) enum PublicInner {
    /// RSA, P-256, P-384, P-521: the one implementation of
    /// [`crate::classical`], with its acceptance rules.
    Classical(ClassicalPublicKey),
    Ed25519([u8; 32]),
    Ed448(Box<[u8; ED448_PUBLIC_KEY_LEN]>),
    MlDsa(MlDsaParameterSet, Vec<u8>),
}

/// A public key of an external standard: RSA, ECDSA P-256 / P-384 / P-521,
/// Ed25519, Ed448 or ML-DSA-44 / 65 / 87, verifying signatures over the
/// caller's bytes exactly (X.509 / CMS, XML-DSig, JOSE, cloud KMS, NATS).
///
/// Every constructor applies the workspace's one acceptance policy for its
/// key type (see [`ExternalKeyPolicy`]): RSA keys of 1024 to 8192 bits with
/// an odd exponent of 3 to 32 bits (the per-use minimum is checked by
/// [`ExternalPublicKey::verify`] against the policy given there), EC points
/// on the curve and not the identity, canonical Ed25519 keys not of small
/// order, ML-DSA keys of the exact length.
///
/// The constructors take the key in the form a protocol carries it, so that
/// a caller with its own `SubjectPublicKeyInfo` parser (X.509) keeps its
/// own envelope rules: the PKCS #1 `RSAPublicKey`, the SEC1 point, the raw
/// EdDSA / ML-DSA key. [`ExternalPublicKey::from_spki_der`] parses a
/// complete SPKI strictly.
///
/// Classical keys stay classical: this is not a [`crate::sign::PublicKey`],
/// so it can never enter a [`crate::sign::TrustStore`] or a
/// [`crate::sign::quorum::QuorumPolicy`].
///
/// # Example
///
/// ```
/// use legalis_crypto::classical::{ClassicalKeySpec, ClassicalPrivateKey};
/// use legalis_crypto::external::{
///     EcdsaEncoding, ExternalDigest, ExternalKeyPolicy, ExternalPrivateKey, ExternalScheme,
/// };
///
/// let key = ExternalPrivateKey::from_classical(ClassicalPrivateKey::generate(ClassicalKeySpec::EcP256)?);
/// // X.509 allows SHA-384 with a P-256 key; the signature is DER.
/// let scheme = ExternalScheme::ecdsa(ExternalDigest::Sha384, EcdsaEncoding::Der);
/// let signature = key.sign(&scheme, b"tbsCertificate")?;
/// key.public_key()?.verify(&ExternalKeyPolicy::default(), &scheme, b"tbsCertificate", &signature)?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct ExternalPublicKey {
    pub(crate) inner: PublicInner,
}

impl PartialEq for ExternalPublicKey {
    fn eq(&self, other: &Self) -> bool {
        match (&self.inner, &other.inner) {
            (PublicInner::Classical(a), PublicInner::Classical(b)) => a == b,
            (PublicInner::Ed25519(a), PublicInner::Ed25519(b)) => a == b,
            (PublicInner::Ed448(a), PublicInner::Ed448(b)) => a == b,
            (PublicInner::MlDsa(s, a), PublicInner::MlDsa(t, b)) => s == t && a == b,
            _ => false,
        }
    }
}

impl Eq for ExternalPublicKey {}

impl ExternalPublicKey {
    /// An RSA key from a DER PKCS #1 `RSAPublicKey` (RFC 8017 A.1.1; the
    /// `subjectPublicKey` of an `rsaEncryption` or `id-RSASSA-PSS` SPKI).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid DER or a key outside the RSA
    /// rules (modulus below 1024 bits, even modulus, exponent even, below 3
    /// or wider than 32 bits); [`CryptoError::LimitExceeded`] above 8192
    /// bits or [`MAX_CLASSICAL_DER_LEN`].
    pub fn rsa_from_pkcs1_der(der: &[u8]) -> Result<Self> {
        Ok(Self::from_classical(
            ClassicalPublicKey::rsa_from_pkcs1_der_with(der, LEGACY_MIN_RSA_BITS)?,
        ))
    }

    /// An RSA key from its minimal big-endian modulus and exponent.
    ///
    /// # Errors
    ///
    /// As for [`ExternalPublicKey::rsa_from_pkcs1_der`].
    pub fn rsa_from_components(n: &[u8], e: &[u8]) -> Result<Self> {
        Ok(Self::from_classical(
            ClassicalPublicKey::rsa_from_components_with(n, e, LEGACY_MIN_RSA_BITS)?,
        ))
    }

    /// An ECDSA key from a SEC1 point (compressed or uncompressed) on
    /// `curve` ([`ExternalKeyType::EcP256`], [`ExternalKeyType::EcP384`]
    /// or [`ExternalKeyType::EcP521`]).
    ///
    /// This is the entry point for a point received from a peer (an X.509
    /// certificate may carry either form, RFC 5480 section 2.2). A stored
    /// key read with [`ExternalPublicKey::from_spki_der`] must use the
    /// canonical uncompressed form, which is what
    /// [`ExternalPublicKey::to_spki_der`] writes.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a point that is not on the curve or
    /// the identity; [`CryptoError::Unsupported`] for a non-EC key type.
    pub fn ec_from_sec1(curve: ExternalKeyType, point: &[u8]) -> Result<Self> {
        let curve = match curve {
            ExternalKeyType::EcP256 => ClassicalKeyType::EcP256,
            ExternalKeyType::EcP384 => ClassicalKeyType::EcP384,
            ExternalKeyType::EcP521 => ClassicalKeyType::EcP521,
            other => {
                return Err(CryptoError::unsupported(format!(
                    "a SEC1 point for a {other} key"
                )));
            }
        };
        Ok(Self::from_classical(ClassicalPublicKey::from_sec1(
            curve, point,
        )?))
    }

    /// An Ed25519 key from its 32-byte encoding.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a wrong length, a non-canonical
    /// encoding (RFC 8032 §5.1.3) or a point of small order.
    pub fn ed25519(public: &[u8]) -> Result<Self> {
        let key: [u8; 32] = public
            .try_into()
            .map_err(|_| CryptoError::malformed("Ed25519 public key", "must be 32 bytes"))?;
        ed25519_check_public(&key)?;
        Ok(Self {
            inner: PublicInner::Ed25519(key),
        })
    }

    /// An Ed448 key from its 57-byte encoding (RFC 8032 §5.2.5).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a wrong length or an encoding that
    /// does not decode to a curve point.
    pub fn ed448(public: &[u8]) -> Result<Self> {
        let key: [u8; ED448_PUBLIC_KEY_LEN] = public
            .try_into()
            .map_err(|_| CryptoError::malformed("Ed448 public key", "must be 57 bytes"))?;
        oxicrypto_sig::Ed448VerifyingKey::from_bytes(&key)
            .map_err(|_| CryptoError::malformed("Ed448 public key", "not a curve point"))?;
        Ok(Self {
            inner: PublicInner::Ed448(Box::new(key)),
        })
    }

    /// An ML-DSA key from its FIPS 204 encoding.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a wrong length.
    pub fn ml_dsa(set: MlDsaParameterSet, public: &[u8]) -> Result<Self> {
        mldsa::check_public(set, public)?;
        Ok(Self {
            inner: PublicInner::MlDsa(set, public.to_vec()),
        })
    }

    /// A key of [`crate::classical`] (RSA, P-256, P-384, P-521).
    #[must_use]
    pub fn from_classical(key: ClassicalPublicKey) -> Self {
        Self {
            inner: PublicInner::Classical(key),
        }
    }

    /// Parses a complete DER `SubjectPublicKeyInfo` strictly: the input
    /// must be the canonical encoding (EC points uncompressed,
    /// `rsaEncryption` parameters NULL, EdDSA and ML-DSA parameters
    /// absent). RSA keys from 1024 bits are accepted here; the policy
    /// minimum applies at verification.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid or non-canonical DER or an
    /// invalid key; [`CryptoError::Unsupported`] for another algorithm;
    /// [`CryptoError::LimitExceeded`] above [`MAX_CLASSICAL_DER_LEN`].
    pub fn from_spki_der(der: &[u8]) -> Result<Self> {
        use spki::der::{Decode as _, Encode as _};
        if der.len() > MAX_CLASSICAL_DER_LEN {
            return Err(CryptoError::limit("SPKI DER too long"));
        }
        let info = spki::SubjectPublicKeyInfoRef::from_der(der)
            .map_err(|_| CryptoError::malformed("SPKI", "not a DER SubjectPublicKeyInfo"))?;
        let canonical = info
            .to_der()
            .map_err(|_| CryptoError::malformed("SPKI", "not encodable"))?;
        if canonical != der {
            return Err(CryptoError::malformed(
                "SPKI",
                "not the canonical DER encoding",
            ));
        }
        let oid = info.algorithm.oid.as_bytes();
        let raw = || {
            if info.algorithm.parameters.is_some() {
                return Err(CryptoError::malformed(
                    "SPKI",
                    "EdDSA and ML-DSA keys take no parameters",
                ));
            }
            info.subject_public_key.as_bytes().ok_or_else(|| {
                CryptoError::malformed("SPKI", "public key BIT STRING with unused bits")
            })
        };
        match oid {
            super::oids::ED25519 => Self::ed25519(raw()?),
            super::oids::ED448 => Self::ed448(raw()?),
            super::oids::ML_DSA_44 => Self::ml_dsa(MlDsaParameterSet::MlDsa44, raw()?),
            super::oids::ML_DSA_65 => Self::ml_dsa(MlDsaParameterSet::MlDsa65, raw()?),
            super::oids::ML_DSA_87 => Self::ml_dsa(MlDsaParameterSet::MlDsa87, raw()?),
            _ => Ok(Self::from_classical(
                ClassicalPublicKey::from_spki_der_with(der, LEGACY_MIN_RSA_BITS)?,
            )),
        }
    }

    /// The canonical DER `SubjectPublicKeyInfo` (EC points uncompressed).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] if the encoder fails.
    pub fn to_spki_der(&self) -> Result<Vec<u8>> {
        match &self.inner {
            PublicInner::Classical(k) => Ok(k.to_spki_der().to_vec()),
            PublicInner::Ed25519(k) => super::oids::spki(super::oids::ED25519, k),
            PublicInner::Ed448(k) => super::oids::spki(super::oids::ED448, k.as_slice()),
            PublicInner::MlDsa(set, k) => super::oids::spki(super::oids::ml_dsa(*set), k),
        }
    }

    /// The key type.
    #[must_use]
    pub fn key_type(&self) -> ExternalKeyType {
        match &self.inner {
            PublicInner::Classical(k) => match k.key_type() {
                ClassicalKeyType::EcP256 => ExternalKeyType::EcP256,
                ClassicalKeyType::EcP384 => ExternalKeyType::EcP384,
                ClassicalKeyType::EcP521 => ExternalKeyType::EcP521,
                _ => ExternalKeyType::Rsa,
            },
            PublicInner::Ed25519(_) => ExternalKeyType::Ed25519,
            PublicInner::Ed448(_) => ExternalKeyType::Ed448,
            PublicInner::MlDsa(set, _) => ExternalKeyType::MlDsa(*set),
        }
    }

    /// The modulus size of an RSA key in bits.
    #[must_use]
    pub fn rsa_bits(&self) -> Option<usize> {
        match &self.inner {
            PublicInner::Classical(k) => k.rsa_bits(),
            _ => None,
        }
    }

    /// The DER PKCS #1 `RSAPublicKey` of an RSA key.
    #[must_use]
    pub fn rsa_pkcs1_der(&self) -> Option<Vec<u8>> {
        match &self.inner {
            PublicInner::Classical(k) => k.rsa_pkcs1_der(),
            _ => None,
        }
    }

    /// The SEC1 point of an EC key.
    #[must_use]
    pub fn ec_point(&self, compressed: bool) -> Option<Vec<u8>> {
        match &self.inner {
            PublicInner::Classical(k) => k.ec_point(compressed),
            _ => None,
        }
    }

    /// The raw key of an EdDSA or ML-DSA key (`None` for RSA and ECDSA).
    #[must_use]
    pub fn raw_bytes(&self) -> Option<&[u8]> {
        match &self.inner {
            PublicInner::Ed25519(k) => Some(k),
            PublicInner::Ed448(k) => Some(k.as_slice()),
            PublicInner::MlDsa(_, k) => Some(k),
            PublicInner::Classical(_) => None,
        }
    }

    /// The [`crate::classical`] key of an RSA or ECDSA key.
    #[must_use]
    pub fn as_classical(&self) -> Option<&ClassicalPublicKey> {
        match &self.inner {
            PublicInner::Classical(k) => Some(k),
            _ => None,
        }
    }

    /// Verifies `signature` over `message` under `scheme`. RSA and ECDSA
    /// hash the message with the scheme's digest; EdDSA and ML-DSA take it
    /// whole.
    ///
    /// ECDSA signatures are malleable (`(r, n − s)` verifies too; see
    /// [`crate::classical`]): never use signature bytes as an identifier.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the signature does not
    /// verify or does not match the key type;
    /// [`CryptoError::KeyUnusable`] for an RSA key below the policy's
    /// minimum; [`CryptoError::Unsupported`] for a SHA-1 scheme outside
    /// [`ExternalKeyPolicy::legacy`].
    pub fn verify(
        &self,
        policy: &ExternalKeyPolicy,
        scheme: &ExternalScheme,
        message: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        match scheme.hash() {
            Some(hash) => self.verify_digest(policy, scheme, &hash.digest(message), signature),
            None => {
                policy.check_scheme(scheme)?;
                self.verify_whole(scheme, message, signature)
            }
        }
    }

    /// Verifies an RSA or ECDSA signature over a caller-computed digest
    /// (the raw interface of an HSM or cloud KMS).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a digest of the wrong length;
    /// [`CryptoError::Unsupported`] for EdDSA and ML-DSA schemes (they sign
    /// the message itself); otherwise as for [`ExternalPublicKey::verify`].
    pub fn verify_digest(
        &self,
        policy: &ExternalKeyPolicy,
        scheme: &ExternalScheme,
        digest: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        policy.check_scheme(scheme)?;
        let mismatch = || CryptoError::verification("signature scheme does not match the key");
        let PublicInner::Classical(key) = &self.inner else {
            return match scheme.hash() {
                Some(_) => Err(mismatch()),
                None => Err(CryptoError::unsupported(format!("{scheme} over a digest"))),
            };
        };
        if let Some(bits) = key.rsa_bits() {
            policy.check_rsa_bits(bits)?;
        }
        match &scheme.kind {
            SchemeKind::RsaPkcs1v15(hash) => {
                if key.key_type() != ClassicalKeyType::Rsa {
                    return Err(mismatch());
                }
                key.verify_rsa_pkcs1v15_prehash(*hash, digest, signature)
            }
            SchemeKind::RsaPss { hash, salt_len } => {
                if key.key_type() != ClassicalKeyType::Rsa {
                    return Err(mismatch());
                }
                key.verify_rsa_pss_prehash(*hash, *salt_len, digest, signature)
            }
            SchemeKind::Ecdsa { hash, encoding } => {
                let curve = key.key_type();
                if !curve.is_ec() {
                    return Err(mismatch());
                }
                if digest.len() != hash.len() {
                    return Err(CryptoError::malformed(
                        "digest",
                        "wrong length for the hash",
                    ));
                }
                let fixed = match encoding {
                    EcdsaEncoding::Fixed => signature.to_vec(),
                    EcdsaEncoding::Der => ecdsa_der_strict(curve, signature)?,
                };
                key.verify_ecdsa_prehash(digest, &fixed)
            }
            _ => Err(CryptoError::unsupported(format!("{scheme} over a digest"))),
        }
    }

    fn verify_whole(
        &self,
        scheme: &ExternalScheme,
        message: &[u8],
        signature: &[u8],
    ) -> Result<()> {
        let mismatch = || CryptoError::verification("signature scheme does not match the key");
        match (&scheme.kind, &self.inner) {
            (SchemeKind::Ed25519, PublicInner::Ed25519(key)) => {
                if signature.len() != ED25519_SIGNATURE_LEN {
                    return Err(CryptoError::verification("Ed25519 signature"));
                }
                ed25519_verify(key, message, signature)
            }
            (SchemeKind::Ed448, PublicInner::Ed448(key)) => {
                if signature.len() != ED448_SIGNATURE_LEN {
                    return Err(CryptoError::verification("Ed448 signature"));
                }
                oxicrypto_sig::Ed448VerifyingKey::from_bytes(key.as_slice())
                    .map_err(|_| CryptoError::malformed("Ed448 public key", "not a curve point"))?
                    .verify(message, signature)
                    .map_err(|_| CryptoError::verification("Ed448 signature"))
            }
            (SchemeKind::MlDsa { set, context }, PublicInner::MlDsa(key_set, key)) => {
                if set != key_set {
                    return Err(mismatch());
                }
                check_raw_context(context)?;
                mldsa::verify(*set, key, message, context, signature)
            }
            _ => Err(mismatch()),
        }
    }

    /// The FIPS 204 message representative μ of `message` under the raw
    /// `context` for this ML-DSA key, for a service that signs μ (AWS KMS
    /// `EXTERNAL_MU`). The result signed by the key verifies with
    /// [`ExternalScheme::ml_dsa`] and the same context.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for a non-ML-DSA key;
    /// [`CryptoError::Malformed`] for a context over 255 bytes or one that
    /// starts with [`super::RESERVED_CONTEXT_PREFIX`] (use
    /// [`crate::sign::PublicKey::framed_ml_dsa_mu`] for the crate's own
    /// signatures).
    pub fn ml_dsa_external_mu(&self, context: &[u8], message: &[u8]) -> Result<MlDsaMu> {
        let PublicInner::MlDsa(_, key) = &self.inner else {
            return Err(CryptoError::unsupported("mu of a non-ML-DSA key"));
        };
        check_raw_context(context)?;
        mldsa::mu(key, context, message)
    }

    /// Verifies an ML-DSA signature over a precomputed μ.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when it does not verify or the
    /// key is not ML-DSA.
    pub fn verify_ml_dsa_mu(&self, mu: &MlDsaMu, signature: &[u8]) -> Result<()> {
        let PublicInner::MlDsa(set, key) = &self.inner else {
            return Err(CryptoError::verification(
                "signature scheme does not match the key",
            ));
        };
        mldsa::verify_mu(*set, key, mu, signature)
    }
}

/// The fixed `r ‖ s` of a DER ECDSA signature that must be the canonical
/// encoding.
fn ecdsa_der_strict(curve: ClassicalKeyType, der: &[u8]) -> Result<Vec<u8>> {
    let (fixed, canonical) =
        ec_der_to_fixed(curve, der).ok_or_else(|| CryptoError::verification("ECDSA signature"))?;
    if canonical != der {
        return Err(CryptoError::verification(
            "ECDSA signature is not the canonical DER encoding",
        ));
    }
    Ok(fixed)
}

impl fmt::Debug for ExternalPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.rsa_bits() {
            Some(bits) => write!(f, "ExternalPublicKey(RSA-{bits})"),
            None => write!(f, "ExternalPublicKey({})", self.key_type()),
        }
    }
}
