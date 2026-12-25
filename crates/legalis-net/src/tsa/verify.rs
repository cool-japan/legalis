//! Verification of time-stamp tokens: imprint and nonce, the CMS signed
//! attributes and signature, the ESS signing-certificate binding, the
//! signer's time-stamping purpose, and the certificate chain at `genTime`.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use crate::asn1::{Asn1Error, Class, Reader, Rules, Tag, unsigned_magnitude};
use crate::error::NetError;
use crate::http::{Clock, SystemClock};
use crate::x509;

use super::cert::Certificate;
use super::error::TsaError;
use super::hash::{DigestAlgorithm, MessageImprint, read_digest_algorithm};
use super::oids;
use super::signature;
use super::token::{SignerId, TimeStampToken, signer_digest};

/// Builder for [`TimeStampVerifier`].
#[derive(Debug, Clone)]
pub struct TimeStampVerifierBuilder {
    anchors: Vec<Vec<u8>>,
    intermediates: Vec<Vec<u8>>,
    tolerance: Option<Duration>,
    clock: Arc<dyn Clock>,
    crls: Vec<x509::Crl>,
    revocation: Option<x509::RevocationPolicy>,
}

impl TimeStampVerifierBuilder {
    /// Trust `der` (a CA or the TSA certificate itself) as a trust anchor.
    pub fn trust_anchor_der(mut self, der: impl Into<Vec<u8>>) -> Self {
        self.anchors.push(der.into());
        self
    }

