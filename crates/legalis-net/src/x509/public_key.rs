//! `SubjectPublicKeyInfo`: the key algorithms this crate understands, and
//! signature verification with them through `legalis_crypto::external`.

use std::fmt;

use legalis_crypto::external::{ExternalKeyType, ExternalPublicKey, MlDsaParameterSet};

use crate::asn1::{Asn1Error, Oid, Reader, Rules, Tag};

use super::algorithm::{
    AlgorithmPolicy, ParsedSignatureAlgorithm, SignatureAlgorithm, parse_pss_parameters,
};
use super::digest::DigestAlgorithm;
use super::error::X509Error;
use super::oids;

/// Largest RSA modulus accepted, in bits (bounds the verification work).
use super::algorithm::MAX_RSA_BITS;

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
    ///
    /// The algorithm and key checks of the policy come first (so that the
    /// refusals keep their [`X509Error`] kinds), then the key is handed to
    /// `legalis_crypto::external`, which applies the workspace's single
    /// key-acceptance policy and verifies.
    pub(crate) fn verify(
        &self,
        algorithm: ParsedSignatureAlgorithm,
        message: &[u8],
        signature: &[u8],
        policy: &AlgorithmPolicy,
    ) -> Result<(), X509Error> {
        policy.check_signature(algorithm.algorithm)?;
        self.check_key_policy(policy)?;
        let mismatch = || X509Error::KeyMismatch {
            reason: format!(
                "a {} key cannot verify {}",
                self.algorithm, algorithm.algorithm
            ),
        };
        let bad_key =
            |_| X509Error::malformed("public key", format!("unusable {}", self.algorithm));
        use SignatureAlgorithm as S;
        let key = match (algorithm.algorithm, &self.algorithm) {
            (
                S::RsaPkcs1Sha256 | S::RsaPkcs1Sha384 | S::RsaPkcs1Sha512 | S::LegacyRsaPkcs1Sha1,
                PublicKeyAlgorithm::Rsa { .. },
            )
            | (
                S::RsaPssSha256 | S::RsaPssSha384 | S::RsaPssSha512,
                PublicKeyAlgorithm::Rsa { .. } | PublicKeyAlgorithm::RsaPss { .. },
            ) => {
                if algorithm.algorithm.is_rsa_pss() {
                    self.check_pss_restriction(algorithm)?;
                }
                ExternalPublicKey::rsa_from_pkcs1_der(&self.key).map_err(bad_key)?
            }
            (
                S::EcdsaSha256 | S::EcdsaSha384 | S::EcdsaSha512 | S::LegacyEcdsaSha1,
                PublicKeyAlgorithm::Ec(curve),
            ) => {
                let curve = match curve {
                    EcCurve::P256 => ExternalKeyType::EcP256,
                    EcCurve::P384 => ExternalKeyType::EcP384,
                    EcCurve::P521 => ExternalKeyType::EcP521,
                };
                ExternalPublicKey::ec_from_sec1(curve, &self.key).map_err(bad_key)?
            }
            (S::Ed25519, PublicKeyAlgorithm::Ed25519) => {
                ExternalPublicKey::ed25519(&self.key).map_err(bad_key)?
            }
            (S::Ed448, PublicKeyAlgorithm::Ed448) => {
                ExternalPublicKey::ed448(&self.key).map_err(bad_key)?
            }
            // RFC 9881 section 3: pure ML-DSA with the empty context.
            (S::MlDsa44, PublicKeyAlgorithm::MlDsa44) => {
                ExternalPublicKey::ml_dsa(MlDsaParameterSet::MlDsa44, &self.key).map_err(bad_key)?
            }
            (S::MlDsa65, PublicKeyAlgorithm::MlDsa65) => {
                ExternalPublicKey::ml_dsa(MlDsaParameterSet::MlDsa65, &self.key).map_err(bad_key)?
            }
            (S::MlDsa87, PublicKeyAlgorithm::MlDsa87) => {
                ExternalPublicKey::ml_dsa(MlDsaParameterSet::MlDsa87, &self.key).map_err(bad_key)?
            }
            _ => return Err(mismatch()),
        };
        let scheme = algorithm.external_scheme()?;
        key.verify(policy.key_policy(), &scheme, message, signature)
            .map_err(|_| X509Error::SignatureInvalid)
    }

    /// An RSASSA-PSS key (RFC 4055 section 1.2) restricts the hash and the
    /// smallest salt of the signatures it verifies.
    fn check_pss_restriction(&self, algorithm: ParsedSignatureAlgorithm) -> Result<(), X509Error> {
        let digest = algorithm
            .algorithm
            .digest()
            .unwrap_or(DigestAlgorithm::Sha256);
        let salt = algorithm.pss_salt.unwrap_or(digest.output_len());
        if let Some((key_digest, min_salt)) = self.pss_restriction
            && (key_digest != digest || salt < min_salt)
        {
            return Err(X509Error::KeyMismatch {
                reason: "the RSASSA-PSS parameters differ from the key's restriction".to_string(),
            });
        }
        Ok(())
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
