//! Signature algorithms, their `AlgorithmIdentifier` encodings, and the
//! algorithm policy that decides which of them are acceptable.

use std::fmt;

use legalis_crypto::external::{
    EcdsaEncoding, ExternalDigest, ExternalKeyPolicy, ExternalScheme, MlDsaParameterSet,
};

use crate::asn1::{Asn1Error, Reader, Rules, Tag, Writer};
use crate::error::NetError;
use crate::tsa::HashAlgorithm;

use super::digest::DigestAlgorithm;
use super::error::X509Error;
use super::oids;

/// A signature algorithm on certificates, CRLs and signed data.
///
/// Classical and post-quantum algorithms are both supported. The
/// `Legacy*` variants exist only so that old signatures can be checked
/// under [`AlgorithmPolicy::legacy_allow_sha1`]; they are refused by the
/// default policy and are never used to create signatures.
///
/// ```
/// use legalis_net::x509::SignatureAlgorithm;
///
/// assert!(SignatureAlgorithm::MlDsa65.is_post_quantum());
/// assert_eq!(SignatureAlgorithm::MlDsa87.oid(), "2.16.840.1.101.3.4.3.19");
/// assert!(SignatureAlgorithm::LegacyRsaPkcs1Sha1.is_legacy());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SignatureAlgorithm {
    /// RSASSA-PKCS1-v1_5 with SHA-256 (`sha256WithRSAEncryption`).
    RsaPkcs1Sha256,
    /// RSASSA-PKCS1-v1_5 with SHA-384.
    RsaPkcs1Sha384,
    /// RSASSA-PKCS1-v1_5 with SHA-512.
    RsaPkcs1Sha512,
    /// RSASSA-PSS with SHA-256, MGF1-SHA-256 and a 32-byte salt when
    /// signing (RFC 4055). Verification accepts any salt length the
    /// parameters state.
    RsaPssSha256,
    /// RSASSA-PSS with SHA-384, MGF1-SHA-384, 48-byte salt when signing.
    RsaPssSha384,
    /// RSASSA-PSS with SHA-512, MGF1-SHA-512, 64-byte salt when signing.
    RsaPssSha512,
    /// ECDSA with SHA-256 (any supported curve).
    EcdsaSha256,
    /// ECDSA with SHA-384.
    EcdsaSha384,
    /// ECDSA with SHA-512.
    EcdsaSha512,
    /// Ed25519 (RFC 8410, pure).
    Ed25519,
    /// Ed448 (RFC 8410, pure). Verification only.
    Ed448,
    /// ML-DSA-44, FIPS 204 pure mode with the empty context (RFC 9881).
    /// Post-quantum.
    MlDsa44,
    /// ML-DSA-65 (RFC 9881). Post-quantum.
    MlDsa65,
    /// ML-DSA-87 (RFC 9881). Post-quantum.
    MlDsa87,
    /// RSASSA-PKCS1-v1_5 with SHA-1. Legacy: accepted only under
    /// [`AlgorithmPolicy::legacy_allow_sha1`], never created.
    LegacyRsaPkcs1Sha1,
    /// ECDSA with SHA-1. Legacy: accepted only under
    /// [`AlgorithmPolicy::legacy_allow_sha1`], never created.
    LegacyEcdsaSha1,
}