    /// Trust every certificate in `pem` as a trust anchor.
    ///
    /// # Errors
    ///
    /// [`NetError::Pem`] for malformed PEM, [`NetError::NoCertificatesInPem`]
    /// when there is no certificate.
    pub fn trust_anchors_pem(mut self, pem: &[u8]) -> Result<Self, NetError> {
        let certs = CertificateDer::pem_slice_iter(pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(NetError::Pem)?;
        if certs.is_empty() {
            return Err(NetError::NoCertificatesInPem);
        }
        self.anchors.extend(certs.into_iter().map(|c| c.to_vec()));
        Ok(self)
    }

    /// An extra certificate (an intermediate CA, or the TSA certificate
    /// for tokens issued without certificates) used to find the signer and
    /// build the chain. It is not trusted by itself.
    pub fn certificate_der(mut self, der: impl Into<Vec<u8>>) -> Self {
        self.intermediates.push(der.into());
        self
    }

    /// Reject fresh tokens whose `genTime` is further than `tolerance`
    /// from the clock (default 5 minutes). Applies only to tokens the
    /// [`super::TsaClient`] just obtained, never to stored tokens.
    pub fn gen_time_tolerance(mut self, tolerance: Duration) -> Self {
        self.tolerance = Some(tolerance);
        self
    }

    /// Do not compare `genTime` with the clock at all.
    pub fn no_gen_time_tolerance(mut self) -> Self {
        self.tolerance = None;
        self
    }

    /// How the revocation of the TSA's certificates is checked, at the
    /// token's `genTime`, with the CRLs given to [`Self::crl`]. Without
    /// this call nothing is checked and [`VerifiedTimeStamp::revocation`]
    /// reports [`x509::RevocationStatus::NotChecked`].
    ///
    /// A certificate revoked after `genTime` for a reason that does not
    /// question its key keeps its older tokens valid; one revoked for a key
    /// compromise, or without a reason, does not (RFC 3161 section 4).
    pub fn revocation(mut self, policy: x509::RevocationPolicy) -> Self {
        self.revocation = Some(policy);
        self
    }

    /// A CRL of a CA of the TSA. Needs a [`Self::revocation`] policy.
    pub fn crl(mut self, crl: x509::Crl) -> Self {
        self.crls.push(crl);
        self
    }

    /// Several CRLs, as [`Self::crl`].
    pub fn crls(mut self, crls: impl IntoIterator<Item = x509::Crl>) -> Self {
        self.crls.extend(crls);
        self
    }

    /// The clock for the `genTime` tolerance and for refusing CRLs issued
    /// in the future (default: system time).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Build the verifier.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without a trust anchor, or with CRLs but
    /// no [`Self::revocation`] policy that uses them; [`TsaError::CertificateChain`] (inside [`NetError::Tsa`]) when an
    /// anchor is not a usable certificate.
    pub fn build(self) -> Result<TimeStampVerifier, NetError> {
        if self.anchors.is_empty() {
            return Err(NetError::not_configured("time-stamp trust anchors"));
        }
        let revocation = self.revocation.unwrap_or(x509::RevocationPolicy::None);
        if !self.crls.is_empty() && revocation == x509::RevocationPolicy::None {
            return Err(NetError::not_configured(
                "time-stamp revocation policy (CRLs were given)",
            ));
        }
        let mut anchors = Vec::with_capacity(self.anchors.len());
        for der in &self.anchors {
            anchors.push(x509::Certificate::parse(der).map_err(|e| {
                TsaError::CertificateChain {
                    reason: format!("unusable trust anchor: {e}"),
                }
            })?);
        }
        // Configured certificates that do not parse cannot be part of a
        // path; they are still candidates for the signer search.
        let intermediates = self
            .intermediates
            .iter()
            .filter_map(|d| x509::Certificate::parse(d).ok());
        let validator = x509::PathValidator::builder()
            .trust_anchors(anchors)
            .intermediates(intermediates)
            .crls(self.crls)
            .clock(Arc::clone(&self.clock))
            .build()?;
        Ok(TimeStampVerifier {
            validator,
            anchors: self.anchors,
            intermediates: self.intermediates,
            tolerance: self.tolerance,
            clock: self.clock,
            revocation,
        })
    }
}

/// Checks time-stamp tokens against caller-configured trust anchors.
///
/// A token passes when all of the following hold (RFC 3161, RFC 5652,
/// RFC 5035):
///
/// 1. its message imprint equals the expected one (and, for a fresh
///    response, its nonce and policy equal the request's);
/// 2. the signed attributes contain exactly one content-type
///    (`id-ct-TSTInfo`) and one message-digest equal to the hash of the
///    `TSTInfo`, plus an ESS signing-certificate (v2 or v1) whose first
///    entry identifies the signer certificate by hash (and issuer and
///    serial, when given);
/// 3. the signature over the signed attributes verifies with the signer
///    certificate's key (RSA PKCS #1 v1.5 and RSASSA-PSS, ECDSA P-256 /
///    P-384 / P-521, Ed25519, ML-DSA-44 / 65 / 87);
/// 4. the signer certificate has a critical extended key usage containing
///    only `id-kp-timeStamping`, and chains to a trust anchor with every
///    certificate valid at `genTime` (RFC 5280 path validation by
///    [`crate::x509::PathValidator`]), none of them revoked under the
///    policy of [`TimeStampVerifierBuilder::revocation`];
/// 5. for fresh tokens, `genTime` is within the tolerance of the clock.
///
/// Without a revocation policy, revocation is not checked and
/// [`VerifiedTimeStamp::revocation`] says so.
///
/// ```
/// use legalis_net::tsa::TimeStampVerifier;
/// use legalis_net::test_util::tsa::MockTsa;
///
/// let tsa = MockTsa::start()?;
/// let verifier = TimeStampVerifier::builder().trust_anchor_der(tsa.ca_der()).build()?;
/// # drop(verifier);
/// // Without a trust anchor nothing could ever verify: refused.
/// assert!(TimeStampVerifier::builder().build().is_err_and(|e| e.is_not_configured()));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct TimeStampVerifier {
    validator: x509::PathValidator,
    anchors: Vec<Vec<u8>>,
    intermediates: Vec<Vec<u8>>,
    tolerance: Option<Duration>,
    clock: Arc<dyn Clock>,
    revocation: x509::RevocationPolicy,
}

impl fmt::Debug for TimeStampVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TimeStampVerifier")
            .field("anchors", &self.anchors.len())
            .field("certificates", &self.intermediates.len())
            .field("tolerance", &self.tolerance)
            .field("revocation", &self.revocation)
            .finish_non_exhaustive()
    }
}

/// What a successful verification established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedTimeStamp {
    gen_time: SystemTime,
    accuracy: Option<Duration>,
    policy: String,
    serial: Vec<u8>,
    imprint: MessageImprint,
    signer_certificate: Vec<u8>,
    revocation: Vec<x509::RevocationStatus>,
}

impl VerifiedTimeStamp {
    /// The verified time.
    pub fn gen_time(&self) -> SystemTime {
        self.gen_time
    }

