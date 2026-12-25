//! `TimeStampToken` (RFC 3161 section 2.4.2): a CMS `SignedData` whose
//! encapsulated content is a DER `TSTInfo`.

use std::fmt;
use std::time::{Duration, SystemTime};

use crate::asn1::{
    Asn1Error, Class, Oid, Reader, Rules, Tag, integer_to_i64, parse_generalized_time,
    unsigned_magnitude,
};
use crate::error::NetError;

use super::error::TsaError;
use super::hash::{DigestAlgorithm, MessageImprint, read_digest_algorithm};
use super::oids;
use super::signature::read_algorithm;
use super::verify::{TimeStampVerifier, VerifiedTimeStamp};

/// Largest token accepted.
pub(crate) const MAX_TOKEN_SIZE: usize = 1024 * 1024;

/// How the `SignerInfo` names its certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SignerId {
    IssuerSerial { issuer: Vec<u8>, serial: Vec<u8> },
    KeyId(Vec<u8>),
}

/// The parts of the CMS `SignedData` the verifier needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignedParts {
    /// The DER `TSTInfo` (eContent).
    pub(crate) content: Vec<u8>,
    /// Certificates carried in the token (DER).
    pub(crate) certificates: Vec<Vec<u8>>,
    pub(crate) signer_id: SignerId,
    /// `SignerInfo.digestAlgorithm` (OID contents).
    pub(crate) digest_algorithm: Vec<u8>,
    /// The `signedAttrs` element as received, tag `[0]` included.
    pub(crate) signed_attributes: Vec<u8>,
    pub(crate) signature_algorithm: Vec<u8>,
    pub(crate) signature_parameters: Option<Vec<u8>>,
    pub(crate) signature: Vec<u8>,
}

/// The fields of `TSTInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TstInfo {
    pub(crate) policy: String,
    pub(crate) imprint: MessageImprint,
    pub(crate) serial: Vec<u8>,
    pub(crate) gen_time: SystemTime,
    pub(crate) accuracy: Option<Duration>,
    pub(crate) ordering: bool,
    /// Magnitude of the nonce (no leading zero octets).
    pub(crate) nonce: Option<Vec<u8>>,
}

/// A time-stamp token: the DER bytes and the parsed `TSTInfo`.
///
/// Parsing checks the structure only. Nothing in a token is trustworthy
/// until [`TimeStampToken::verify`] (or [`super::TsaClient`], which
/// verifies every token it returns) has checked the signature, the signer
/// certificate and the message imprint.
///
/// Store [`TimeStampToken::as_der`] next to the time-stamped data; later,
/// [`TimeStampToken::from_der`] and [`TimeStampToken::verify`] prove that
/// the data existed at [`TimeStampToken::gen_time`].
#[derive(Clone, PartialEq, Eq)]
pub struct TimeStampToken {
    der: Vec<u8>,
    signed: SignedParts,
    info: TstInfo,
}

impl fmt::Debug for TimeStampToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TimeStampToken")
            .field("gen_time", &self.info.gen_time)
            .field("policy", &self.info.policy)
            .field("serial", &hex::encode(&self.info.serial))
            .field("imprint_algorithm", &self.info.imprint.algorithm())
            .field("der_len", &self.der.len())
            .finish_non_exhaustive()
    }
}

fn malformed(e: Asn1Error) -> TsaError {
    TsaError::malformed(e.to_string())
}

impl TimeStampToken {
    /// Parse a DER `TimeStampToken` (a CMS `ContentInfo`).
    ///
    /// # Errors
    ///
    /// [`TsaError::Malformed`] (inside [`NetError::Tsa`]) for anything that
    /// is not a single-signer `SignedData` over a `TSTInfo`;
    /// [`TsaError::UnsupportedAlgorithm`] for an unknown imprint hash.
    pub fn from_der(der: &[u8]) -> Result<Self, NetError> {
        Ok(Self::parse(der)?)
    }

    pub(crate) fn parse(der: &[u8]) -> Result<Self, TsaError> {
        if der.len() > MAX_TOKEN_SIZE {
            return Err(TsaError::malformed("token larger than 1 MiB"));
        }
        let signed = parse_signed_data(der).map_err(malformed)?;
        let info = parse_tst_info(&signed.content)?;
        Ok(Self {
            der: der.to_vec(),
            signed,
            info,
        })
    }

    /// The DER encoding, for storage.
    pub fn as_der(&self) -> &[u8] {
        &self.der
    }

    /// Take the DER encoding.
    pub fn into_der(self) -> Vec<u8> {
        self.der
    }

    /// The time at which the TSA says it created the token.
    pub fn gen_time(&self) -> SystemTime {
        self.info.gen_time
    }

    /// The TSA policy under which the token was issued (dotted OID).
    pub fn policy(&self) -> &str {
        &self.info.policy
    }

    /// The serial number (big-endian INTEGER contents).
    pub fn serial_number(&self) -> &[u8] {
        &self.info.serial
    }

    /// The time-stamped imprint.
    pub fn message_imprint(&self) -> &MessageImprint {
        &self.info.imprint
    }