impl SignatureAlgorithm {
    /// The dotted OID of the algorithm identifier.
    pub fn oid(self) -> &'static str {
        match self {
            Self::RsaPkcs1Sha256 => "1.2.840.113549.1.1.11",
            Self::RsaPkcs1Sha384 => "1.2.840.113549.1.1.12",
            Self::RsaPkcs1Sha512 => "1.2.840.113549.1.1.13",
            Self::RsaPssSha256 | Self::RsaPssSha384 | Self::RsaPssSha512 => "1.2.840.113549.1.1.10",
            Self::EcdsaSha256 => "1.2.840.10045.4.3.2",
            Self::EcdsaSha384 => "1.2.840.10045.4.3.3",
            Self::EcdsaSha512 => "1.2.840.10045.4.3.4",
            Self::Ed25519 => "1.3.101.112",
            Self::Ed448 => "1.3.101.113",
            Self::MlDsa44 => "2.16.840.1.101.3.4.3.17",
            Self::MlDsa65 => "2.16.840.1.101.3.4.3.18",
            Self::MlDsa87 => "2.16.840.1.101.3.4.3.19",
            Self::LegacyRsaPkcs1Sha1 => "1.2.840.113549.1.1.5",
            Self::LegacyEcdsaSha1 => "1.2.840.10045.4.1",
        }
    }

    /// Whether the algorithm resists a quantum computer (ML-DSA).
    pub fn is_post_quantum(self) -> bool {
        matches!(self, Self::MlDsa44 | Self::MlDsa65 | Self::MlDsa87)
    }

    /// Whether the algorithm is accepted only under the legacy policy.
    pub fn is_legacy(self) -> bool {
        matches!(self, Self::LegacyRsaPkcs1Sha1 | Self::LegacyEcdsaSha1)
    }

    /// The hash the algorithm applies to the message, for the algorithms
    /// that hash externally (RSA and ECDSA with SHA-2).
    pub fn hash(self) -> Option<HashAlgorithm> {
        self.digest().and_then(DigestAlgorithm::hash_algorithm)
    }

    pub(crate) fn digest(self) -> Option<DigestAlgorithm> {
        match self {
            Self::RsaPkcs1Sha256 | Self::RsaPssSha256 | Self::EcdsaSha256 => {
                Some(DigestAlgorithm::Sha256)
            }
            Self::RsaPkcs1Sha384 | Self::RsaPssSha384 | Self::EcdsaSha384 => {
                Some(DigestAlgorithm::Sha384)
            }
            Self::RsaPkcs1Sha512 | Self::RsaPssSha512 | Self::EcdsaSha512 => {
                Some(DigestAlgorithm::Sha512)
            }
            Self::LegacyRsaPkcs1Sha1 | Self::LegacyEcdsaSha1 => Some(DigestAlgorithm::Sha1),
            Self::Ed25519 | Self::Ed448 | Self::MlDsa44 | Self::MlDsa65 | Self::MlDsa87 => None,
        }
    }

    pub(crate) fn is_rsa_pss(self) -> bool {
        matches!(
            self,
            Self::RsaPssSha256 | Self::RsaPssSha384 | Self::RsaPssSha512
        )
    }

    /// The DER `AlgorithmIdentifier` this crate writes when it signs with
    /// the algorithm (RSA parameters NULL, PSS parameters explicit with a
    /// salt as long as the hash, no parameters for ECDSA, EdDSA and
    /// ML-DSA).
    pub fn algorithm_identifier_der(self) -> Vec<u8> {
        let mut w = Writer::new();
        self.write_identifier(&mut w);
        w.into_bytes()
    }

    pub(crate) fn write_identifier(self, w: &mut Writer) {
        let oid = match self {
            Self::RsaPkcs1Sha256 => oids::SHA256_WITH_RSA,
            Self::RsaPkcs1Sha384 => oids::SHA384_WITH_RSA,
            Self::RsaPkcs1Sha512 => oids::SHA512_WITH_RSA,
            Self::RsaPssSha256 | Self::RsaPssSha384 | Self::RsaPssSha512 => oids::RSASSA_PSS,
            Self::EcdsaSha256 => oids::ECDSA_SHA256,
            Self::EcdsaSha384 => oids::ECDSA_SHA384,
            Self::EcdsaSha512 => oids::ECDSA_SHA512,
            Self::Ed25519 => oids::ED25519,
            Self::Ed448 => oids::ED448,
            Self::MlDsa44 => oids::ML_DSA_44,
            Self::MlDsa65 => oids::ML_DSA_65,
            Self::MlDsa87 => oids::ML_DSA_87,
            Self::LegacyRsaPkcs1Sha1 => oids::SHA1_WITH_RSA,
            Self::LegacyEcdsaSha1 => oids::ECDSA_SHA1,
        };
        w.sequence(|w| {
            w.oid(oid);
            match self {
                Self::RsaPkcs1Sha256
                | Self::RsaPkcs1Sha384
                | Self::RsaPkcs1Sha512
                | Self::LegacyRsaPkcs1Sha1 => w.null(),
                Self::RsaPssSha256 | Self::RsaPssSha384 | Self::RsaPssSha512 => {
                    let digest = self.digest().unwrap_or(DigestAlgorithm::Sha256);
                    write_pss_parameters(w, digest);
                }
                _ => {}
            }
        });
    }
}

