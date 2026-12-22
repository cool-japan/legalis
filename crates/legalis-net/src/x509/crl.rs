//! Certificate revocation lists (RFC 5280 section 5): strict parsing of
//! version 2 (and version 1) CRLs, their extensions and entries, and
//! signature verification with the issuer's key.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use crate::asn1::{
    Asn1Error, Reader, Rules, Tag, parse_generalized_time, parse_x509_time, unsigned_magnitude,
};
use crate::error::NetError;

use super::algorithm::{AlgorithmPolicy, ParsedSignatureAlgorithm, read_signature_algorithm};
use super::certificate::{Certificate, Extension, read_extensions};
use super::error::X509Error;
use super::extensions::{
    AuthorityKeyIdentifier, DistributionPointName, KeyUsageBit, RevocationReason, parse_named_bits,
    read_distribution_point_name,
};
use super::name::Name;
use super::oids;
use super::pem;

/// Largest CRL accepted.
pub const MAX_CRL_SIZE: usize = 32 * 1024 * 1024;

/// One revoked certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevokedCertificate {
    serial: Vec<u8>,
    serial_der: Vec<u8>,
    revocation_date: SystemTime,
    reason: Option<RevocationReason>,
    invalidity_date: Option<SystemTime>,
}

impl RevokedCertificate {
    /// The serial number (unsigned magnitude; a negative serial number,
    /// which RFC 5280 forbids but old CAs issued, is returned as its two's
    /// complement contents octets).
    pub fn serial_number(&self) -> &[u8] {
        &self.serial
    }

    /// When the certificate was revoked.
    pub fn revocation_date(&self) -> SystemTime {
        self.revocation_date
    }

    /// The reason code, when given.
    pub fn reason(&self) -> Option<RevocationReason> {
        self.reason
    }

    /// When the key is known or suspected to have been compromised, when
    /// given (RFC 5280 section 5.3.2).
    pub fn invalidity_date(&self) -> Option<SystemTime> {
        self.invalidity_date
    }
}

/// The `issuingDistributionPoint` extension of a CRL.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IssuingDistributionPoint {
    name: Option<DistributionPointName>,
    only_user: bool,
    only_ca: bool,
    only_some_reasons: Option<u16>,
    indirect: bool,
    only_attribute: bool,
}

impl IssuingDistributionPoint {
    /// The distribution point name.
    pub fn name(&self) -> Option<&DistributionPointName> {
        self.name.as_ref()
    }

    /// `onlyContainsUserCerts`.
    pub fn only_user_certificates(&self) -> bool {
        self.only_user
    }

    /// `onlyContainsCACerts`.
    pub fn only_ca_certificates(&self) -> bool {
        self.only_ca
    }

    /// Whether the CRL covers only some revocation reasons.
    pub fn is_partial(&self) -> bool {
        self.only_some_reasons.is_some()
    }

    /// `onlySomeReasons` as a mask (bit `n` = `ReasonFlags` bit `n`).
    pub(crate) fn only_some_reasons_mask(&self) -> Option<u16> {
        self.only_some_reasons
    }

    /// `indirectCRL`.
    pub fn is_indirect(&self) -> bool {
        self.indirect
    }

    /// `onlyContainsAttributeCerts`.
    pub fn only_attribute_certificates(&self) -> bool {
        self.only_attribute
    }

    fn parse(value: &[u8]) -> Result<Self, Asn1Error> {
        let mut outer = Reader::new(value, Rules::Der);
        let mut seq = outer.sequence("IssuingDistributionPoint")?;
        outer.finish("IssuingDistributionPoint")?;
        let mut idp = Self::default();
        if let Some(tlv) = seq.optional(Tag::context(0, true))? {
            let mut wrapper = Reader::new(tlv.raw, Rules::Der);
            let tlv = wrapper.read_tlv()?;
            idp.name = Some(read_distribution_point_name(&mut wrapper, &tlv)?);
        }
        let flag = |r: &mut Reader<'_>, number: u32| -> Result<bool, Asn1Error> {
            match r.optional(Tag::context(number, false))? {
                Some(tlv) if tlv.content == [0xff] => Ok(true),
                Some(_) => Err(r.error("BOOLEAN encoded with its default value")),
                None => Ok(false),
            }
        };
        idp.only_user = flag(&mut seq, 1)?;
        idp.only_ca = flag(&mut seq, 2)?;
        if let Some(tlv) = seq.optional(Tag::context(3, false))? {
            idp.only_some_reasons =
                Some(parse_named_bits(tlv.content, 9).map_err(|r| seq.error(r))?);
        }
        idp.indirect = flag(&mut seq, 4)?;
        idp.only_attribute = flag(&mut seq, 5)?;
        seq.finish("IssuingDistributionPoint")?;
        if u8::from(idp.only_user) + u8::from(idp.only_ca) + u8::from(idp.only_attribute) > 1 {
            return Err(seq.error("at most one of the onlyContains flags may be set"));
        }
        Ok(idp)
    }
}

