//! Verification of CMS `SignedData` signers.

use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use crate::asn1::{Reader, Rules};
use crate::error::NetError;
use crate::http::{Clock, SystemClock};
use crate::x509::algorithm::{
    ParsedSignatureAlgorithm, SignatureAlgorithm, read_signature_algorithm,
};
use crate::x509::certificate::Certificate;
use crate::x509::digest::DigestAlgorithm;
use crate::x509::error::X509Error;
use crate::x509::name::Name;
use crate::x509::oids;
use crate::x509::path::{PathValidator, ValidatedPath};
use crate::x509::policy::ValidationPolicy;

use super::attributes;
use super::parse::ParsedSigner;
use super::{SignedData, SignerIdentifier};

/// When the signer certificates' paths are validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValidationTime {
    /// The verifier's clock.
    Now,
    /// A caller-chosen time (for example the `genTime` of a verified
    /// time-stamp).
    At(SystemTime),
    /// Each signer's signing-time attribute (the signer's own claim; a
    /// signer without one fails).
    SigningTime,
}

/// Which signers must verify.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignerSelection {
    /// Every signer (default); at least one must exist.
    All,
    /// The signers identified by this issuer and serial number.
    IssuerAndSerialNumber {
        /// The issuer.
        issuer: Name,
        /// The serial number (unsigned magnitude).
        serial: Vec<u8>,
    },
    /// The signers whose certificate has this subject key identifier.
    SubjectKeyIdentifier(Vec<u8>),
    /// The signers whose certificate is this one.
    Certificate(Certificate),
}

/// One verified signer.
#[derive(Debug, Clone)]
pub struct VerifiedSigner {
    index: usize,
    certificate: Certificate,
    path: ValidatedPath,
    signing_time: Option<SystemTime>,
    algorithm: SignatureAlgorithm,
}

impl VerifiedSigner {
    /// The signer's position in `signerInfos`.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The signer certificate.
    pub fn certificate(&self) -> &Certificate {
        &self.certificate
    }

    /// The validated path of the signer certificate (with the revocation
    /// status of each certificate).
    pub fn path(&self) -> &ValidatedPath {
        &self.path
    }

    /// The signing-time attribute (the signer's claim), if present.
    pub fn signing_time(&self) -> Option<SystemTime> {
        self.signing_time
    }

    /// The signature algorithm.
    pub fn signature_algorithm(&self) -> SignatureAlgorithm {
        self.algorithm
    }
}

/// What a successful verification established.
#[derive(Debug, Clone)]
pub struct VerifiedSignedData {
    content_type: String,
    content: Vec<u8>,
    signers: Vec<VerifiedSigner>,
}

impl VerifiedSignedData {
    /// The content type (dotted OID).
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// The signed content (the encapsulated one, or the detached content
    /// the caller supplied).
    pub fn content(&self) -> &[u8] {
        &self.content
    }

    /// The verified signers.
    pub fn signers(&self) -> &[VerifiedSigner] {
        &self.signers
    }
}

/// Map a `SignerInfo` signature algorithm (which may be a bare
/// `rsaEncryption` or `id-ecPublicKey`, the hash then coming from the
/// digest algorithm) to a signature algorithm.
pub(crate) fn signer_signature_algorithm(
    algorithm_der: &[u8],
    digest: DigestAlgorithm,
) -> Result<ParsedSignatureAlgorithm, X509Error> {
    let bad =
        |e: crate::asn1::Asn1Error| X509Error::malformed("signature algorithm", e.to_string());
    let mut r = Reader::new(algorithm_der, Rules::Der);
    let mut seq = r.sequence("AlgorithmIdentifier").map_err(bad)?;
    let oid = seq.oid("algorithm").map_err(bad)?;
    let plain = |algorithm| ParsedSignatureAlgorithm {
        algorithm,
        pss_salt: None,
    };
    if oid == oids::RSA_ENCRYPTION {
        if !seq.is_empty() {
            seq.null("rsaEncryption parameters").map_err(bad)?;
        }
        seq.finish("AlgorithmIdentifier").map_err(bad)?;
        return Ok(plain(match digest {
            DigestAlgorithm::Sha1 => SignatureAlgorithm::LegacyRsaPkcs1Sha1,
            DigestAlgorithm::Sha256 => SignatureAlgorithm::RsaPkcs1Sha256,
            DigestAlgorithm::Sha384 => SignatureAlgorithm::RsaPkcs1Sha384,
            DigestAlgorithm::Sha512 => SignatureAlgorithm::RsaPkcs1Sha512,
            DigestAlgorithm::Shake256 => {
                return Err(X509Error::UnsupportedAlgorithm {
                    what: "signature",
                    oid: "rsaEncryption with SHAKE256".to_string(),
                });
            }
        }));
    }
    if oid == oids::EC_PUBLIC_KEY {
        return Ok(plain(match digest {
            DigestAlgorithm::Sha1 => SignatureAlgorithm::LegacyEcdsaSha1,
            DigestAlgorithm::Sha256 => SignatureAlgorithm::EcdsaSha256,
            DigestAlgorithm::Sha384 => SignatureAlgorithm::EcdsaSha384,
            DigestAlgorithm::Sha512 => SignatureAlgorithm::EcdsaSha512,
            DigestAlgorithm::Shake256 => {
                return Err(X509Error::UnsupportedAlgorithm {
                    what: "signature",
                    oid: "ecPublicKey with SHAKE256 (use id-ecdsa-with-shake256)".to_string(),
                });
            }
        }));
    }
    read_signature_algorithm(&mut Reader::new(algorithm_der, Rules::Der))
}