/// `RSASSA-PSS-params` for `digest` with MGF1 over the same digest, a salt
/// as long as the digest and the default trailer.
fn write_pss_parameters(w: &mut Writer, digest: DigestAlgorithm) {
    w.sequence(|w| {
        w.constructed(Tag::context(0, true), |w| {
            super::digest::write_digest_algorithm(w, digest.oid());
        });
        w.constructed(Tag::context(1, true), |w| {
            w.sequence(|w| {
                w.oid(oids::MGF1);
                super::digest::write_digest_algorithm(w, digest.oid());
            });
        });
        w.constructed(Tag::context(2, true), |w| {
            w.integer_i64(
                Tag::INTEGER,
                i64::try_from(digest.output_len()).unwrap_or(32),
            );
        });
    });
}

impl fmt::Display for SignatureAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RsaPkcs1Sha256 => "RSA PKCS#1 v1.5 SHA-256",
            Self::RsaPkcs1Sha384 => "RSA PKCS#1 v1.5 SHA-384",
            Self::RsaPkcs1Sha512 => "RSA PKCS#1 v1.5 SHA-512",
            Self::RsaPssSha256 => "RSASSA-PSS SHA-256",
            Self::RsaPssSha384 => "RSASSA-PSS SHA-384",
            Self::RsaPssSha512 => "RSASSA-PSS SHA-512",
            Self::EcdsaSha256 => "ECDSA SHA-256",
            Self::EcdsaSha384 => "ECDSA SHA-384",
            Self::EcdsaSha512 => "ECDSA SHA-512",
            Self::Ed25519 => "Ed25519",
            Self::Ed448 => "Ed448",
            Self::MlDsa44 => "ML-DSA-44",
            Self::MlDsa65 => "ML-DSA-65",
            Self::MlDsa87 => "ML-DSA-87",
            Self::LegacyRsaPkcs1Sha1 => "legacy RSA PKCS#1 v1.5 SHA-1",
            Self::LegacyEcdsaSha1 => "legacy ECDSA SHA-1",
        })
    }
}

/// A parsed signature `AlgorithmIdentifier`: the algorithm and, for
/// RSASSA-PSS, the salt length its parameters state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParsedSignatureAlgorithm {
    pub(crate) algorithm: SignatureAlgorithm,
    pub(crate) pss_salt: Option<usize>,
}

