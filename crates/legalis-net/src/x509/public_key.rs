//! `SubjectPublicKeyInfo`: the key algorithms this crate understands, and
//! signature verification with them (`oxicrypto-sig`, `oxicrypto-pq`, and
//! `rsa` for RSASSA-PSS and legacy SHA-1).

use std::fmt;

use oxicrypto_core::Verifier as _;

use crate::asn1::{Asn1Error, Oid, Reader, Rules, Tag};

use super::algorithm::{
    AlgorithmPolicy, ParsedSignatureAlgorithm, SignatureAlgorithm, parse_pss_parameters,
};
use super::digest::DigestAlgorithm;
use super::error::X509Error;
use super::oids;

/// Largest RSA modulus accepted, in bits (bounds the verification work).
const MAX_RSA_BITS: usize = 8192;

/// A named elliptic curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EcCurve {
    /// NIST P-256 (`prime256v1`).
    P256,
    /// NIST P-384 (`secp384r1`).
    P384,
    /// NIST P-521 (`secp521r1`).
    P521,
}

/// The algorithm and size of a public key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PublicKeyAlgorithm {
    /// RSA (`rsaEncryption`), with the modulus size in bits.
    Rsa {
        /// Modulus size.
        bits: usize,
    },
    /// RSA restricted to RSASSA-PSS (`id-RSASSA-PSS`), with the modulus
    /// size in bits.
    RsaPss {
        /// Modulus size.
        bits: usize,
    },
    /// An elliptic-curve key on a named curve.
    Ec(EcCurve),
    /// Ed25519.
    Ed25519,
    /// Ed448.
    Ed448,
    /// ML-DSA-44 (RFC 9881).
    MlDsa44,
    /// ML-DSA-65 (RFC 9881).
    MlDsa65,
    /// ML-DSA-87 (RFC 9881).
    MlDsa87,
    /// Any other key algorithm (dotted OID); such keys cannot verify.
    Other(String),
}

impl fmt::Display for PublicKeyAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rsa { bits } => write!(f, "RSA-{bits}"),
            Self::RsaPss { bits } => write!(f, "RSASSA-PSS-{bits}"),
            Self::Ec(EcCurve::P256) => f.write_str("ECDSA P-256"),
            Self::Ec(EcCurve::P384) => f.write_str("ECDSA P-384"),
            Self::Ec(EcCurve::P521) => f.write_str("ECDSA P-521"),
            Self::Ed25519 => f.write_str("Ed25519"),
            Self::Ed448 => f.write_str("Ed448"),
            Self::MlDsa44 => f.write_str("ML-DSA-44"),
            Self::MlDsa65 => f.write_str("ML-DSA-65"),
            Self::MlDsa87 => f.write_str("ML-DSA-87"),
            Self::Other(oid) => write!(f, "unknown key algorithm {oid}"),
        }
    }
}

/// A `SubjectPublicKeyInfo`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SubjectPublicKeyInfo {
    der: Vec<u8>,
    algorithm: PublicKeyAlgorithm,
    /// The `subjectPublicKey` bits (no unused-bits octet).
    key: Vec<u8>,
    /// RSASSA-PSS key restriction: hash and minimum salt.
    pss_restriction: Option<(DigestAlgorithm, usize)>,
}

impl fmt::Debug for SubjectPublicKeyInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SubjectPublicKeyInfo({})", self.algorithm)
    }
}