    /// The nonce (big-endian magnitude), if the request carried one.
    pub fn nonce(&self) -> Option<&[u8]> {
        self.info.nonce.as_deref()
    }

    /// The accuracy of `genTime`, if the TSA stated one.
    pub fn accuracy(&self) -> Option<Duration> {
        self.info.accuracy
    }

    /// The `ordering` flag.
    pub fn ordering(&self) -> bool {
        self.info.ordering
    }

    /// The certificates carried in the token (DER); empty when the
    /// request did not ask for them.
    pub fn certificates(&self) -> &[Vec<u8>] {
        &self.signed.certificates
    }

    pub(crate) fn signed(&self) -> &SignedParts {
        &self.signed
    }

    pub(crate) fn info(&self) -> &TstInfo {
        &self.info
    }

    /// Verify the token for `expected`: the imprint, the CMS signature and
    /// signed attributes, and the signer certificate (time-stamping
    /// purpose, chain to a trust anchor of `verifier`, validity at
    /// `genTime`). For a stored token the `genTime` tolerance of the
    /// verifier is not applied: the token is old by design.
    ///
    /// # Errors
    ///
    /// A [`TsaError`] (inside [`NetError::Tsa`]) naming the first check
    /// that failed.
    pub fn verify(
        &self,
        verifier: &TimeStampVerifier,
        expected: &MessageImprint,
    ) -> Result<VerifiedTimeStamp, NetError> {
        Ok(verifier.verify_token(self, expected, None, None, false)?)
    }

    /// Like [`Self::verify`], hashing `data` with the token's own imprint
    /// algorithm.
    ///
    /// # Errors
    ///
    /// As [`Self::verify`].
    pub fn verify_data(
        &self,
        verifier: &TimeStampVerifier,
        data: &[u8],
    ) -> Result<VerifiedTimeStamp, NetError> {
        let expected = MessageImprint::of(self.info.imprint.algorithm(), data)?;
        self.verify(verifier, &expected)
    }
}

/// `ContentInfo` → `SignedData` → the single `SignerInfo`.
fn parse_signed_data(der: &[u8]) -> Result<SignedParts, Asn1Error> {
    let mut outer = Reader::new(der, Rules::Der);
    let mut content_info = outer.sequence("ContentInfo")?;
    outer.finish("TimeStampToken")?;
    if content_info.oid("contentType")? != oids::SIGNED_DATA {
        return Err(content_info.error("the token is not CMS SignedData"));
    }
    let mut explicit = content_info.constructed(Tag::context(0, true), "content")?;
    content_info.finish("ContentInfo")?;
    let mut sd = explicit.sequence("SignedData")?;
    explicit.finish("content")?;

    let version = sd.i64(Tag::INTEGER, "SignedData version")?;
    if !(1..=5).contains(&version) {
        return Err(sd.error("unsupported SignedData version"));
    }
    let mut digest_set = sd.constructed(Tag::SET, "digestAlgorithms")?;
    while !digest_set.is_empty() {
        read_digest_algorithm(&mut digest_set)?;
    }
    let mut encap = sd.sequence("encapContentInfo")?;
    if encap.oid("eContentType")? != oids::CT_TST_INFO {
        return Err(encap.error("the encapsulated content is not a TSTInfo"));
    }
    let mut econtent = encap.constructed(Tag::context(0, true), "eContent")?;
    encap.finish("encapContentInfo")?;
    let content = econtent.octets(Tag::OCTET_STRING, "eContent")?.to_vec();
    econtent.finish("eContent")?;

    let mut certificates = Vec::new();
    if let Some(tlv) = sd.optional(Tag::context(0, true))? {
        let mut set = sd.enter(&tlv)?;
        while !set.is_empty() {
            let choice = set.read_tlv()?;
            // Only X.509 certificates; attribute and other certificate
            // formats are skipped.
            if choice.tag == Tag::SEQUENCE {
                certificates.push(choice.raw.to_vec());
            }
        }
    }
    // CRLs [1]: chosen by whoever built the token; only the CRLs given to
    // the verifier count, so skip.
    sd.optional(Tag::context(1, true))?;
    let mut signer_infos = sd.constructed(Tag::SET, "signerInfos")?;
    sd.finish("SignedData")?;
    let mut signer = signer_infos.sequence("SignerInfo")?;
    if !signer_infos.is_empty() {
        return Err(signer_infos.error("a time-stamp token must have exactly one signer"));
    }

    let signer_version = signer.i64(Tag::INTEGER, "SignerInfo version")?;
    let signer_id = match signer.peek_tag() {
        Some(tag) if tag == Tag::SEQUENCE => {
            if signer_version != 1 {
                return Err(signer.error("issuerAndSerialNumber requires SignerInfo version 1"));
            }
            let mut ias = signer.sequence("issuerAndSerialNumber")?;
            let issuer = ias.expect(Tag::SEQUENCE, "issuer")?.raw.to_vec();
            let serial = ias.integer_bytes(Tag::INTEGER, "serialNumber")?.to_vec();
            ias.finish("issuerAndSerialNumber")?;
            SignerId::IssuerSerial { issuer, serial }
        }
        Some(tag) if tag == Tag::context(0, false) => {
            if signer_version != 3 {
                return Err(signer.error("subjectKeyIdentifier requires SignerInfo version 3"));
            }
            SignerId::KeyId(signer.octets(tag, "subjectKeyIdentifier")?.to_vec())
        }
        _ => return Err(signer.error("unsupported signer identifier")),
    };
    let digest_algorithm = read_digest_algorithm(&mut signer)?.to_vec();
    let signed_attributes = signer
        .optional(Tag::context(0, true))?
        .ok_or_else(|| signer.error("the SignerInfo has no signed attributes"))?
        .raw
        .to_vec();
    let (signature_algorithm, parameters) = read_algorithm(&mut signer)?;
    let signature = signer.octets(Tag::OCTET_STRING, "signature")?.to_vec();
    // Unsigned attributes [1]: ignored.
    signer.optional(Tag::context(1, true))?;
    signer.finish("SignerInfo")?;
    Ok(SignedParts {
        content,
        certificates,
        signer_id,
        digest_algorithm,
        signed_attributes,
        signature_algorithm: signature_algorithm.to_vec(),
        signature_parameters: parameters.map(<[u8]>::to_vec),
        signature,
    })
}