impl ParsedSignatureAlgorithm {
    /// The `legalis-crypto` scheme of the algorithm: the signature bytes
    /// X.509 and CMS carry (DER for ECDSA, the empty context for ML-DSA)
    /// and, for RSASSA-PSS, the salt length the parameters state (the
    /// digest length when none was parsed).
    pub(crate) fn external_scheme(self) -> Result<ExternalScheme, X509Error> {
        use SignatureAlgorithm as S;
        let unsupported = |_| X509Error::UnsupportedAlgorithm {
            what: "signature",
            oid: self.algorithm.to_string(),
        };
        Ok(match self.algorithm {
            S::RsaPkcs1Sha256 => ExternalScheme::rsa_pkcs1v15(ExternalDigest::Sha256),
            S::RsaPkcs1Sha384 => ExternalScheme::rsa_pkcs1v15(ExternalDigest::Sha384),
            S::RsaPkcs1Sha512 => ExternalScheme::rsa_pkcs1v15(ExternalDigest::Sha512),
            S::RsaPssSha256 | S::RsaPssSha384 | S::RsaPssSha512 => {
                let digest = match self.algorithm {
                    S::RsaPssSha384 => ExternalDigest::Sha384,
                    S::RsaPssSha512 => ExternalDigest::Sha512,
                    _ => ExternalDigest::Sha256,
                };
                let salt = self.pss_salt.unwrap_or(digest.output_len());
                ExternalScheme::rsa_pss(digest, salt).map_err(unsupported)?
            }
            S::EcdsaSha256 => ExternalScheme::ecdsa(ExternalDigest::Sha256, EcdsaEncoding::Der),
            S::EcdsaSha384 => ExternalScheme::ecdsa(ExternalDigest::Sha384, EcdsaEncoding::Der),
            S::EcdsaSha512 => ExternalScheme::ecdsa(ExternalDigest::Sha512, EcdsaEncoding::Der),
            S::Ed25519 => ExternalScheme::ed25519(),
            S::Ed448 => ExternalScheme::ed448(),
            S::MlDsa44 => {
                ExternalScheme::ml_dsa(MlDsaParameterSet::MlDsa44, b"").map_err(unsupported)?
            }
            S::MlDsa65 => {
                ExternalScheme::ml_dsa(MlDsaParameterSet::MlDsa65, b"").map_err(unsupported)?
            }
            S::MlDsa87 => {
                ExternalScheme::ml_dsa(MlDsaParameterSet::MlDsa87, b"").map_err(unsupported)?
            }
            S::LegacyRsaPkcs1Sha1 => ExternalScheme::legacy_rsa_pkcs1v15_sha1(),
            S::LegacyEcdsaSha1 => ExternalScheme::legacy_ecdsa_sha1(EcdsaEncoding::Der),
        })
    }
}

/// A signature `AlgorithmIdentifier` as it appears in a certificate, CRL or
/// `SignerInfo` (DER), for verifying detached signatures whose algorithm
/// is carried in that form.
///
/// ```
/// use legalis_net::x509::{AlgorithmIdentifier, SignatureAlgorithm};
///
/// let der = SignatureAlgorithm::RsaPssSha384.algorithm_identifier_der();
/// let parsed = AlgorithmIdentifier::from_der(&der)?;
/// assert_eq!(parsed.signature_algorithm()?, SignatureAlgorithm::RsaPssSha384);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlgorithmIdentifier {
    der: Vec<u8>,
}

impl AlgorithmIdentifier {
    /// Parse a DER `AlgorithmIdentifier`.
    ///
    /// # Errors
    ///
    /// [`X509Error::Malformed`] (inside [`NetError::X509`]) for malformed
    /// DER. The algorithm itself is checked by
    /// [`AlgorithmIdentifier::signature_algorithm`].
    pub fn from_der(der: &[u8]) -> Result<Self, NetError> {
        let mut r = Reader::new(der, Rules::Der);
        let mut seq = r
            .sequence("AlgorithmIdentifier")
            .map_err(|e| X509Error::malformed("algorithm identifier", e.to_string()))?;
        r.finish("AlgorithmIdentifier")
            .and_then(|()| seq.oid("algorithm").map(|_| ()))
            .map_err(|e| X509Error::malformed("algorithm identifier", e.to_string()))?;
        Ok(Self { der: der.to_vec() })
    }

    /// The DER encoding.
    pub fn as_der(&self) -> &[u8] {
        &self.der
    }

    /// The signature algorithm it names.
    ///
    /// # Errors
    ///
    /// [`X509Error::UnsupportedAlgorithm`] for an unknown algorithm or
    /// unsupported parameters.
    pub fn signature_algorithm(&self) -> Result<SignatureAlgorithm, NetError> {
        Ok(self.parsed()?.algorithm)
    }

    pub(crate) fn parsed(&self) -> Result<ParsedSignatureAlgorithm, X509Error> {
        let mut r = Reader::new(&self.der, Rules::Der);
        let parsed = read_signature_algorithm(&mut r)?;
        Ok(parsed)
    }
}