    /// The stated accuracy of the time.
    pub fn accuracy(&self) -> Option<Duration> {
        self.accuracy
    }

    /// The TSA policy (dotted OID).
    pub fn policy(&self) -> &str {
        &self.policy
    }

    /// The token serial number.
    pub fn serial_number(&self) -> &[u8] {
        &self.serial
    }

    /// The time-stamped imprint.
    pub fn message_imprint(&self) -> &MessageImprint {
        &self.imprint
    }

    /// The DER certificate that signed the token.
    pub fn signer_certificate(&self) -> &[u8] {
        &self.signer_certificate
    }

    /// The revocation status of each certificate of the signer's path, from
    /// the signer up, without the trust anchor (empty when the signer
    /// certificate is itself an anchor).
    /// [`x509::RevocationStatus::NotChecked`] throughout when the verifier
    /// has no [`TimeStampVerifierBuilder::revocation`] policy.
    pub fn revocation(&self) -> &[x509::RevocationStatus] {
        &self.revocation
    }
}

fn attribute_error(reason: impl Into<String>) -> TsaError {
    TsaError::SignedAttributes {
        reason: reason.into(),
    }
}

fn binding_error(reason: impl Into<String>) -> TsaError {
    TsaError::SigningCertificateMismatch {
        reason: reason.into(),
    }
}

/// The signed attributes this verifier interprets.
struct SignedAttributes<'a> {
    content_type: &'a [u8],
    message_digest: &'a [u8],
    signing_certificate_v2: Option<&'a [u8]>,
    signing_certificate_v1: Option<&'a [u8]>,
}

fn parse_attributes(raw: &[u8]) -> Result<SignedAttributes<'_>, TsaError> {
    let parse = || -> Result<SignedAttributes<'_>, Asn1Error> {
        let mut outer = Reader::new(raw, Rules::Der);
        let mut set = outer.constructed(Tag::context(0, true), "signedAttrs")?;
        outer.finish("signedAttrs")?;
        let mut seen: Vec<&[u8]> = Vec::new();
        let (mut content_type, mut message_digest, mut v2, mut v1) = (None, None, None, None);
        while !set.is_empty() {
            let mut attribute = set.sequence("Attribute")?;
            let kind = attribute.oid("attrType")?;
            if seen.contains(&kind) {
                return Err(set.error("an attribute appears twice"));
            }
            seen.push(kind);
            let mut values = attribute.constructed(Tag::SET, "attrValues")?;
            attribute.finish("Attribute")?;
            let value = values.read_tlv()?;
            let single = values.is_empty();
            let target = match kind {
                k if k == oids::ATTR_CONTENT_TYPE => &mut content_type,
                k if k == oids::ATTR_MESSAGE_DIGEST => &mut message_digest,
                k if k == oids::ATTR_SIGNING_CERTIFICATE_V2 => &mut v2,
                k if k == oids::ATTR_SIGNING_CERTIFICATE => &mut v1,
                _ => continue,
            };
            if !single {
                return Err(set.error("an attribute has more than one value"));
            }
            *target = Some(value);
        }
        let content_type = content_type.ok_or_else(|| set.error("no content-type attribute"))?;
        let message_digest =
            message_digest.ok_or_else(|| set.error("no message-digest attribute"))?;
        if content_type.tag != Tag::OID || message_digest.tag != Tag::OCTET_STRING {
            return Err(set.error("content-type or message-digest has the wrong type"));
        }
        Ok(SignedAttributes {
            content_type: content_type.content,
            message_digest: message_digest.content,
            signing_certificate_v2: v2.map(|t| t.raw),
            signing_certificate_v1: v1.map(|t| t.raw),
        })
    };
    parse().map_err(|e| attribute_error(e.to_string()))
}

/// `(hash algorithm, certHash, (issuer Name, serial number))` of an
/// `ESSCertID` / `ESSCertIDv2`.
type EssCertId = (DigestAlgorithm, Vec<u8>, Option<(Vec<u8>, Vec<u8>)>);