/// Parse a DER `TSTInfo`.
fn parse_tst_info(der: &[u8]) -> Result<TstInfo, TsaError> {
    let mut outer = Reader::new(der, Rules::Der);
    let mut info = outer.sequence("TSTInfo").map_err(malformed)?;
    outer.finish("TSTInfo").map_err(malformed)?;
    if info
        .i64(Tag::INTEGER, "TSTInfo version")
        .map_err(malformed)?
        != 1
    {
        return Err(TsaError::malformed("unsupported TSTInfo version"));
    }
    let policy = Oid::from_content(info.oid("policy").map_err(malformed)?).to_string();
    let imprint = MessageImprint::decode(&mut info)?;
    let serial = info
        .integer_bytes(Tag::INTEGER, "serialNumber")
        .map_err(malformed)?
        .to_vec();
    let time = info
        .primitive(Tag::GENERALIZED_TIME, "genTime")
        .map_err(malformed)?;
    let gen_time = parse_generalized_time(time)
        .ok_or_else(|| TsaError::malformed("genTime is not a valid DER GeneralizedTime"))?;
    let mut accuracy = None;
    if info.peek_tag() == Some(Tag::SEQUENCE) {
        let mut acc = info.sequence("accuracy").map_err(malformed)?;
        let seconds = match acc.optional(Tag::INTEGER).map_err(malformed)? {
            Some(t) => non_negative(t.content)?,
            None => 0,
        };
        let millis = match acc.optional(Tag::context(0, false)).map_err(malformed)? {
            Some(t) => bounded(t.content, 1, 999)?,
            None => 0,
        };
        let micros = match acc.optional(Tag::context(1, false)).map_err(malformed)? {
            Some(t) => bounded(t.content, 1, 999)?,
            None => 0,
        };
        acc.finish("accuracy").map_err(malformed)?;
        accuracy = Some(
            Duration::from_secs(seconds)
                + Duration::from_millis(millis)
                + Duration::from_micros(micros),
        );
    }
    let ordering = if info.peek_tag() == Some(Tag::BOOLEAN) {
        info.boolean(Tag::BOOLEAN, "ordering").map_err(malformed)?
    } else {
        false
    };
    let nonce = match info.optional(Tag::INTEGER).map_err(malformed)? {
        Some(t) => Some(
            unsigned_magnitude(t.content)
                .ok_or_else(|| TsaError::malformed("negative nonce"))?
                .to_vec(),
        ),
        None => None,
    };
    // tsa [0] and extensions [1]: accepted, not interpreted.
    while !info.is_empty() {
        let tlv = info.read_tlv().map_err(malformed)?;
        if tlv.tag.class != Class::Context || tlv.tag.number > 1 {
            return Err(TsaError::malformed("unexpected field in TSTInfo"));
        }
    }
    Ok(TstInfo {
        policy,
        imprint,
        serial,
        gen_time,
        accuracy,
        ordering,
        nonce,
    })
}

fn non_negative(content: &[u8]) -> Result<u64, TsaError> {
    integer_to_i64(content)
        .and_then(|v| u64::try_from(v).ok())
        .ok_or_else(|| TsaError::malformed("invalid accuracy"))
}

fn bounded(content: &[u8], min: u64, max: u64) -> Result<u64, TsaError> {
    let value = non_negative(content)?;
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(TsaError::malformed("accuracy out of range"))
    }
}

/// The digest algorithm named by the `SignerInfo`.
pub(crate) fn signer_digest(parts: &SignedParts) -> Result<DigestAlgorithm, TsaError> {
    DigestAlgorithm::from_oid(&parts.digest_algorithm)
        .filter(|d| *d != DigestAlgorithm::Sha1)
        .ok_or_else(|| TsaError::UnsupportedAlgorithm {
            what: "digest",
            oid: Oid::from_content(&parts.digest_algorithm).to_string(),
        })
}