/// RFC 9882 Table 1 (SHA-2 and SHAKE256 rows): the digests suitable for
/// each ML-DSA parameter set.
pub(super) fn ml_dsa_digest_ok(algorithm: SignatureAlgorithm, digest: DigestAlgorithm) -> bool {
    match algorithm {
        SignatureAlgorithm::MlDsa44 => digest != DigestAlgorithm::Sha1,
        SignatureAlgorithm::MlDsa65 => {
            matches!(
                digest,
                DigestAlgorithm::Sha384 | DigestAlgorithm::Sha512 | DigestAlgorithm::Shake256
            )
        }
        SignatureAlgorithm::MlDsa87 => {
            matches!(digest, DigestAlgorithm::Sha512 | DigestAlgorithm::Shake256)
        }
        _ => true,
    }
}

/// The verifier: a path validator, a validation policy, the validation
/// time and the signer selection.
///
/// ```
/// use legalis_net::x509::cms::{CmsVerifier, ValidationTime};
/// use legalis_net::x509::{Certificate, PathValidator, Purpose, RevocationPolicy, ValidationPolicy};
///
/// # let pki = legalis_net::test_util::TestPki::generate()?;
/// let anchor = Certificate::from_pem(pki.ca_pem().as_bytes())?;
/// let validator = PathValidator::builder().trust_anchor(anchor).build()?;
/// let policy = ValidationPolicy::builder(Purpose::document_signing())
///     .revocation(RevocationPolicy::IfAvailable)
///     .build()?;
/// let verifier = CmsVerifier::new(validator, policy).validation_time(ValidationTime::SigningTime);
/// # drop(verifier);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct CmsVerifier {
    validator: PathValidator,
    policy: ValidationPolicy,
    time: ValidationTime,
    selection: SignerSelection,
    clock: Arc<dyn Clock>,
    require_signed_attributes: bool,
    require_signing_certificate: bool,
}

impl fmt::Debug for CmsVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CmsVerifier")
            .field("policy", &self.policy)
            .field("time", &self.time)
            .field("selection", &self.selection)
            .finish_non_exhaustive()
    }
}

/// A signer whose signature verified, before path validation.
struct Checked {
    index: usize,
    certificate: Certificate,
    time: SystemTime,
    signing_time: Option<SystemTime>,
    algorithm: SignatureAlgorithm,
}

impl CmsVerifier {
    /// A verifier validating paths with `validator` under `policy`, at the
    /// verifier's clock time, for every signer.
    pub fn new(validator: PathValidator, policy: ValidationPolicy) -> Self {
        Self {
            validator,
            policy,
            time: ValidationTime::Now,
            selection: SignerSelection::All,
            clock: Arc::new(SystemClock),
            require_signed_attributes: false,
            require_signing_certificate: false,
        }
    }

    /// When paths are validated (default [`ValidationTime::Now`]).
    #[must_use]
    pub fn validation_time(mut self, time: ValidationTime) -> Self {
        self.time = time;
        self
    }

    /// Which signers must verify (default [`SignerSelection::All`]).
    #[must_use]
    pub fn select(mut self, selection: SignerSelection) -> Self {
        self.selection = selection;
        self
    }

