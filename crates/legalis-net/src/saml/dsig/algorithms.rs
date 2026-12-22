//! The algorithm identifiers of XML Signature this module accepts, and the
//! policy that chooses among them.

use std::fmt;

use crate::saml::error::SamlError;
use crate::x509::digest::DigestAlgorithm;
use crate::x509::{AlgorithmPolicy, SignatureAlgorithm};

/// Exclusive canonicalization without comments.
pub(crate) const EXC_C14N: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
/// Exclusive canonicalization with comments.
pub(crate) const EXC_C14N_WITH_COMMENTS: &str =
    "http://www.w3.org/2001/10/xml-exc-c14n#WithComments";
/// The enveloped-signature transform.
pub(crate) const ENVELOPED_SIGNATURE: &str =
    "http://www.w3.org/2000/09/xmldsig#enveloped-signature";

/// A digest method of an XML Signature `Reference`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DigestMethod {
    /// SHA-256 (`http://www.w3.org/2001/04/xmlenc#sha256`).
    Sha256,
    /// SHA-384 (`http://www.w3.org/2001/04/xmldsig-more#sha384`).
    Sha384,
    /// SHA-512 (`http://www.w3.org/2001/04/xmlenc#sha512`).
    Sha512,
    /// SHA-1 (`http://www.w3.org/2000/09/xmldsig#sha1`): accepted only under
    /// [`XmlSignaturePolicy::legacy_allow_sha1`], never used for signing.
    LegacySha1,
}

impl DigestMethod {
    /// The algorithm URI.
    pub fn uri(self) -> &'static str {
        match self {
            Self::Sha256 => "http://www.w3.org/2001/04/xmlenc#sha256",
            Self::Sha384 => "http://www.w3.org/2001/04/xmldsig-more#sha384",
            Self::Sha512 => "http://www.w3.org/2001/04/xmlenc#sha512",
            Self::LegacySha1 => "http://www.w3.org/2000/09/xmldsig#sha1",
        }
    }

    /// The method named by `uri`.
    ///
    /// # Errors
    ///
    /// [`SamlError::AlgorithmRefused`] for any other URI.
    pub fn from_uri(uri: &str) -> Result<Self, SamlError> {
        [Self::Sha256, Self::Sha384, Self::Sha512, Self::LegacySha1]
            .into_iter()
            .find(|method| method.uri() == uri)
            .ok_or_else(|| SamlError::algorithm(uri, "unsupported digest method"))
    }

    pub(crate) fn digest_algorithm(self) -> DigestAlgorithm {
        match self {
            Self::Sha256 => DigestAlgorithm::Sha256,
            Self::Sha384 => DigestAlgorithm::Sha384,
            Self::Sha512 => DigestAlgorithm::Sha512,
            Self::LegacySha1 => DigestAlgorithm::Sha1,
        }
    }

    pub(crate) fn digest(self, data: &[u8]) -> Result<Vec<u8>, SamlError> {
        self.digest_algorithm()
            .digest(data)
            .map_err(|_| SamlError::algorithm(self.uri(), "digest computation failed"))
    }
}

impl fmt::Display for DigestMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.uri())
    }
}

/// A signature method of XML Signature.
///
/// XML Signature has no standardized post-quantum signature method, so
/// every method here is classical and exists for interoperability with
/// SAML identity providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum XmlSignatureAlgorithm {
    /// RSASSA-PKCS1-v1_5 with SHA-256 (`xmldsig-more#rsa-sha256`).
    RsaSha256,
    /// RSASSA-PKCS1-v1_5 with SHA-384.
    RsaSha384,
    /// RSASSA-PKCS1-v1_5 with SHA-512.
    RsaSha512,
    /// RSASSA-PSS with SHA-256, MGF1-SHA-256 and a 32-byte salt (RFC 6931
    /// `sha256-rsa-MGF1`).
    RsaPssSha256,
    /// RSASSA-PSS with SHA-384, MGF1-SHA-384 and a 48-byte salt.
    RsaPssSha384,
    /// RSASSA-PSS with SHA-512, MGF1-SHA-512 and a 64-byte salt.
    RsaPssSha512,
    /// ECDSA with SHA-256 (`xmldsig-more#ecdsa-sha256`), value `r || s`.
    EcdsaSha256,
    /// ECDSA with SHA-384.
    EcdsaSha384,
    /// RSASSA-PKCS1-v1_5 with SHA-1 (`xmldsig#rsa-sha1`): accepted only
    /// under [`XmlSignaturePolicy::legacy_allow_sha1`], never used for
    /// signing.
    LegacyRsaSha1,
}

impl XmlSignatureAlgorithm {
    const ALL: [Self; 9] = [
        Self::RsaSha256,
        Self::RsaSha384,
        Self::RsaSha512,
        Self::RsaPssSha256,
        Self::RsaPssSha384,
        Self::RsaPssSha512,
        Self::EcdsaSha256,
        Self::EcdsaSha384,
        Self::LegacyRsaSha1,
    ];