/// Read a signature `AlgorithmIdentifier` and map it to an algorithm.
pub(crate) fn read_signature_algorithm(
    r: &mut Reader<'_>,
) -> Result<ParsedSignatureAlgorithm, X509Error> {
    let malformed = |e: Asn1Error| X509Error::malformed("signature algorithm", e.to_string());
    let mut seq = r.sequence("AlgorithmIdentifier").map_err(malformed)?;
    let oid = seq.oid("signature algorithm").map_err(malformed)?;
    let parameters = if seq.is_empty() {
        None
    } else {
        Some(seq.read_tlv().map_err(malformed)?)
    };
    seq.finish("AlgorithmIdentifier").map_err(malformed)?;
    let is_null = parameters.is_some_and(|p| p.tag == Tag::NULL && p.content.is_empty());
    let rsa = |algorithm| {
        // RFC 4055 section 5: the parameters MUST be NULL; absent
        // parameters are accepted for interoperability.
        if parameters.is_some() && !is_null {
            return Err(X509Error::malformed(
                "signature algorithm",
                "RSA PKCS #1 v1.5 parameters are not NULL",
            ));
        }
        Ok(ParsedSignatureAlgorithm {
            algorithm,
            pss_salt: None,
        })
    };
    let absent = |algorithm| {
        if parameters.is_some() {
            return Err(X509Error::malformed(
                "signature algorithm",
                format!("{algorithm} with parameters"),
            ));
        }
        Ok(ParsedSignatureAlgorithm {
            algorithm,
            pss_salt: None,
        })
    };
    match oid {
        o if o == oids::SHA256_WITH_RSA => rsa(SignatureAlgorithm::RsaPkcs1Sha256),
        o if o == oids::SHA384_WITH_RSA => rsa(SignatureAlgorithm::RsaPkcs1Sha384),
        o if o == oids::SHA512_WITH_RSA => rsa(SignatureAlgorithm::RsaPkcs1Sha512),
        o if o == oids::SHA1_WITH_RSA => rsa(SignatureAlgorithm::LegacyRsaPkcs1Sha1),
        o if o == oids::ECDSA_SHA256 => absent(SignatureAlgorithm::EcdsaSha256),
        o if o == oids::ECDSA_SHA384 => absent(SignatureAlgorithm::EcdsaSha384),
        o if o == oids::ECDSA_SHA512 => absent(SignatureAlgorithm::EcdsaSha512),
        o if o == oids::ECDSA_SHA1 => absent(SignatureAlgorithm::LegacyEcdsaSha1),
        o if o == oids::ED25519 => absent(SignatureAlgorithm::Ed25519),
        o if o == oids::ED448 => absent(SignatureAlgorithm::Ed448),
        o if o == oids::ML_DSA_44 => absent(SignatureAlgorithm::MlDsa44),
        o if o == oids::ML_DSA_65 => absent(SignatureAlgorithm::MlDsa65),
        o if o == oids::ML_DSA_87 => absent(SignatureAlgorithm::MlDsa87),
        o if o == oids::RSASSA_PSS => {
            let params = parameters
                .ok_or_else(|| X509Error::unsupported_algorithm("signature", oids::RSASSA_PSS))?;
            let (digest, salt) = parse_pss_parameters(params.raw)?;
            let algorithm = match digest {
                DigestAlgorithm::Sha256 => SignatureAlgorithm::RsaPssSha256,
                DigestAlgorithm::Sha384 => SignatureAlgorithm::RsaPssSha384,
                DigestAlgorithm::Sha512 => SignatureAlgorithm::RsaPssSha512,
                DigestAlgorithm::Sha1 => {
                    return Err(X509Error::UnsupportedAlgorithm {
                        what: "signature",
                        oid: "RSASSA-PSS with SHA-1".to_string(),
                    });
                }
                DigestAlgorithm::Shake256 => {
                    return Err(X509Error::UnsupportedAlgorithm {
                        what: "signature",
                        oid: "RSASSA-PSS with SHAKE256 in RSASSA-PSS-params".to_string(),
                    });
                }
            };
            Ok(ParsedSignatureAlgorithm {
                algorithm,
                pss_salt: Some(salt),
            })
        }
        o if o == oids::MD5_WITH_RSA => Err(X509Error::refused(
            "MD5 signatures are never accepted (no MD5 implementation is provided)",
        )),
        other => Err(X509Error::unsupported_algorithm("signature", other)),
    }
}