struct Inner {
    der: Vec<u8>,
    tbs: std::ops::Range<usize>,
    version: u8,
    signature_algorithm: Vec<u8>,
    issuer: Name,
    this_update: SystemTime,
    next_update: Option<SystemTime>,
    entries: Vec<RevokedCertificate>,
    by_serial: HashMap<Vec<u8>, usize>,
    extensions: Vec<Extension>,
    crl_number: Option<Vec<u8>>,
    authority_key_id: Option<AuthorityKeyIdentifier>,
    idp: Option<IssuingDistributionPoint>,
    delta: bool,
    unhandled_critical: Vec<String>,
    signature: Vec<u8>,
}

/// A parsed certificate revocation list.
///
/// Parsing establishes structure only; [`Crl::verify_issued_by`] checks
/// the signature, and path validation decides whether a CRL is usable
/// for a certificate (issuer, scope, currency).
///
/// ```
/// use legalis_net::x509::Crl;
///
/// // Garbage is refused, never half-parsed.
/// assert!(Crl::from_der(&[0x30, 0x00]).is_err());
/// ```
#[derive(Clone)]
pub struct Crl {
    inner: Arc<Inner>,
}

impl fmt::Debug for Crl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Crl")
            .field("issuer", &self.inner.issuer.to_string())
            .field("this_update", &self.inner.this_update)
            .field("next_update", &self.inner.next_update)
            .field("entries", &self.inner.entries.len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for Crl {
    fn eq(&self, other: &Self) -> bool {
        self.inner.der == other.inner.der
    }
}

impl Eq for Crl {}

fn malformed(e: impl fmt::Display) -> X509Error {
    X509Error::malformed("CRL", e.to_string())
}

fn read_time(r: &mut Reader<'_>, what: &str) -> Result<SystemTime, X509Error> {
    let tlv = r.read_tlv().map_err(malformed)?;
    parse_x509_time(tlv.tag, tlv.content)
        .ok_or_else(|| malformed(format!("{what} is not a valid RFC 5280 time")))
}

fn read_entry(
    list: &mut Reader<'_>,
    version: u8,
    unhandled: &mut Vec<String>,
) -> Result<RevokedCertificate, X509Error> {
    let mut entry = list.sequence("revokedCertificate").map_err(malformed)?;
    let serial_der = entry
        .integer_bytes(Tag::INTEGER, "userCertificate")
        .map_err(malformed)?;
    let serial = unsigned_magnitude(serial_der)
        .unwrap_or(serial_der)
        .to_vec();
    let revocation_date = read_time(&mut entry, "revocationDate")?;
    let mut reason = None;
    let mut invalidity_date = None;
    if !entry.is_empty() {
        if version < 2 {
            return Err(malformed("entry extensions in a version 1 CRL"));
        }
        for ext in read_extensions(&mut entry).map_err(malformed)? {
            match ext.oid_bytes() {
                o if o == oids::EXT_CRL_REASON => {
                    let mut r = Reader::new(ext.value(), Rules::Der);
                    let code = r.i64(Tag::ENUMERATED, "CRLReason").map_err(malformed)?;
                    r.finish("CRLReason").map_err(malformed)?;
                    reason = Some(
                        RevocationReason::from_code(code)
                            .ok_or_else(|| malformed(format!("unknown CRLReason {code}")))?,
                    );
                }
                o if o == oids::EXT_INVALIDITY_DATE => {
                    let mut r = Reader::new(ext.value(), Rules::Der);
                    let text = r
                        .primitive(Tag::GENERALIZED_TIME, "invalidityDate")
                        .map_err(malformed)?;
                    r.finish("invalidityDate").map_err(malformed)?;
                    invalidity_date = Some(
                        parse_generalized_time(text)
                            .ok_or_else(|| malformed("invalid invalidityDate"))?,
                    );
                }
                o if o == oids::EXT_CERTIFICATE_ISSUER => {
                    // Only indirect CRLs carry certificateIssuer (which RFC
                    // 5280 requires to be critical); indirect CRLs are not
                    // processed, so the entry is unusable whatever the flag.
                    unhandled.push(ext.oid());
                }
                _ => {
                    // Anything else critical cannot be processed.
                    if ext.is_critical() {
                        unhandled.push(ext.oid());
                    }
                }
            }
        }
    }
    entry.finish("revokedCertificate").map_err(malformed)?;
    Ok(RevokedCertificate {
        serial,
        serial_der: serial_der.to_vec(),
        revocation_date,
        reason,
        invalidity_date,
    })
}

impl Crl {
    /// Parse a DER CRL.
    ///
    /// # Errors
    ///
    /// [`X509Error::TooLarge`] beyond [`MAX_CRL_SIZE`] and
    /// [`X509Error::Malformed`] for anything that is not a well-formed CRL.
    pub fn from_der(der: &[u8]) -> Result<Self, NetError> {
        Ok(Self::parse(der)?)
    }

    /// Parse every `X509 CRL` block of a PEM text.
    ///
    /// # Errors
    ///
    /// As [`Crl::from_der`]; no CRL block is an error.
    pub fn all_from_pem(pem_text: &[u8]) -> Result<Vec<Self>, NetError> {
        let blocks = pem::parse_label(pem_text, "X509 CRL")?;
        if blocks.is_empty() {
            return Err(X509Error::malformed("PEM", "no X509 CRL block").into());
        }
        blocks.iter().map(|der| Self::from_der(der)).collect()
    }

    /// Parse a DER or PEM CRL (the form is recognised from the first
    /// byte).
    ///
    /// # Errors
    ///
    /// As [`Crl::from_der`]; a PEM text must hold exactly one CRL.
    pub fn from_der_or_pem(bytes: &[u8]) -> Result<Self, NetError> {
        if bytes.first() == Some(&0x30) {
            return Self::from_der(bytes);
        }
        let mut all = Self::all_from_pem(bytes)?;
        match (all.pop(), all.is_empty()) {
            (Some(crl), true) => Ok(crl),
            _ => Err(X509Error::malformed("PEM", "more than one CRL").into()),
        }
    }

    pub(crate) fn parse(der: &[u8]) -> Result<Self, X509Error> {
        if der.len() > MAX_CRL_SIZE {
            return Err(X509Error::TooLarge {
                what: "CRL",
                limit: MAX_CRL_SIZE,
            });
        }
        let mut outer = Reader::new(der, Rules::Der);
        let mut list = outer.sequence("CertificateList").map_err(malformed)?;
        outer.finish("CertificateList").map_err(malformed)?;
        let tbs_tlv = list
            .expect(Tag::SEQUENCE, "TBSCertList")
            .map_err(malformed)?;
        let tbs_start = tbs_tlv.content_offset - (tbs_tlv.raw.len() - tbs_tlv.content.len());
        let tbs_range = tbs_start..tbs_start + tbs_tlv.raw.len();
        let outer_alg = list
            .expect(Tag::SEQUENCE, "signatureAlgorithm")
            .map_err(malformed)?
            .raw
            .to_vec();
        let signature = list
            .primitive(Tag::BIT_STRING, "signatureValue")
            .map_err(malformed)?;
        list.finish("CertificateList").map_err(malformed)?;
        let signature = match signature.split_first() {
            Some((0, bits)) => bits.to_vec(),
            _ => return Err(malformed("signature BIT STRING with unused bits")),
        };

        let mut tbs = list.enter(&tbs_tlv).map_err(malformed)?;
        let version = match tbs.optional(Tag::INTEGER).map_err(malformed)? {
            Some(tlv) if tlv.content == [1] => 2,
            Some(_) => return Err(malformed("unsupported or non-DER CRL version")),
            None => 1,
        };
        let inner_alg = tbs
            .expect(Tag::SEQUENCE, "signature")
            .map_err(malformed)?
            .raw;
        if inner_alg != outer_alg.as_slice() {
            return Err(malformed(
                "the signature algorithms inside and outside the TBSCertList differ",
            ));
        }
        let issuer = Name::read(&mut tbs).map_err(malformed)?;
        if issuer.is_empty() {
            return Err(malformed("empty CRL issuer"));
        }
        let this_update = read_time(&mut tbs, "thisUpdate")?;
        let next_update = match tbs.peek_tag() {
            Some(tag) if tag == crate::asn1::UTC_TIME || tag == Tag::GENERALIZED_TIME => {
                Some(read_time(&mut tbs, "nextUpdate")?)
            }
            _ => None,
        };
        let mut unhandled_critical = Vec::new();
        let mut entries = Vec::new();
        let mut by_serial = HashMap::new();
        if let Some(tlv) = tbs.optional(Tag::SEQUENCE).map_err(malformed)? {
            let mut revoked = tbs.enter(&tlv).map_err(malformed)?;
            while !revoked.is_empty() {
                let entry = read_entry(&mut revoked, version, &mut unhandled_critical)?;
                if by_serial
                    .insert(entry.serial_der.clone(), entries.len())
                    .is_some()
                {
                    return Err(malformed("a serial number is listed twice"));
                }
                entries.push(entry);
            }
            if entries.is_empty() {
                return Err(malformed("empty revokedCertificates (it must be omitted)"));
            }
        }
        let mut extensions = Vec::new();
        if let Some(tlv) = tbs.optional(Tag::context(0, true)).map_err(malformed)? {
            if version < 2 {
                return Err(malformed("extensions in a version 1 CRL"));
            }
            let mut wrapper = tbs.enter(&tlv).map_err(malformed)?;
            extensions = read_extensions(&mut wrapper).map_err(malformed)?;
            wrapper.finish("crlExtensions").map_err(malformed)?;
        }
        tbs.finish("TBSCertList").map_err(malformed)?;

        let mut crl_number = None;
        let mut authority_key_id = None;
        let mut idp = None;
        let mut delta = false;
        for ext in &extensions {
            match ext.oid_bytes() {
                o if o == oids::EXT_CRL_NUMBER => {
                    let mut r = Reader::new(ext.value(), Rules::Der);
                    let number = r
                        .integer_bytes(Tag::INTEGER, "CRLNumber")
                        .map_err(malformed)?;
                    r.finish("CRLNumber").map_err(malformed)?;
                    if number.len() > 21 {
                        return Err(malformed("CRLNumber longer than 20 octets"));
                    }
                    crl_number = Some(unsigned_magnitude(number).unwrap_or(number).to_vec());
                }
                o if o == oids::EXT_AUTHORITY_KEY_ID => {
                    authority_key_id =
                        Some(AuthorityKeyIdentifier::parse(ext.value()).map_err(malformed)?);
                }
                o if o == oids::EXT_ISSUING_DISTRIBUTION_POINT => {
                    idp = Some(IssuingDistributionPoint::parse(ext.value()).map_err(malformed)?);
                }
                o if o == oids::EXT_DELTA_CRL_INDICATOR => {
                    delta = true;
                }
                o if o == oids::EXT_ISSUER_ALT_NAME || o == oids::EXT_FRESHEST_CRL => {
                    if ext.is_critical() {
                        unhandled_critical.push(ext.oid());
                    }
                }
                _ => {
                    if ext.is_critical() {
                        unhandled_critical.push(ext.oid());
                    }
                }
            }
        }
        Ok(Self {
            inner: Arc::new(Inner {
                der: der.to_vec(),
                tbs: tbs_range,
                version,
                signature_algorithm: outer_alg,
                issuer,
                this_update,
                next_update,
                entries,
                by_serial,
                extensions,
                crl_number,
                authority_key_id,
                idp,
                delta,
                unhandled_critical,
                signature,
            }),
        })
    }

    /// The DER encoding.
    pub fn as_der(&self) -> &[u8] {
        &self.inner.der
    }

    /// The PEM encoding.
    pub fn to_pem(&self) -> String {
        pem::encode("X509 CRL", &self.inner.der)
    }

    /// The version: 1 or 2.
    pub fn version(&self) -> u8 {
        self.inner.version
    }

    /// The issuer name.
    pub fn issuer(&self) -> &Name {
        &self.inner.issuer
    }

    /// `thisUpdate`.
    pub fn this_update(&self) -> SystemTime {
        self.inner.this_update
    }

    /// `nextUpdate`.
    pub fn next_update(&self) -> Option<SystemTime> {
        self.inner.next_update
    }

    /// The revoked certificates.
    pub fn revoked_certificates(&self) -> &[RevokedCertificate] {
        &self.inner.entries
    }

    /// The entry for the non-negative serial number `serial` (unsigned
    /// magnitude, as [`Certificate::serial_number`] returns).
    pub fn find(&self, serial: &[u8]) -> Option<&RevokedCertificate> {
        let start = serial.iter().position(|&b| b != 0).unwrap_or(serial.len());
        let magnitude = &serial[start..];
        let mut der = Vec::with_capacity(magnitude.len() + 1);
        if magnitude.first().is_none_or(|b| b & 0x80 != 0) {
            der.push(0);
        }
        der.extend_from_slice(magnitude);
        self.find_der(&der)
    }

    /// The entry for `certificate`, compared by the exact INTEGER encoding
    /// of the serial numbers (so a negative serial never matches a
    /// positive one).
    pub fn find_certificate(&self, certificate: &Certificate) -> Option<&RevokedCertificate> {
        self.find_der(certificate.serial_der_content())
    }

    fn find_der(&self, der: &[u8]) -> Option<&RevokedCertificate> {
        self.inner
            .by_serial
            .get(der)
            .and_then(|&i| self.inner.entries.get(i))
    }

    /// The CRL extensions.
    pub fn extensions(&self) -> &[Extension] {
        &self.inner.extensions
    }

    /// `cRLNumber` (unsigned magnitude).
    pub fn crl_number(&self) -> Option<&[u8]> {
        self.inner.crl_number.as_deref()
    }

    /// `authorityKeyIdentifier`.
    pub fn authority_key_identifier(&self) -> Option<&AuthorityKeyIdentifier> {
        self.inner.authority_key_id.as_ref()
    }

    /// `issuingDistributionPoint`.
    pub fn issuing_distribution_point(&self) -> Option<&IssuingDistributionPoint> {
        self.inner.idp.as_ref()
    }

    /// Whether this is a delta CRL (`deltaCRLIndicator`).
    pub fn is_delta(&self) -> bool {
        self.inner.delta
    }

    /// Critical CRL or entry extensions this implementation does not
    /// process (dotted OIDs); such a CRL is never used.
    pub fn unhandled_critical_extensions(&self) -> &[String] {
        &self.inner.unhandled_critical
    }

    pub(crate) fn parsed_signature_algorithm(&self) -> Result<ParsedSignatureAlgorithm, X509Error> {
        read_signature_algorithm(&mut Reader::new(
            &self.inner.signature_algorithm,
            Rules::Der,
        ))
    }

    /// Verify that `issuer` signed this CRL: names match, the issuer may
    /// sign CRLs (`cRLSign` when it has a key usage), and the signature
    /// verifies under `policy`.
    ///
    /// # Errors
    ///
    /// [`X509Error::CrlRefused`] for a name or key-usage mismatch,
    /// [`X509Error::SignatureInvalid`] and the algorithm policy's
    /// refusals.
    pub fn verify_issued_by(
        &self,
        issuer: &Certificate,
        policy: &AlgorithmPolicy,
    ) -> Result<(), NetError> {
        Ok(self.check_issued_by(issuer, policy)?)
    }

    pub(crate) fn check_issued_by(
        &self,
        issuer: &Certificate,
        policy: &AlgorithmPolicy,
    ) -> Result<(), X509Error> {
        if !self.inner.issuer.matches(issuer.subject()) {
            return Err(X509Error::crl(
                "the CRL issuer is not the certificate's subject",
            ));
        }
        if let Some(ku) = issuer.key_usage()
            && !ku.contains(KeyUsageBit::CrlSign)
        {
            return Err(X509Error::crl(
                "the issuer's key usage does not allow cRLSign",
            ));
        }
        let algorithm = self.parsed_signature_algorithm()?;
        let tbs = self
            .inner
            .der
            .get(self.inner.tbs.clone())
            .unwrap_or_default();
        issuer
            .public_key()
            .verify(algorithm, tbs, &self.inner.signature, policy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_garbage() {
        assert!(Crl::parse(&[]).is_err());
        assert!(Crl::parse(&[0x30, 0x00]).is_err());
        assert!(Crl::from_der_or_pem(b"not a crl").is_err());
        assert!(matches!(
            Crl::parse(&vec![0; MAX_CRL_SIZE + 1]),
            Err(X509Error::TooLarge { .. })
        ));
    }

    #[test]
    fn idp_flags() -> Result<(), Asn1Error> {
        // SEQUENCE { [1] TRUE }
        let idp = IssuingDistributionPoint::parse(&[0x30, 0x03, 0x81, 0x01, 0xff])?;
        assert!(idp.only_user_certificates());
        assert!(IssuingDistributionPoint::parse(&[0x30, 0x03, 0x81, 0x01, 0x00]).is_err());
        assert!(
            IssuingDistributionPoint::parse(&[0x30, 0x06, 0x81, 0x01, 0xff, 0x82, 0x01, 0xff])
                .is_err()
        );
        Ok(())
    }
}
