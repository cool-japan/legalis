//! Typed failures of certificate parsing, path validation, revocation
//! checking and CMS signatures.

use std::fmt;

/// Which check of certification path validation (RFC 5280 section 6)
/// failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PathCheck {
    /// A signature on a certificate (or CRL) does not verify with its
    /// issuer's key.
    Signature,
    /// The certificate is not valid at the validation time.
    Validity,
    /// The issuer name of a certificate does not match the subject of the
    /// next certificate towards the trust anchor.
    NameChaining,
    /// An issuing certificate is not a CA (`basicConstraints`), or is a
    /// version 1 / 2 certificate used as an intermediate.
    BasicConstraints,
    /// A `pathLenConstraint` is exceeded.
    PathLength,
    /// The `keyUsage` extension does not permit the use (certificate
    /// signing for CAs, CRL signing, or the purpose of the end entity).
    KeyUsage,
    /// The end entity's `extendedKeyUsage` does not contain the purpose
    /// the caller asked for.
    ExtendedKeyUsage,
    /// A name of a certificate violates a name constraint of a CA above it.
    NameConstraints,
    /// A name constraint uses a name form this implementation cannot
    /// process, so the path is refused (RFC 5280 section 4.2.1.10).
    UnsupportedNameConstraint,
    /// A critical extension that is not understood.
    CriticalExtension,
    /// Certificate policy processing (section 6.1.3 to 6.1.5) left no
    /// acceptable policy although one is required.
    Policy,
    /// A signature or digest algorithm is refused by the algorithm policy
    /// or not supported.
    Algorithm,
    /// A public key is smaller than the algorithm policy's minimum.
    KeySize,
    /// The certificate is revoked at the validation time.
    Revoked,
    /// The revocation policy requires a status and none could be
    /// established.
    RevocationUnavailable,
    /// No chain to a trust anchor was found.
    NoTrustedIssuer,
    /// The path is longer than the configured maximum.
    PathTooLong,
    /// The search for a path exceeded its work budget.
    WorkLimit,
    /// A certificate in the path is malformed or has a malformed extension.
    Malformed,
}

impl fmt::Display for PathCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Signature => "signature",
            Self::Validity => "validity period",
            Self::NameChaining => "name chaining",
            Self::BasicConstraints => "basic constraints",
            Self::PathLength => "path length constraint",
            Self::KeyUsage => "key usage",
            Self::ExtendedKeyUsage => "extended key usage",
            Self::NameConstraints => "name constraints",
            Self::UnsupportedNameConstraint => "unsupported name constraint",
            Self::CriticalExtension => "unknown critical extension",
            Self::Policy => "certificate policy",
            Self::Algorithm => "algorithm",
            Self::KeySize => "key size",
            Self::Revoked => "revocation",
            Self::RevocationUnavailable => "revocation status unavailable",
            Self::NoTrustedIssuer => "no trusted issuer",
            Self::PathTooLong => "path length",
            Self::WorkLimit => "path search work limit",
            Self::Malformed => "malformed certificate",
        })
    }
}

/// A path validation failure: which check failed, on which certificate,
/// and why.
///
/// Certificates are numbered from the end entity (0) towards the trust
/// anchor, in the order of the path that was being validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathError {
    check: PathCheck,
    index: usize,
    subject: String,
    detail: String,
}

impl PathError {
    pub(crate) fn new(
        check: PathCheck,
        index: usize,
        subject: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            check,
            index,
            subject: subject.into(),
            detail: detail.into(),
        }
    }

    /// The check that failed.
    pub fn check(&self) -> PathCheck {
        self.check
    }

    /// The position of the offending certificate: 0 is the end entity,
    /// higher numbers are closer to the trust anchor.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The subject of the offending certificate (RFC 4514 text).
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// What exactly was wrong.
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} check failed on certificate {} ({}): {}",
            self.check, self.index, self.subject, self.detail
        )
    }
}