/// Largest PSS salt accepted (bytes).
const MAX_PSS_SALT: usize = 512;

/// Parse `RSASSA-PSS-params` (RFC 4055 section 3.1): the hash, MGF1 with
/// the same hash, the salt length and trailer field 1. Other combinations
/// are unsupported.
pub(crate) fn parse_pss_parameters(der: &[u8]) -> Result<(DigestAlgorithm, usize), X509Error> {
    let unsupported = |what: &str| X509Error::UnsupportedAlgorithm {
        what: "signature",
        oid: format!("RSASSA-PSS with {what}"),
    };
    let malformed = |e: Asn1Error| X509Error::malformed("RSASSA-PSS parameters", e.to_string());
    let mut outer = Reader::new(der, Rules::Der);
    let mut seq = outer.sequence("RSASSA-PSS-params").map_err(malformed)?;
    outer.finish("RSASSA-PSS-params").map_err(malformed)?;
    // Defaults: SHA-1, MGF1-SHA-1, salt 20, trailer 1.
    let mut digest = DigestAlgorithm::Sha1;
    let mut mgf_digest = DigestAlgorithm::Sha1;
    let mut salt: i64 = 20;
    if let Some(tlv) = seq.optional(Tag::context(0, true)).map_err(malformed)? {
        let mut inner = seq.enter(&tlv).map_err(malformed)?;
        let oid = super::digest::read_digest_algorithm(&mut inner).map_err(malformed)?;
        inner.finish("hashAlgorithm").map_err(malformed)?;
        digest = DigestAlgorithm::from_oid(oid).ok_or_else(|| unsupported("an unknown hash"))?;
    }
    if let Some(tlv) = seq.optional(Tag::context(1, true)).map_err(malformed)? {
        let mut inner = seq.enter(&tlv).map_err(malformed)?;
        let mut mgf = inner.sequence("maskGenAlgorithm").map_err(malformed)?;
        inner.finish("maskGenAlgorithm").map_err(malformed)?;
        if mgf.oid("mask generation function").map_err(malformed)? != oids::MGF1 {
            return Err(unsupported("a mask generation function other than MGF1"));
        }
        let oid = super::digest::read_digest_algorithm(&mut mgf).map_err(malformed)?;
        mgf.finish("MGF1 parameters").map_err(malformed)?;
        mgf_digest =
            DigestAlgorithm::from_oid(oid).ok_or_else(|| unsupported("an unknown MGF1 hash"))?;
    }
    if let Some(tlv) = seq.optional(Tag::context(2, true)).map_err(malformed)? {
        let mut inner = seq.enter(&tlv).map_err(malformed)?;
        salt = inner.i64(Tag::INTEGER, "saltLength").map_err(malformed)?;
        inner.finish("saltLength").map_err(malformed)?;
    }
    if let Some(tlv) = seq.optional(Tag::context(3, true)).map_err(malformed)? {
        let mut inner = seq.enter(&tlv).map_err(malformed)?;
        let trailer = inner.i64(Tag::INTEGER, "trailerField").map_err(malformed)?;
        inner.finish("trailerField").map_err(malformed)?;
        if trailer != 1 {
            return Err(unsupported("a trailer field other than 1"));
        }
    }
    seq.finish("RSASSA-PSS-params").map_err(malformed)?;
    if mgf_digest != digest {
        return Err(unsupported(
            "an MGF1 hash that differs from the message hash",
        ));
    }
    let salt = usize::try_from(salt)
        .ok()
        .filter(|&s| s <= MAX_PSS_SALT)
        .ok_or_else(|| unsupported("an invalid salt length"))?;
    Ok((digest, salt))
}