impl SubjectPublicKeyInfo {
    /// Read one `SubjectPublicKeyInfo` from `r`.
    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Asn1Error> {
        let tlv = r.expect(Tag::SEQUENCE, "subjectPublicKeyInfo")?;
        let mut spki = r.enter(&tlv)?;
        let mut algorithm = spki.sequence("algorithm")?;
        let oid = algorithm.oid("public key algorithm")?;
        let parameters = if algorithm.is_empty() {
            None
        } else {
            Some(algorithm.read_tlv()?)
        };
        algorithm.finish("algorithm")?;
        let bits = spki.primitive(Tag::BIT_STRING, "subjectPublicKey")?;
        spki.finish("subjectPublicKeyInfo")?;
        let key = match bits.split_first() {
            Some((0, key)) => key.to_vec(),
            _ => return Err(spki.error("public key BIT STRING with unused bits")),
        };
        let mut pss_restriction = None;
        let kind = match oid {
            o if o == oids::RSA_ENCRYPTION => {
                if parameters.is_some_and(|p| p.tag != Tag::NULL || !p.content.is_empty()) {
                    return Err(spki.error("rsaEncryption parameters are not NULL"));
                }
                PublicKeyAlgorithm::Rsa {
                    bits: rsa_modulus_bits(&key).map_err(|e| spki.error(e))?,
                }
            }
            o if o == oids::RSASSA_PSS => {
                if let Some(p) = parameters {
                    pss_restriction = Some(
                        parse_pss_parameters(p.raw)
                            .map_err(|e| spki.error(format!("RSASSA-PSS key: {e}")))?,
                    );
                }
                PublicKeyAlgorithm::RsaPss {
                    bits: rsa_modulus_bits(&key).map_err(|e| spki.error(e))?,
                }
            }
            o if o == oids::EC_PUBLIC_KEY => {
                let curve = parameters
                    .filter(|p| p.tag == Tag::OID)
                    .map(|p| p.content)
                    .ok_or_else(|| spki.error("EC public key without a named curve"))?;
                match curve {
                    c if c == oids::CURVE_P256 => PublicKeyAlgorithm::Ec(EcCurve::P256),
                    c if c == oids::CURVE_P384 => PublicKeyAlgorithm::Ec(EcCurve::P384),
                    c if c == oids::CURVE_P521 => PublicKeyAlgorithm::Ec(EcCurve::P521),
                    other => PublicKeyAlgorithm::Other(format!(
                        "id-ecPublicKey on curve {}",
                        Oid::from_content(other)
                    )),
                }
            }
            o if o == oids::ED25519 || o == oids::ED448 => {
                if parameters.is_some() {
                    return Err(spki.error("EdDSA key with parameters"));
                }
                let (kind, len) = if o == oids::ED25519 {
                    (PublicKeyAlgorithm::Ed25519, 32)
                } else {
                    (PublicKeyAlgorithm::Ed448, 57)
                };
                if key.len() != len {
                    return Err(spki.error("EdDSA public key of the wrong length"));
                }
                kind
            }
            o if o == oids::ML_DSA_44 || o == oids::ML_DSA_65 || o == oids::ML_DSA_87 => {
                // RFC 9881 section 2: parameters MUST be absent.
                if parameters.is_some() {
                    return Err(spki.error("ML-DSA key with parameters"));
                }
                let (kind, len) = match o {
                    o if o == oids::ML_DSA_44 => (PublicKeyAlgorithm::MlDsa44, 1312),
                    o if o == oids::ML_DSA_65 => (PublicKeyAlgorithm::MlDsa65, 1952),
                    _ => (PublicKeyAlgorithm::MlDsa87, 2592),
                };
                if key.len() != len {
                    return Err(spki.error("ML-DSA public key of the wrong length"));
                }
                kind
            }
            other => PublicKeyAlgorithm::Other(Oid::from_content(other).to_string()),
        };
        Ok(Self {
            der: tlv.raw.to_vec(),
            algorithm: kind,
            key,
            pss_restriction,
        })
    }

    /// Parse a DER `SubjectPublicKeyInfo`.
    ///
    /// # Errors
    ///
    /// [`X509Error::Malformed`] (inside [`crate::NetError::X509`]).
    pub fn from_der(der: &[u8]) -> Result<Self, crate::NetError> {
        let mut r = Reader::new(der, Rules::Der);
        let spki = Self::read(&mut r)
            .and_then(|s| r.finish("subjectPublicKeyInfo").map(|()| s))
            .map_err(|e| X509Error::malformed("public key", e.to_string()))?;
        Ok(spki)
    }

    /// The DER encoding.
    pub fn as_der(&self) -> &[u8] {
        &self.der
    }

    /// The key algorithm and size.
    pub fn algorithm(&self) -> &PublicKeyAlgorithm {
        &self.algorithm
    }

    /// The `subjectPublicKey` bits: the PKCS #1 `RSAPublicKey`, the SEC1
    /// point, or the raw EdDSA / ML-DSA public key.
    pub fn key_bytes(&self) -> &[u8] {
        &self.key
    }