/// Why a certificate, CRL or CMS message was refused. Boxed inside
/// [`crate::NetError::X509`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum X509Error {
    /// The input is not valid DER / PEM of the expected structure.
    #[error("malformed {what}: {reason}")]
    #[non_exhaustive]
    Malformed {
        /// What was being parsed (`"certificate"`, `"CRL"`, ...).
        what: &'static str,
        /// What was wrong.
        reason: String,
    },

    /// The input exceeds a size or count limit.
    #[error("{what} exceeds the limit of {limit}")]
    #[non_exhaustive]
    TooLarge {
        /// What was too large.
        what: &'static str,
        /// The limit.
        limit: usize,
    },

    /// An algorithm identifier is not supported by this implementation.
    #[error("unsupported {what} algorithm {oid}")]
    #[non_exhaustive]
    UnsupportedAlgorithm {
        /// Which kind of algorithm (`"signature"`, `"digest"`, `"public key"`,
        /// `"elliptic curve"`).
        what: &'static str,
        /// Its dotted OID (or a description of its parameters).
        oid: String,
    },

    /// A feature of the standards this implementation does not provide
    /// (for example OCSP, BER indefinite lengths, delta CRLs). Nothing was
    /// accepted.
    #[error("not supported: {what}")]
    #[non_exhaustive]
    Unsupported {
        /// What is not provided.
        what: String,
    },

    /// The algorithm policy refuses an algorithm or key (SHA-1 without the
    /// legacy policy, an RSA key below the minimum size, ...).
    #[error("refused by the algorithm policy: {reason}")]
    #[non_exhaustive]
    AlgorithmRefused {
        /// Why.
        reason: String,
    },

    /// A signature does not verify.
    #[error("the signature is invalid")]
    SignatureInvalid,

    /// The signing key does not belong to the certificate it was paired
    /// with, or a key cannot be used with the requested algorithm.
    #[error("key mismatch: {reason}")]
    #[non_exhaustive]
    KeyMismatch {
        /// What does not match.
        reason: String,
    },

    /// Certification path validation failed.
    #[error("certificate path validation failed: {0}")]
    Path(PathError),

    /// A CRL could not be used (wrong issuer, bad signature, not current,
    /// unsupported scope).
    #[error("CRL refused: {reason}")]
    #[non_exhaustive]
    CrlRefused {
        /// Why.
        reason: String,
    },

    /// The certificate of a CMS signer was not found among the message's
    /// certificates and those configured.
    #[error("the certificate of signer {signer} was not found")]
    #[non_exhaustive]
    SignerNotFound {
        /// The signer's position in `signerInfos`.
        signer: usize,
    },

    /// No signer of a CMS message matched the caller's selection.
    #[error("no signer matches the selection")]
    NoMatchingSigner,

    /// The signed attributes of a CMS signer are missing, duplicated or
    /// inconsistent (content type, message digest, signing time).
    #[error("invalid signed attributes of signer {signer}: {reason}")]
    #[non_exhaustive]
    SignedAttributes {
        /// The signer's position in `signerInfos`.
        signer: usize,
        /// What was wrong.
        reason: String,
    },

    /// An ESS signing-certificate attribute names another certificate than
    /// the one that verified the signature.
    #[error("the signing-certificate attribute of signer {signer} does not match: {reason}")]
    #[non_exhaustive]
    SigningCertificateMismatch {
        /// The signer's position in `signerInfos`.
        signer: usize,
        /// What does not match.
        reason: String,
    },

    /// A CMS signer failed verification.
    #[error("signer {signer} failed: {source}")]
    #[non_exhaustive]
    Signer {
        /// The signer's position in `signerInfos`.
        signer: usize,
        /// The failure.
        source: Box<X509Error>,
    },

    /// The content of a CMS message is missing (detached signature without
    /// the content) or was given twice.
    #[error("content: {reason}")]
    #[non_exhaustive]
    Content {
        /// What is wrong.
        reason: String,
    },
}

impl X509Error {
    pub(crate) fn malformed(what: &'static str, reason: impl Into<String>) -> Self {
        Self::Malformed {
            what,
            reason: reason.into(),
        }
    }

    pub(crate) fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported { what: what.into() }
    }

    pub(crate) fn unsupported_algorithm(what: &'static str, oid: &[u8]) -> Self {
        Self::UnsupportedAlgorithm {
            what,
            oid: crate::asn1::Oid::from_content(oid).to_string(),
        }
    }

    pub(crate) fn refused(reason: impl Into<String>) -> Self {
        Self::AlgorithmRefused {
            reason: reason.into(),
        }
    }

    pub(crate) fn crl(reason: impl Into<String>) -> Self {
        Self::CrlRefused {
            reason: reason.into(),
        }
    }

    pub(crate) fn content(reason: impl Into<String>) -> Self {
        Self::Content {
            reason: reason.into(),
        }
    }

    /// The path validation failure, if this is one (looking through a
    /// failed CMS signer).
    pub fn path_error(&self) -> Option<&PathError> {
        match self {
            Self::Path(error) => Some(error),
            Self::Signer { source, .. } => source.path_error(),
            _ => None,
        }
    }
}

impl From<X509Error> for crate::NetError {
    fn from(error: X509Error) -> Self {
        Self::X509(Box::new(error))
    }
}

impl From<PathError> for X509Error {
    fn from(error: PathError) -> Self {
        Self::Path(error)
    }
}