/// Which algorithms and key sizes are acceptable.
///
/// The default policy accepts SHA-2 based RSA (PKCS #1 v1.5 and PSS) with
/// keys of at least 2048 bits, ECDSA on P-256 / P-384 / P-521, Ed25519,
/// Ed448 and ML-DSA-44 / 65 / 87, and refuses SHA-1 and MD5 everywhere
/// (signatures, CMS digests). [`AlgorithmPolicy::legacy_allow_sha1`] is
/// the only way to accept SHA-1, for checking old documents; MD5 is never
/// accepted.
///
/// The key rules are those of `legalis_crypto::external::ExternalKeyPolicy`
/// (the one acceptance policy of the workspace): this type holds one and
/// hands it to every signature verification, so RSA moduli are 2048 to
/// 8192 bits by default (1024 under the legacy policy), RSA exponents odd,
/// at least 3 and at most 32 bits wide, ECDSA signatures canonical DER and
/// Ed25519 keys canonical and not of small order.
///
/// ```
/// use legalis_net::x509::AlgorithmPolicy;
///
/// let strict = AlgorithmPolicy::default().with_min_rsa_bits(3072)?;
/// assert_eq!(strict.min_rsa_bits(), 3072);
/// assert!(AlgorithmPolicy::default().with_min_rsa_bits(1024).is_err());
/// assert!(AlgorithmPolicy::default().with_min_rsa_bits(16384).is_err());
/// assert!(AlgorithmPolicy::legacy_allow_sha1().allows_sha1());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AlgorithmPolicy {
    keys: ExternalKeyPolicy,
}

/// Smallest RSA modulus the default policy accepts.
pub const DEFAULT_MIN_RSA_BITS: usize = legalis_crypto::classical::MIN_RSA_BITS;
/// Largest RSA modulus any policy accepts.
pub(crate) const MAX_RSA_BITS: usize = legalis_crypto::classical::MAX_RSA_BITS;

impl AlgorithmPolicy {
    /// A legacy policy that additionally accepts SHA-1 signatures and
    /// digests and RSA keys from 1024 bits, for verifying signatures made
    /// before SHA-1 was withdrawn. SHA-1 collisions are practical: use it
    /// only for documents whose existence before the attack is otherwise
    /// established (for example by a time stamp).
    pub fn legacy_allow_sha1() -> Self {
        Self {
            keys: ExternalKeyPolicy::legacy(),
        }
    }

    /// Require RSA keys of at least `bits`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for less than 2048 bits under a
    /// non-legacy policy (and less than 1024 under the legacy one), and
    /// for more than 8192 bits (the largest RSA key any policy accepts, so
    /// such a minimum would refuse every RSA key).
    pub fn with_min_rsa_bits(mut self, bits: usize) -> Result<Self, NetError> {
        if bits > MAX_RSA_BITS {
            return Err(NetError::invalid_request(format!(
                "RSA keys above {MAX_RSA_BITS} bits are never accepted, so a minimum of {bits} bits would refuse every RSA key"
            )));
        }
        let floor = if self.keys.is_legacy() {
            legalis_crypto::classical::LEGACY_MIN_RSA_BITS
        } else {
            DEFAULT_MIN_RSA_BITS
        };
        self.keys = self.keys.with_min_rsa_bits(bits).map_err(|_| {
            NetError::invalid_request(format!(
                "RSA keys below {floor} bits cannot be allowed by this policy"
            ))
        })?;
        Ok(self)
    }

    /// The smallest RSA modulus accepted, in bits.
    pub fn min_rsa_bits(&self) -> usize {
        self.keys.min_rsa_bits()
    }

    /// Whether SHA-1 is accepted.
    pub fn allows_sha1(&self) -> bool {
        self.keys.allows_sha1()
    }

    /// The key policy handed to `legalis-crypto` for every verification.
    pub(crate) fn key_policy(&self) -> &ExternalKeyPolicy {
        &self.keys
    }

    /// Check a signature algorithm against the policy.
    pub(crate) fn check_signature(&self, algorithm: SignatureAlgorithm) -> Result<(), X509Error> {
        if algorithm.is_legacy() && !self.allows_sha1() {
            return Err(X509Error::refused(format!(
                "{algorithm} requires the legacy SHA-1 policy"
            )));
        }
        Ok(())
    }