    /// The algorithm URI.
    pub fn uri(self) -> &'static str {
        match self {
            Self::RsaSha256 => "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256",
            Self::RsaSha384 => "http://www.w3.org/2001/04/xmldsig-more#rsa-sha384",
            Self::RsaSha512 => "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512",
            Self::RsaPssSha256 => "http://www.w3.org/2007/05/xmldsig-more#sha256-rsa-MGF1",
            Self::RsaPssSha384 => "http://www.w3.org/2007/05/xmldsig-more#sha384-rsa-MGF1",
            Self::RsaPssSha512 => "http://www.w3.org/2007/05/xmldsig-more#sha512-rsa-MGF1",
            Self::EcdsaSha256 => "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256",
            Self::EcdsaSha384 => "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha384",
            Self::LegacyRsaSha1 => "http://www.w3.org/2000/09/xmldsig#rsa-sha1",
        }
    }

    /// The algorithm named by `uri`.
    ///
    /// # Errors
    ///
    /// [`SamlError::AlgorithmRefused`] for any other URI (HMAC, DSA,
    /// ECDSA-SHA-1, RSA-MD5, ...).
    pub fn from_uri(uri: &str) -> Result<Self, SamlError> {
        Self::ALL
            .into_iter()
            .find(|algorithm| algorithm.uri() == uri)
            .ok_or_else(|| SamlError::algorithm(uri, "unsupported signature method"))
    }

    /// Whether this is an ECDSA method (whose value is `r || s`).
    pub fn is_ecdsa(self) -> bool {
        matches!(self, Self::EcdsaSha256 | Self::EcdsaSha384)
    }

    /// The X.509 signature algorithm that computes the same signature.
    pub(crate) fn x509(self) -> SignatureAlgorithm {
        match self {
            Self::RsaSha256 => SignatureAlgorithm::RsaPkcs1Sha256,
            Self::RsaSha384 => SignatureAlgorithm::RsaPkcs1Sha384,
            Self::RsaSha512 => SignatureAlgorithm::RsaPkcs1Sha512,
            Self::RsaPssSha256 => SignatureAlgorithm::RsaPssSha256,
            Self::RsaPssSha384 => SignatureAlgorithm::RsaPssSha384,
            Self::RsaPssSha512 => SignatureAlgorithm::RsaPssSha512,
            Self::EcdsaSha256 => SignatureAlgorithm::EcdsaSha256,
            Self::EcdsaSha384 => SignatureAlgorithm::EcdsaSha384,
            Self::LegacyRsaSha1 => SignatureAlgorithm::LegacyRsaPkcs1Sha1,
        }
    }

    /// The XML method that makes the same signatures as an X.509 signing
    /// key, if there is one.
    pub(crate) fn from_x509(algorithm: SignatureAlgorithm) -> Option<Self> {
        Self::ALL
            .into_iter()
            .filter(|candidate| *candidate != Self::LegacyRsaSha1)
            .find(|candidate| candidate.x509() == algorithm)
    }
}

impl fmt::Display for XmlSignatureAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.uri())
    }
}

/// Which digest and signature methods are accepted when verifying.
///
/// The default accepts SHA-256 / 384 / 512 digests and the RSA (PKCS #1
/// v1.5 and PSS, keys of at least 2048 bits) and ECDSA methods of
/// [`XmlSignatureAlgorithm`] except SHA-1. SHA-1 needs the explicitly
/// named [`XmlSignaturePolicy::legacy_allow_sha1`].
///
/// ```
/// use legalis_net::saml::{DigestMethod, XmlSignaturePolicy};
///
/// assert!(!XmlSignaturePolicy::default().allows_digest(DigestMethod::LegacySha1));
/// assert!(XmlSignaturePolicy::legacy_allow_sha1().allows_digest(DigestMethod::LegacySha1));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlSignaturePolicy {
    allow_sha1: bool,
    min_rsa_bits: usize,
}

impl Default for XmlSignaturePolicy {
    fn default() -> Self {
        Self {
            allow_sha1: false,
            min_rsa_bits: crate::x509::DEFAULT_MIN_RSA_BITS,
        }
    }
}

impl XmlSignaturePolicy {
    /// The default policy plus SHA-1 digests and `rsa-sha1` signatures, for
    /// identity providers that cannot do better. SHA-1 collisions are
    /// practical; use this only for a named legacy partner.
    pub fn legacy_allow_sha1() -> Self {
        Self {
            allow_sha1: true,
            ..Self::default()
        }
    }

    /// Raise (or, down to 1024 bits, lower) the minimum RSA key size.
    ///
    /// # Errors
    ///
    /// [`crate::NetError::X509`] for a size below 1024 bits.
    pub fn with_min_rsa_bits(mut self, bits: usize) -> Result<Self, crate::NetError> {
        AlgorithmPolicy::default().with_min_rsa_bits(bits)?;
        self.min_rsa_bits = bits;
        Ok(self)
    }

    /// Whether `digest` is accepted.
    pub fn allows_digest(&self, digest: DigestMethod) -> bool {
        digest != DigestMethod::LegacySha1 || self.allow_sha1
    }

    /// Whether `algorithm` is accepted.
    pub fn allows_signature(&self, algorithm: XmlSignatureAlgorithm) -> bool {
        algorithm != XmlSignatureAlgorithm::LegacyRsaSha1 || self.allow_sha1
    }

    pub(crate) fn check_digest(&self, digest: DigestMethod) -> Result<(), SamlError> {
        if self.allows_digest(digest) {
            Ok(())
        } else {
            Err(SamlError::algorithm(
                digest.uri(),
                "SHA-1 needs XmlSignaturePolicy::legacy_allow_sha1",
            ))
        }
    }

    pub(crate) fn check_signature(
        &self,
        algorithm: XmlSignatureAlgorithm,
    ) -> Result<(), SamlError> {
        if self.allows_signature(algorithm) {
            Ok(())
        } else {
            Err(SamlError::algorithm(
                algorithm.uri(),
                "SHA-1 needs XmlSignaturePolicy::legacy_allow_sha1",
            ))
        }
    }

    pub(crate) fn x509_policy(&self) -> AlgorithmPolicy {
        let base = if self.allow_sha1 {
            AlgorithmPolicy::legacy_allow_sha1()
        } else {
            AlgorithmPolicy::default()
        };
        base.with_min_rsa_bits(self.min_rsa_bits).unwrap_or(base)
    }
}