    /// Verify `signature` over `message` with this key under `policy`.
    pub(crate) fn verify(
        &self,
        algorithm: ParsedSignatureAlgorithm,
        message: &[u8],
        signature: &[u8],
        policy: &AlgorithmPolicy,
    ) -> Result<(), X509Error> {
        policy.check_signature(algorithm.algorithm)?;
        self.check_key_policy(policy)?;
        let invalid = |_| X509Error::SignatureInvalid;
        let mismatch = || X509Error::KeyMismatch {
            reason: format!(
                "a {} key cannot verify {}",
                self.algorithm, algorithm.algorithm
            ),
        };
        let bad_key =
            |_| X509Error::malformed("public key", format!("unusable {}", self.algorithm));
        use SignatureAlgorithm as S;
        match algorithm.algorithm {
            S::RsaPkcs1Sha256 | S::RsaPkcs1Sha384 | S::RsaPkcs1Sha512 => {
                if !matches!(self.algorithm, PublicKeyAlgorithm::Rsa { .. }) {
                    return Err(mismatch());
                }
                match algorithm.algorithm {
                    S::RsaPkcs1Sha256 => {
                        oxicrypto_sig::RsaPkcs1v15Sha256Verifier::from_spki_der(&self.der)
                            .map_err(bad_key)?
                            .verify(message, signature)
                            .map_err(invalid)
                    }
                    S::RsaPkcs1Sha384 => {
                        oxicrypto_sig::RsaPkcs1v15Sha384Verifier::from_spki_der(&self.der)
                            .map_err(bad_key)?
                            .verify(message, signature)
                            .map_err(invalid)
                    }
                    _ => oxicrypto_sig::RsaPkcs1v15Sha512Verifier::from_spki_der(&self.der)
                        .map_err(bad_key)?
                        .verify(message, signature)
                        .map_err(invalid),
                }
            }
            S::LegacyRsaPkcs1Sha1 => {
                if !matches!(self.algorithm, PublicKeyAlgorithm::Rsa { .. }) {
                    return Err(mismatch());
                }
                use rsa::signature::Verifier as _;
                let key = self.rsa_key()?;
                let sig = rsa::pkcs1v15::Signature::try_from(signature)
                    .map_err(|_| X509Error::SignatureInvalid)?;
                rsa::pkcs1v15::VerifyingKey::<sha1::Sha1>::new(key)
                    .verify(message, &sig)
                    .map_err(|_| X509Error::SignatureInvalid)
            }
            S::RsaPssSha256 | S::RsaPssSha384 | S::RsaPssSha512 => {
                if !matches!(
                    self.algorithm,
                    PublicKeyAlgorithm::Rsa { .. } | PublicKeyAlgorithm::RsaPss { .. }
                ) {
                    return Err(mismatch());
                }
                let digest = algorithm
                    .algorithm
                    .digest()
                    .unwrap_or(DigestAlgorithm::Sha256);
                let salt = algorithm.pss_salt.unwrap_or(digest.output_len());
                if let Some((key_digest, min_salt)) = self.pss_restriction
                    && (key_digest != digest || salt < min_salt)
                {
                    return Err(X509Error::KeyMismatch {
                        reason: "the RSASSA-PSS parameters differ from the key's restriction"
                            .to_string(),
                    });
                }
                use rsa::signature::Verifier as _;
                let key = self.rsa_key()?;
                let sig = rsa::pss::Signature::try_from(signature)
                    .map_err(|_| X509Error::SignatureInvalid)?;
                let result = match digest {
                    DigestAlgorithm::Sha384 => {
                        rsa::pss::VerifyingKey::<rsa::sha2::Sha384>::new_with_salt_len(key, salt)
                            .verify(message, &sig)
                    }
                    DigestAlgorithm::Sha512 => {
                        rsa::pss::VerifyingKey::<rsa::sha2::Sha512>::new_with_salt_len(key, salt)
                            .verify(message, &sig)
                    }
                    _ => rsa::pss::VerifyingKey::<rsa::sha2::Sha256>::new_with_salt_len(key, salt)
                        .verify(message, &sig),
                };
                result.map_err(|_| X509Error::SignatureInvalid)
            }
            S::EcdsaSha256 | S::EcdsaSha384 | S::EcdsaSha512 | S::LegacyEcdsaSha1 => {
                let PublicKeyAlgorithm::Ec(curve) = self.algorithm else {
                    return Err(mismatch());
                };
                let digest = algorithm
                    .algorithm
                    .digest()
                    .unwrap_or(DigestAlgorithm::Sha256);
                let prehash = digest
                    .digest(message)
                    .map_err(|_| X509Error::SignatureInvalid)?;
                match curve {
                    EcCurve::P256 => oxicrypto_sig::EcdsaP256Verifier::from_sec1_bytes(&self.key)
                        .map_err(bad_key)?
                        .verify_prehash(&prehash, signature)
                        .map_err(invalid),
                    EcCurve::P384 => oxicrypto_sig::EcdsaP384Verifier::from_sec1_bytes(&self.key)
                        .map_err(bad_key)?
                        .verify_prehash(&prehash, signature)
                        .map_err(invalid),
                    EcCurve::P521 => oxicrypto_sig::EcdsaP521Verifier::from_sec1_bytes(&self.key)
                        .map_err(bad_key)?
                        .verify_prehash(&prehash, signature)
                        .map_err(invalid),
                }
            }
            S::Ed25519 => {
                if self.algorithm != PublicKeyAlgorithm::Ed25519 {
                    return Err(mismatch());
                }
                oxicrypto_sig::Ed25519Verifier
                    .verify(&self.key, message, signature)
                    .map_err(invalid)
            }
            S::Ed448 => {
                if self.algorithm != PublicKeyAlgorithm::Ed448 {
                    return Err(mismatch());
                }
                oxicrypto_sig::Ed448VerifyingKey::from_bytes(&self.key)
                    .map_err(bad_key)?
                    .verify(message, signature)
                    .map_err(invalid)
            }
            S::MlDsa44 | S::MlDsa65 | S::MlDsa87 => {
                // RFC 9881 section 3: pure ML-DSA with the empty context.
                let result = match (algorithm.algorithm, &self.algorithm) {
                    (S::MlDsa44, PublicKeyAlgorithm::MlDsa44) => {
                        oxicrypto_pq::mldsa::mldsa44_verify_ctx(&self.key, message, b"", signature)
                    }
                    (S::MlDsa65, PublicKeyAlgorithm::MlDsa65) => {
                        oxicrypto_pq::mldsa::mldsa65_verify_ctx(&self.key, message, b"", signature)
                    }
                    (S::MlDsa87, PublicKeyAlgorithm::MlDsa87) => {
                        oxicrypto_pq::mldsa::mldsa87_verify_ctx(&self.key, message, b"", signature)
                    }
                    _ => return Err(mismatch()),
                };
                result.map_err(invalid)
            }
        }
    }