    /// Check a digest against the policy.
    pub(crate) fn check_digest(&self, digest: DigestAlgorithm) -> Result<(), X509Error> {
        if digest == DigestAlgorithm::Sha1 && !self.allows_sha1() {
            return Err(X509Error::refused(
                "SHA-1 digests require the legacy SHA-1 policy",
            ));
        }
        Ok(())
    }

    /// Check an RSA modulus size against the policy.
    pub(crate) fn check_rsa_bits(&self, bits: usize) -> Result<(), X509Error> {
        if bits < self.min_rsa_bits() {
            return Err(X509Error::refused(format!(
                "a {bits}-bit RSA key is below the minimum of {} bits",
                self.min_rsa_bits()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_round_trip() -> Result<(), NetError> {
        for algorithm in [
            SignatureAlgorithm::RsaPkcs1Sha256,
            SignatureAlgorithm::RsaPkcs1Sha384,
            SignatureAlgorithm::RsaPkcs1Sha512,
            SignatureAlgorithm::RsaPssSha256,
            SignatureAlgorithm::RsaPssSha384,
            SignatureAlgorithm::RsaPssSha512,
            SignatureAlgorithm::EcdsaSha256,
            SignatureAlgorithm::EcdsaSha384,
            SignatureAlgorithm::EcdsaSha512,
            SignatureAlgorithm::Ed25519,
            SignatureAlgorithm::Ed448,
            SignatureAlgorithm::MlDsa44,
            SignatureAlgorithm::MlDsa65,
            SignatureAlgorithm::MlDsa87,
            SignatureAlgorithm::LegacyRsaPkcs1Sha1,
            SignatureAlgorithm::LegacyEcdsaSha1,
        ] {
            let id = AlgorithmIdentifier::from_der(&algorithm.algorithm_identifier_der())?;
            let parsed = id.parsed()?;
            assert_eq!(parsed.algorithm, algorithm);
            assert_eq!(
                crate::asn1::Oid::parse(algorithm.oid()).map(|o| o.content().to_vec()),
                Reader::new(id.as_der(), Rules::Der)
                    .sequence("x")
                    .and_then(|mut s| s.oid("o"))
                    .ok()
                    .map(<[u8]>::to_vec)
            );
            if algorithm.is_rsa_pss() {
                assert_eq!(
                    parsed.pss_salt,
                    algorithm.digest().map(DigestAlgorithm::output_len)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn pss_defaults_and_mismatches() {
        // Empty parameters: SHA-1 defaults, unsupported.
        assert!(parse_pss_parameters(&[0x30, 0x00]).is_ok_and(|p| p.0 == DigestAlgorithm::Sha1));
        // RSASSA-PSS with absent parameters: unsupported.
        let mut w = Writer::new();
        w.sequence(|w| w.oid(oids::RSASSA_PSS));
        assert!(
            AlgorithmIdentifier::from_der(&w.into_bytes())
                .is_ok_and(|id| id.signature_algorithm().is_err())
        );
        // MD5 is refused.
        let mut w = Writer::new();
        w.sequence(|w| {
            w.oid(oids::MD5_WITH_RSA);
            w.null();
        });
        assert!(
            AlgorithmIdentifier::from_der(&w.into_bytes())
                .is_ok_and(|id| matches!(id.parsed(), Err(X509Error::AlgorithmRefused { .. })))
        );
    }

    #[test]
    fn policy() {
        let policy = AlgorithmPolicy::default();
        assert!(
            policy
                .check_signature(SignatureAlgorithm::LegacyRsaPkcs1Sha1)
                .is_err()
        );
        assert!(policy.check_rsa_bits(1024).is_err());
        assert!(policy.check_rsa_bits(2048).is_ok());
        let legacy = AlgorithmPolicy::legacy_allow_sha1();
        assert!(
            legacy
                .check_signature(SignatureAlgorithm::LegacyEcdsaSha1)
                .is_ok()
        );
        assert!(legacy.check_rsa_bits(1024).is_ok());
        assert!(legacy.with_min_rsa_bits(512).is_err());
    }
}
