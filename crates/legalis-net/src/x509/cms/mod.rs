//! CMS `SignedData` (RFC 5652): verification and creation.
//!
//! [`SignedData`] parses a message (attached or detached content, the
//! certificates and CRLs it carries, its signers). [`CmsVerifier`]
//! verifies every signer (or the ones a [`SignerSelection`] picks): the
//! signer certificate is found by issuer and serial number or subject key
//! identifier, the signed attributes are checked (content type, message
//! digest, signing time, ESS signing-certificate v1 / v2, RFC 6211
//! algorithm protection), the signature is verified with the
//! certificate's key, and the certificate's path is validated by a
//! [`super::PathValidator`] at the signing time or a time the caller
//! chooses ([`ValidationTime`]). [`SignedDataBuilder`] creates messages
//! with caller-supplied [`super::RawSigner`]s.
//!
//! ML-DSA follows RFC 9882: pure ML-DSA with the empty context, digest
//! algorithm parameters omitted, SHA-512 as the default digest; with
//! signed attributes a digest weaker than Table 1 of RFC 9882 allows for
//! the parameter set is refused; without them the digest algorithm field
//! is ignored. Ed25519 follows RFC 8419 (SHA-512 with signed attributes).
//!
//! # Security model
//!
//! - A message is only as trusted as the anchors of the path validator;
//!   certificates inside the message are untrusted path-building
//!   candidates.
//! - [`ValidationTime::SigningTime`] uses the signing-time attribute,
//!   which the signer asserts itself: it proves nothing about when the
//!   signature was made. Prove the time with an RFC 3161 time-stamp
//!   ([`crate::tsa`]) and validate at the time-stamp's `genTime` with
//!   [`ValidationTime::At`] for long-term evidence.
//! - Without the ESS signing-certificate attribute (which
//!   `openssl cms -sign` omits unless given `-cades`) a signature binds
//!   the signer's key, not its certificate: anyone holding another
//!   certificate of a trusted issuer for the same key can substitute it,
//!   and that certificate's purpose and subject are then the ones
//!   validated. Consumers that rely on the extended key usage or the
//!   signer's identity should call
//!   [`CmsVerifier::require_signing_certificate`]. When the attribute is
//!   present it is always checked against the certificate used.
//! - Counter-signatures and other unsigned attributes are not
//!   interpreted.
//! - BER indefinite lengths and segmented (constructed) content are
//!   refused as unsupported; signed attributes must be DER.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use std::sync::Arc;
//! use legalis_net::test_util::x509::{KeyKind, TestCa};
//! use legalis_net::x509::cms::{CmsSigner, CmsVerifier, SignedDataBuilder};
//! use legalis_net::x509::{PathValidator, Purpose, RevocationPolicy, ValidationPolicy};
//!
//! let ca = TestCa::new(KeyKind::MlDsa65)?;
//! let leaf = ca.issue_end_entity("CN=Signer", KeyKind::MlDsa65, Purpose::document_signing())?;
//! let message = SignedDataBuilder::new(b"statute text".to_vec())
//!     .signer(CmsSigner::new(Arc::new(leaf.signer()?), leaf.certificate().clone()))
//!     .build()
//!     .await?;
//!
//! let validator = PathValidator::builder().trust_anchor(ca.certificate().clone()).build()?;
//! let policy = ValidationPolicy::builder(Purpose::document_signing())
//!     .revocation(RevocationPolicy::None)
//!     .build()?;
//! let verified = CmsVerifier::new(validator, policy).verify(&message, None).await?;
//! assert_eq!(verified.content(), b"statute text");
//! assert_eq!(verified.signers().len(), 1);
//! # Ok(())
//! # }
//! ```

mod attributes;
mod build;
mod parse;
mod verify;

use std::fmt;

use crate::asn1::Oid;
use crate::error::NetError;

use super::certificate::Certificate;
use super::crl::Crl;
use super::error::X509Error;
use super::name::Name;
use super::pem;

pub use build::{CmsSigner, SignedDataBuilder};
pub use parse::{MAX_CERTIFICATES, MAX_CMS_SIZE, MAX_CRLS, MAX_SIGNERS};
pub use verify::{
    CmsVerifier, SignerSelection, ValidationTime, VerifiedSignedData, VerifiedSigner,
};

pub(crate) use verify::signer_signature_algorithm;

/// How a signer names its certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignerIdentifier {
    /// `issuerAndSerialNumber`.
    IssuerAndSerialNumber {
        /// The certificate issuer.
        issuer: Name,
        /// The serial number (unsigned magnitude).
        serial: Vec<u8>,
    },
    /// `subjectKeyIdentifier`.
    SubjectKeyIdentifier(Vec<u8>),
}