/// Check the first `ESSCertID` / `ESSCertIDv2` against `signer`.
fn check_signing_certificate(
    value: &[u8],
    v2: bool,
    signer: &Certificate<'_>,
) -> Result<(), TsaError> {
    let parse = || -> Result<EssCertId, Asn1Error> {
        let mut outer = Reader::new(value, Rules::Der);
        let mut signing_certificate = outer.sequence("SigningCertificate")?;
        let mut certs = signing_certificate.sequence("certs")?;
        let mut first = certs.sequence("ESSCertID")?;
        let algorithm = if v2 && first.peek_tag() == Some(Tag::SEQUENCE) {
            let oid = read_digest_algorithm(&mut first)?;
            DigestAlgorithm::from_oid(oid)
                .ok_or_else(|| first.error("unsupported certHash algorithm"))?
        } else if v2 {
            DigestAlgorithm::Sha256
        } else {
            DigestAlgorithm::Sha1
        };
        let hash = first.octets(Tag::OCTET_STRING, "certHash")?.to_vec();
        let issuer_serial = if first.is_empty() {
            None
        } else {
            let mut is = first.sequence("IssuerSerial")?;
            let mut names = is.sequence("GeneralNames")?;
            let mut directory = None;
            while !names.is_empty() {
                let name = names.read_tlv()?;
                if name.tag.class == Class::Context && name.tag.number == 4 && name.tag.constructed
                {
                    let mut inner = names.enter(&name)?;
                    directory = Some(inner.expect(Tag::SEQUENCE, "directoryName")?.raw.to_vec());
                    inner.finish("directoryName")?;
                }
            }
            let serial = is.integer_bytes(Tag::INTEGER, "serialNumber")?.to_vec();
            is.finish("IssuerSerial")?;
            let directory =
                directory.ok_or_else(|| first.error("IssuerSerial without a directory name"))?;
            Some((directory, serial))
        };
        first.finish("ESSCertID")?;
        Ok((algorithm, hash, issuer_serial))
    };
    let (algorithm, hash, issuer_serial) =
        parse().map_err(|e| binding_error(format!("malformed attribute: {e}")))?;
    let actual = algorithm
        .digest(signer.der)
        .map_err(|e| binding_error(e.to_string()))?;
    if actual != hash {
        return Err(binding_error("the certificate hash differs"));
    }
    if let Some((issuer, serial)) = issuer_serial
        && (issuer.as_slice() != signer.issuer || serial.as_slice() != signer.serial)
    {
        return Err(binding_error("issuer and serial number differ"));
    }
    Ok(())
}

impl TimeStampVerifier {
    /// Start configuring a verifier.
    pub fn builder() -> TimeStampVerifierBuilder {
        TimeStampVerifierBuilder {
            anchors: Vec::new(),
            intermediates: Vec::new(),
            tolerance: Some(Duration::from_secs(300)),
            clock: Arc::new(SystemClock),
            crls: Vec::new(),
            revocation: None,
        }
    }

    fn find_signer<'t>(&'t self, token: &'t TimeStampToken) -> Result<Certificate<'t>, TsaError> {
        let candidates = token
            .signed()
            .certificates
            .iter()
            .chain(self.intermediates.iter())
            .chain(self.anchors.iter());
        for der in candidates {
            let Ok(cert) = Certificate::parse(der) else {
                continue;
            };
            let matches = match &token.signed().signer_id {
                SignerId::IssuerSerial { issuer, serial } => {
                    cert.issuer == issuer.as_slice()
                        && unsigned_magnitude(cert.serial) == unsigned_magnitude(serial)
                }
                SignerId::KeyId(id) => cert.subject_key_id() == Some(id.as_slice()),
            };
            if matches {
                return Ok(cert);
            }
        }
        Err(TsaError::SignerNotFound)
    }