    /// The clock for [`ValidationTime::Now`] (default: system time).
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Refuse signers without signed attributes (RFC 5652 allows them
    /// for `id-data` content).
    #[must_use]
    pub fn require_signed_attributes(mut self) -> Self {
        self.require_signed_attributes = true;
        self
    }

    /// Refuse signers without the ESS signing-certificate attribute (v1,
    /// RFC 2634, or v2, RFC 5035). Without it the signature covers the key
    /// but not the certificate: a certificate of the same issuer for the
    /// same key with another extended key usage, subject or policy can be
    /// substituted and is then validated instead. Recommended whenever the
    /// caller relies on the certificate's purpose or identity rather than
    /// on the key alone. Implies signed attributes.
    #[must_use]
    pub fn require_signing_certificate(mut self) -> Self {
        self.require_signing_certificate = true;
        self
    }

    /// Verify `message`; `detached_content` is the content of a detached
    /// signature (and must be `None` when the content is encapsulated).
    /// CRLs may be fetched when the validator fetches.
    ///
    /// # Errors
    ///
    /// [`X509Error::Content`], [`X509Error::NoMatchingSigner`],
    /// [`X509Error::SignerNotFound`], [`X509Error::SignedAttributes`],
    /// [`X509Error::SigningCertificateMismatch`], or
    /// [`X509Error::Signer`] wrapping the signature or path failure of a
    /// signer.
    pub async fn verify(
        &self,
        message: &SignedData,
        detached_content: Option<&[u8]>,
    ) -> Result<VerifiedSignedData, NetError> {
        let (content, checked) = self.check_signatures(message, detached_content)?;
        let mut signers = Vec::with_capacity(checked.len());
        for c in checked {
            let path = self
                .validator
                .validate_inner(
                    &c.certificate,
                    message.certificates(),
                    message.crls(),
                    c.time,
                    &self.policy,
                    true,
                )
                .await
                .map_err(|e| X509Error::Signer {
                    signer: c.index,
                    source: Box::new(e),
                })?;
            signers.push(Self::verified(c, path));
        }
        Ok(VerifiedSignedData {
            content_type: message.content_type(),
            content,
            signers,
        })
    }

    /// Like [`CmsVerifier::verify`] without network access.
    ///
    /// # Errors
    ///
    /// As [`CmsVerifier::verify`].
    pub fn verify_offline(
        &self,
        message: &SignedData,
        detached_content: Option<&[u8]>,
    ) -> Result<VerifiedSignedData, NetError> {
        let (content, checked) = self.check_signatures(message, detached_content)?;
        let mut signers = Vec::with_capacity(checked.len());
        for c in checked {
            let path = self
                .validator
                .validate_sync(
                    &c.certificate,
                    message.certificates(),
                    message.crls(),
                    c.time,
                    &self.policy,
                )
                .map_err(|e| X509Error::Signer {
                    signer: c.index,
                    source: Box::new(e),
                })?;
            signers.push(Self::verified(c, path));
        }
        Ok(VerifiedSignedData {
            content_type: message.content_type(),
            content,
            signers,
        })
    }

    fn verified(c: Checked, path: ValidatedPath) -> VerifiedSigner {
        VerifiedSigner {
            index: c.index,
            certificate: c.certificate,
            path,
            signing_time: c.signing_time,
            algorithm: c.algorithm,
        }
    }

    fn selected(&self, id: &SignerIdentifier, certificate: Option<&Certificate>) -> bool {
        match &self.selection {
            SignerSelection::All => true,
            SignerSelection::IssuerAndSerialNumber { issuer, serial } => match id {
                SignerIdentifier::IssuerAndSerialNumber {
                    issuer: i,
                    serial: s,
                } => i.matches(issuer) && s == serial,
                SignerIdentifier::SubjectKeyIdentifier(_) => certificate.is_some_and(|c| {
                    c.issuer().matches(issuer) && c.serial_number() == serial.as_slice()
                }),
            },
            SignerSelection::SubjectKeyIdentifier(key_id) => match id {
                SignerIdentifier::SubjectKeyIdentifier(k) => k == key_id,
                SignerIdentifier::IssuerAndSerialNumber { .. } => certificate
                    .is_some_and(|c| c.subject_key_identifier() == Some(key_id.as_slice())),
            },
            SignerSelection::Certificate(wanted) => {
                id.matches(wanted) || certificate.is_some_and(|c| c == wanted)
            }
        }
    }

    fn find_certificate(&self, message: &SignedData, id: &SignerIdentifier) -> Option<Certificate> {
        message
            .certificates()
            .iter()
            .chain(self.validator.known_certificates())
            .find(|c| id.matches(c))
            .cloned()
    }

    /// Everything but path validation, for every selected signer.
    fn check_signatures(
        &self,
        message: &SignedData,
        detached_content: Option<&[u8]>,
    ) -> Result<(Vec<u8>, Vec<Checked>), X509Error> {
        let content = match (message.content(), detached_content) {
            (Some(content), None) => content.to_vec(),
            (None, Some(content)) => content.to_vec(),
            (Some(_), Some(_)) => {
                return Err(X509Error::content(
                    "the message encapsulates its content; do not pass it again",
                ));
            }
            (None, None) => {
                return Err(X509Error::content(
                    "detached signature: the signed content must be supplied",
                ));
            }
        };
        let parsed = message.parsed();
        if parsed.signers.is_empty() {
            return Err(X509Error::NoMatchingSigner);
        }
        let mut checked = Vec::new();
        for (index, (signer, id)) in parsed.signers.iter().zip(message.signers()).enumerate() {
            let certificate = self.find_certificate(message, id);
            if !self.selected(id, certificate.as_ref()) {
                continue;
            }
            let certificate = certificate.ok_or(X509Error::SignerNotFound { signer: index })?;
            checked.push(self.check_signer(
                index,
                signer,
                certificate,
                &parsed.content_type,
                &content,
            )?);
        }
        if checked.is_empty() {
            return Err(X509Error::NoMatchingSigner);
        }
        Ok((content, checked))
    }

    fn check_signer(
        &self,
        index: usize,
        signer: &ParsedSigner,
        certificate: Certificate,
        content_type: &[u8],
        content: &[u8],
    ) -> Result<Checked, X509Error> {
        let wrap = |e: X509Error| X509Error::Signer {
            signer: index,
            source: Box::new(e),
        };
        let attribute_error = |reason: String| X509Error::SignedAttributes {
            signer: index,
            reason,
        };
        let algorithms = self.policy.algorithms();
        let digest = DigestAlgorithm::from_oid(&signer.digest_algorithm).ok_or_else(|| {
            wrap(X509Error::unsupported_algorithm(
                "digest",
                &signer.digest_algorithm,
            ))
        })?;
        let algorithm =
            signer_signature_algorithm(&signer.signature_algorithm, digest).map_err(wrap)?;

        let (signed_message, signing_time) = match &signer.signed_attributes {
            Some(raw) => {
                algorithms.check_digest(digest).map_err(wrap)?;
                if !ml_dsa_digest_ok(algorithm.algorithm, digest) {
                    return Err(wrap(X509Error::refused(format!(
                        "{} is too weak a digest for {} (RFC 9882 Table 1)",
                        digest.name(),
                        algorithm.algorithm
                    ))));
                }
                let (attrs, signed) = attributes::parse(raw).map_err(attribute_error)?;
                if attrs.content_type != content_type {
                    return Err(attribute_error(
                        "the content-type attribute differs from the encapsulated content type"
                            .to_string(),
                    ));
                }
                let digest_value = digest
                    .digest(content)
                    .map_err(|e| attribute_error(e.to_string()))?;
                if attrs.message_digest != digest_value {
                    return Err(attribute_error(
                        "the message-digest attribute does not match the content".to_string(),
                    ));
                }
                let mismatch = |reason: String| X509Error::SigningCertificateMismatch {
                    signer: index,
                    reason,
                };
                match (&attrs.signing_certificate_v2, &attrs.signing_certificate_v1) {
                    (Some(v2), _) => attributes::check_signing_certificate(v2, true, &certificate)
                        .map_err(mismatch)?,
                    (None, Some(v1)) => {
                        attributes::check_signing_certificate(v1, false, &certificate)
                            .map_err(mismatch)?;
                    }
                    (None, None) => {
                        if self.require_signing_certificate {
                            return Err(attribute_error(
                                "no signing-certificate attribute (required)".to_string(),
                            ));
                        }
                    }
                }
                if let Some(protection) = &attrs.algorithm_protection {
                    attributes::check_algorithm_protection(
                        protection,
                        &signer.digest_algorithm,
                        &signer.signature_algorithm,
                    )
                    .map_err(attribute_error)?;
                }
                (signed, attrs.signing_time)
            }
            None => {
                if self.require_signed_attributes || self.require_signing_certificate {
                    return Err(attribute_error("no signed attributes".to_string()));
                }
                if content_type != oids::DATA {
                    return Err(attribute_error(
                        "signed attributes are required for content other than id-data".to_string(),
                    ));
                }
                (content.to_vec(), None)
            }
        };
        certificate
            .public_key()
            .verify(algorithm, &signed_message, &signer.signature, algorithms)
            .map_err(wrap)?;
        let time = match self.time {
            ValidationTime::Now => self.clock.wall_time(),
            ValidationTime::At(time) => time,
            ValidationTime::SigningTime => signing_time.ok_or_else(|| {
                attribute_error("no signing-time attribute to validate at".to_string())
            })?,
        };
        Ok(Checked {
            index,
            certificate,
            time,
            signing_time,
            algorithm: algorithm.algorithm,
        })
    }
}