impl SignerIdentifier {
    fn from_sid(sid: &parse::Sid) -> Result<Self, X509Error> {
        Ok(match sid {
            parse::Sid::IssuerSerial { issuer, serial } => Self::IssuerAndSerialNumber {
                issuer: Name::parse(issuer)
                    .map_err(|e| X509Error::malformed("CMS SignedData", e.to_string()))?,
                serial: crate::asn1::unsigned_magnitude(serial)
                    .unwrap_or(serial)
                    .to_vec(),
            },
            parse::Sid::KeyId(id) => Self::SubjectKeyIdentifier(id.clone()),
        })
    }

    /// Whether `certificate` is the one named.
    pub fn matches(&self, certificate: &Certificate) -> bool {
        match self {
            Self::IssuerAndSerialNumber { issuer, serial } => {
                issuer.matches(certificate.issuer())
                    && serial.as_slice() == certificate.serial_number()
            }
            Self::SubjectKeyIdentifier(id) => {
                certificate.subject_key_identifier() == Some(id.as_slice())
            }
        }
    }
}

impl fmt::Display for SignerIdentifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IssuerAndSerialNumber { issuer, serial } => {
                write!(f, "issuer {issuer}, serial {}", hex::encode(serial))
            }
            Self::SubjectKeyIdentifier(id) => write!(f, "key identifier {}", hex::encode(id)),
        }
    }
}

/// A parsed CMS `SignedData` message. Parsing establishes structure only;
/// use a [`CmsVerifier`].
#[derive(Clone)]
pub struct SignedData {
    der: Vec<u8>,
    parsed: parse::ParsedSignedData,
    certificates: Vec<Certificate>,
    crls: Vec<Crl>,
    signers: Vec<SignerIdentifier>,
}

impl fmt::Debug for SignedData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedData")
            .field("content_type", &self.content_type())
            .field("detached", &self.is_detached())
            .field("certificates", &self.certificates.len())
            .field("crls", &self.crls.len())
            .field("signers", &self.signers)
            .finish_non_exhaustive()
    }
}

impl SignedData {
    /// Parse a DER (or definite-length BER) `ContentInfo` holding a
    /// `SignedData`.
    ///
    /// # Errors
    ///
    /// [`X509Error::Malformed`], [`X509Error::TooLarge`] or
    /// [`X509Error::Unsupported`] (other content types, indefinite
    /// lengths, segmented content); a malformed certificate or CRL inside
    /// is an error too.
    pub fn from_der(der: &[u8]) -> Result<Self, NetError> {
        Ok(Self::parse(der)?)
    }

    /// Parse the single `CMS` or `PKCS7` block of a PEM text.
    ///
    /// # Errors
    ///
    /// As [`SignedData::from_der`]; no block or several are errors.
    pub fn from_pem(pem_text: &[u8]) -> Result<Self, NetError> {
        let blocks = pem::parse_blocks(pem_text)?;
        let mut found = blocks
            .into_iter()
            .filter(|b| b.label == "CMS" || b.label == "PKCS7");
        match (found.next(), found.next()) {
            (Some(block), None) => Self::from_der(&block.der),
            (None, _) => Err(X509Error::malformed("PEM", "no CMS block").into()),
            (Some(_), Some(_)) => {
                Err(X509Error::malformed("PEM", "more than one CMS block").into())
            }
        }
    }

    pub(crate) fn parse(der: &[u8]) -> Result<Self, X509Error> {
        let parsed = parse::parse(der)?;
        let certificates = parsed
            .certificates
            .iter()
            .map(|c| Certificate::parse(c))
            .collect::<Result<Vec<_>, _>>()?;
        let crls = parsed
            .crls
            .iter()
            .map(|c| Crl::parse(c))
            .collect::<Result<Vec<_>, _>>()?;
        let signers = parsed
            .signers
            .iter()
            .map(|s| SignerIdentifier::from_sid(&s.sid))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            der: der.to_vec(),
            parsed,
            certificates,
            crls,
            signers,
        })
    }

    /// The encoding.
    pub fn as_der(&self) -> &[u8] {
        &self.der
    }

    /// The PEM encoding (label `CMS`).
    pub fn to_pem(&self) -> String {
        pem::encode("CMS", &self.der)
    }

    /// The encapsulated content type (dotted OID; `1.2.840.113549.1.7.1`
    /// for `id-data`).
    pub fn content_type(&self) -> String {
        Oid::from_content(&self.parsed.content_type).to_string()
    }

    /// The encapsulated content; `None` for a detached signature.
    pub fn content(&self) -> Option<&[u8]> {
        self.parsed.content.as_deref()
    }

    /// Whether the content is detached.
    pub fn is_detached(&self) -> bool {
        self.parsed.content.is_none()
    }

    /// The certificates carried in the message.
    pub fn certificates(&self) -> &[Certificate] {
        &self.certificates
    }

    /// The CRLs carried in the message.
    pub fn crls(&self) -> &[Crl] {
        &self.crls
    }

    /// The signers, in encoding order.
    pub fn signers(&self) -> &[SignerIdentifier] {
        &self.signers
    }

    pub(crate) fn parsed(&self) -> &parse::ParsedSignedData {
        &self.parsed
    }
}