    fn check_chain(
        &self,
        token: &TimeStampToken,
        signer: &Certificate<'_>,
    ) -> Result<Vec<x509::RevocationStatus>, TsaError> {
        let carried: Vec<x509::Certificate> = token
            .signed()
            .certificates
            .iter()
            .filter(|d| d.as_slice() != signer.der)
            .filter_map(|d| x509::Certificate::parse(d).ok())
            .collect();
        let policy = x509::ValidationPolicy::builder(x509::Purpose::time_stamping())
            .revocation(self.revocation)
            .build()
            .map_err(|e| TsaError::CertificateChain {
                reason: e.to_string(),
            })?;
        match self.validator.validate_sync(
            &signer.parsed,
            &carried,
            &[],
            token.info().gen_time,
            &policy,
        ) {
            Ok(path) => Ok(path.revocation().to_vec()),
            Err(e) => Err(match e.path_error() {
                Some(path) if path.check() == x509::PathCheck::ExtendedKeyUsage => {
                    TsaError::CertificatePurpose {
                        reason: path.detail().to_string(),
                    }
                }
                Some(path) if path.check() == x509::PathCheck::Revoked => {
                    TsaError::CertificateRevoked {
                        reason: path.detail().to_string(),
                    }
                }
                Some(path) if path.check() == x509::PathCheck::RevocationUnavailable => {
                    TsaError::RevocationUnavailable {
                        reason: path.detail().to_string(),
                    }
                }
                _ => TsaError::CertificateChain {
                    reason: e.to_string(),
                },
            }),
        }
    }

    /// The full verification; `nonce` / `policy` are the request's, and
    /// `fresh` applies the `genTime` tolerance.
    pub(crate) fn verify_token(
        &self,
        token: &TimeStampToken,
        expected: &MessageImprint,
        nonce: Option<&[u8]>,
        policy: Option<&str>,
        fresh: bool,
    ) -> Result<VerifiedTimeStamp, TsaError> {
        let info = token.info();
        if &info.imprint != expected {
            return Err(TsaError::ImprintMismatch);
        }
        if let Some(requested) = nonce {
            let granted = info.nonce.as_deref().ok_or(TsaError::NonceMissing)?;
            let start = requested
                .iter()
                .position(|&b| b != 0)
                .unwrap_or(requested.len());
            let requested = &requested[start..];
            if granted != requested {
                return Err(TsaError::NonceMismatch);
            }
        }
        if let Some(requested) = policy
            && requested != info.policy
        {
            return Err(TsaError::PolicyMismatch {
                requested: requested.to_string(),
                granted: info.policy.clone(),
            });
        }

        let parts = token.signed();
        let digest = signer_digest(parts)?;
        let attributes = parse_attributes(&parts.signed_attributes)?;
        if attributes.content_type != oids::CT_TST_INFO {
            return Err(attribute_error(
                "the content-type attribute is not id-ct-TSTInfo",
            ));
        }
        let content_digest = digest
            .digest(&parts.content)
            .map_err(|e| attribute_error(e.to_string()))?;
        if attributes.message_digest != content_digest.as_slice() {
            return Err(attribute_error(
                "the message-digest attribute does not match the TSTInfo",
            ));
        }

        let signer = self.find_signer(token)?;
        match (
            attributes.signing_certificate_v2,
            attributes.signing_certificate_v1,
        ) {
            (Some(v2), _) => check_signing_certificate(v2, true, &signer)?,
            (None, Some(v1)) => check_signing_certificate(v1, false, &signer)?,
            (None, None) => {
                return Err(binding_error(
                    "no ESS signing-certificate attribute (RFC 3161 section 2.4.2)",
                ));
            }
        }

        // The signature covers the DER SET OF attributes: the received
        // bytes with the [0] IMPLICIT tag replaced by SET.
        let mut signed_bytes = parts.signed_attributes.clone();
        if let Some(first) = signed_bytes.first_mut() {
            *first = 0x31;
        }
        signature::verify(
            &signer,
            &parts.signature_algorithm,
            parts.signature_parameters.as_deref(),
            digest,
            &signed_bytes,
            &parts.signature,
        )?;

        signer.check_time_stamping_purpose()?;
        let revocation = self.check_chain(token, &signer)?;

        if fresh && let Some(tolerance) = self.tolerance {
            let now = self.clock.wall_time();
            let skew = match info.gen_time.duration_since(now) {
                Ok(ahead) => ahead,
                Err(behind) => behind.duration(),
            };
            if skew > tolerance {
                return Err(TsaError::GenTimeOutOfTolerance {
                    gen_time: info.gen_time,
                    now,
                    tolerance,
                });
            }
        }
        Ok(VerifiedTimeStamp {
            gen_time: info.gen_time,
            accuracy: info.accuracy,
            policy: info.policy.clone(),
            serial: info.serial.clone(),
            imprint: info.imprint.clone(),
            signer_certificate: signer.der.to_vec(),
            revocation,
        })
    }
}