    /// Check the key itself against the policy (RSA size).
    pub(crate) fn check_key_policy(&self, policy: &AlgorithmPolicy) -> Result<(), X509Error> {
        match &self.algorithm {
            PublicKeyAlgorithm::Rsa { bits } | PublicKeyAlgorithm::RsaPss { bits } => {
                policy.check_rsa_bits(*bits)
            }
            PublicKeyAlgorithm::Other(oid) => Err(X509Error::UnsupportedAlgorithm {
                what: "public key",
                oid: oid.clone(),
            }),
            _ => Ok(()),
        }
    }

    fn rsa_key(&self) -> Result<rsa::PublicKey, X509Error> {
        use rsa::pkcs1::DecodeRsaPublicKey as _;
        rsa::PublicKey::from_pkcs1_der(&self.key)
            .map_err(|_| X509Error::malformed("public key", "unusable RSA public key"))
    }
}

/// The modulus size of a PKCS #1 `RSAPublicKey`.
fn rsa_modulus_bits(key: &[u8]) -> Result<usize, &'static str> {
    let mut outer = Reader::new(key, Rules::Der);
    let mut parse = || -> Result<usize, Asn1Error> {
        let mut seq = outer.sequence("RSAPublicKey")?;
        let modulus = seq.integer_bytes(Tag::INTEGER, "modulus")?;
        let exponent = seq.integer_bytes(Tag::INTEGER, "publicExponent")?;
        seq.finish("RSAPublicKey")?;
        let magnitude = crate::asn1::unsigned_magnitude(modulus)
            .ok_or_else(|| seq.error("negative modulus"))?;
        if crate::asn1::unsigned_magnitude(exponent).is_none_or(<[u8]>::is_empty) {
            return Err(seq.error("invalid exponent"));
        }
        let bits = match magnitude.first() {
            Some(&top) => magnitude.len() * 8 - top.leading_zeros() as usize,
            None => 0,
        };
        Ok(bits)
    };
    let bits = parse().map_err(|_| "malformed RSA public key")?;
    outer
        .finish("RSAPublicKey")
        .map_err(|_| "malformed RSA public key")?;
    if bits == 0 || bits > MAX_RSA_BITS {
        return Err("RSA modulus size out of range");
    }
    Ok(bits)
}
