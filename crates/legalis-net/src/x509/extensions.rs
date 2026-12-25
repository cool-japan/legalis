//! The certificate extensions this crate interprets (RFC 5280 section
//! 4.2), each parsed strictly into a typed value.

use std::fmt;

use crate::asn1::{Asn1Error, Class, Oid, Reader, Rules, Tag};

use super::general_name::{GeneralName, read_general_names};
use super::oids;

/// Most entries accepted in one list-valued extension.
const MAX_ENTRIES: usize = 256;

fn read_all<'a>(value: &'a [u8], what: &str) -> Result<(Reader<'a>, Reader<'a>), Asn1Error> {
    let mut outer = Reader::new(value, Rules::Der);
    let inner = outer.sequence(what)?;
    Ok((outer, inner))
}

fn check_count(r: &Reader<'_>, count: usize) -> Result<(), Asn1Error> {
    if count >= MAX_ENTRIES {
        Err(r.error("too many entries in an extension"))
    } else {
        Ok(())
    }
}

/// `basicConstraints` (RFC 5280 section 4.2.1.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BasicConstraints {
    ca: bool,
    path_len: Option<u32>,
}

impl BasicConstraints {
    /// Whether the subject is a CA.
    pub fn is_ca(&self) -> bool {
        self.ca
    }

    /// The `pathLenConstraint`, if any.
    pub fn path_len(&self) -> Option<u32> {
        self.path_len
    }

    pub(crate) fn parse(value: &[u8]) -> Result<Self, Asn1Error> {
        let (outer, mut seq) = read_all(value, "BasicConstraints")?;
        outer.finish("BasicConstraints")?;
        // DER: the DEFAULT FALSE is omitted, so an explicit FALSE is invalid.
        let ca = match seq.optional(Tag::BOOLEAN)? {
            Some(tlv) if tlv.content == [0xff] => true,
            Some(_) => return Err(seq.error("cA encoded with its default value")),
            None => false,
        };
        let path_len = if seq.is_empty() {
            None
        } else {
            Some(seq.u32(Tag::INTEGER, "pathLenConstraint")?)
        };
        seq.finish("BasicConstraints")?;
        Ok(Self { ca, path_len })
    }
}

/// One bit of `keyUsage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyUsageBit {
    /// 0: `digitalSignature`.
    DigitalSignature,
    /// 1: `nonRepudiation` / `contentCommitment`.
    ContentCommitment,
    /// 2: `keyEncipherment`.
    KeyEncipherment,
    /// 3: `dataEncipherment`.
    DataEncipherment,
    /// 4: `keyAgreement`.
    KeyAgreement,
    /// 5: `keyCertSign`.
    KeyCertSign,
    /// 6: `cRLSign`.
    CrlSign,
    /// 7: `encipherOnly`.
    EncipherOnly,
    /// 8: `decipherOnly`.
    DecipherOnly,
}

impl KeyUsageBit {
    pub(crate) fn bit(self) -> u16 {
        match self {
            Self::DigitalSignature => 0,
            Self::ContentCommitment => 1,
            Self::KeyEncipherment => 2,
            Self::DataEncipherment => 3,
            Self::KeyAgreement => 4,
            Self::KeyCertSign => 5,
            Self::CrlSign => 6,
            Self::EncipherOnly => 7,
            Self::DecipherOnly => 8,
        }
    }
}

/// `keyUsage` (RFC 5280 section 4.2.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyUsage(u16);

impl KeyUsage {
    /// Whether `bit` is asserted.
    pub fn contains(&self, bit: KeyUsageBit) -> bool {
        self.0 & (1 << bit.bit()) != 0
    }

    /// Parses the extension value.
    ///
    /// DER drops trailing zero bits of a named BIT STRING. One deviation
    /// is accepted here: a last octet that is not zero but announces fewer
    /// unused bits than it has. AMD's SEV signing keys (ASK) carry
    /// `03 02 01 04`, `keyCertSign` with one unused bit instead of two.
    /// The bits asserted are the same either way, and the certificate's
    /// signature covers the bytes as received. Set unused bits, unknown
    /// bits and a zero last octet are refused as everywhere else.
    pub(crate) fn parse(value: &[u8]) -> Result<Self, Asn1Error> {
        let mut outer = Reader::new(value, Rules::Der);
        let bits = outer.primitive(Tag::BIT_STRING, "KeyUsage")?;
        outer.finish("KeyUsage")?;
        Ok(Self(
            decode_named_bits(bits, 9, false).map_err(|r| outer.error(r))?,
        ))
    }
}

/// Decode a DER named BIT STRING of at most `max_bits` bits into a mask
/// (bit 0 = least significant).
pub(crate) fn parse_named_bits(content: &[u8], max_bits: u16) -> Result<u16, &'static str> {
    decode_named_bits(content, max_bits, true)
}

/// [`parse_named_bits`]; without `minimal`, trailing zero bits in the last
/// octet are accepted (see [`KeyUsage::parse`]).
fn decode_named_bits(content: &[u8], max_bits: u16, minimal: bool) -> Result<u16, &'static str> {
    let (&unused, bytes) = content.split_first().ok_or("empty BIT STRING")?;
    if unused > 7 || (bytes.is_empty() && unused != 0) {
        return Err("invalid BIT STRING");
    }
    if let Some(&last) = bytes.last() {
        // DER: unused bits zero, and no trailing zero bits (named bits).
        if last & ((1_u8 << unused) - 1) != 0 || last == 0 {
            return Err("BIT STRING not in DER form");
        }
        if minimal && last & (1_u8 << unused) == 0 {
            return Err("BIT STRING not in DER form");
        }
    }
    let mut mask: u16 = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        for j in 0..8_u16 {
            if byte & (0x80 >> j) != 0 {
                let bit = u16::try_from(i).map_err(|_| "BIT STRING too long")? * 8 + j;
                if bit >= max_bits {
                    return Err("unknown bit asserted");
                }
                mask |= 1 << bit;
            }
        }
    }
    Ok(mask)
}

/// A key purpose (`KeyPurposeId`) of `extendedKeyUsage`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyPurpose {
    /// `anyExtendedKeyUsage` (2.5.29.37.0).
    Any,
    /// `id-kp-serverAuth`.
    ServerAuth,
    /// `id-kp-clientAuth`.
    ClientAuth,
    /// `id-kp-codeSigning`.
    CodeSigning,
    /// `id-kp-emailProtection`.
    EmailProtection,
    /// `id-kp-timeStamping`.
    TimeStamping,
    /// `id-kp-OCSPSigning`.
    OcspSigning,
    /// `id-kp-documentSigning` (RFC 9336): signatures on documents
    /// (electronic filings, sealed exports).
    DocumentSigning,
    /// Any other purpose (dotted OID).
    Other(String),
}

impl KeyPurpose {
    pub(crate) fn from_oid(oid: &[u8]) -> Self {
        match oid {
            o if o == oids::ANY_EXTENDED_KEY_USAGE => Self::Any,
            o if o == oids::KP_SERVER_AUTH => Self::ServerAuth,
            o if o == oids::KP_CLIENT_AUTH => Self::ClientAuth,
            o if o == oids::KP_CODE_SIGNING => Self::CodeSigning,
            o if o == oids::KP_EMAIL_PROTECTION => Self::EmailProtection,
            o if o == oids::KP_TIME_STAMPING => Self::TimeStamping,
            o if o == oids::KP_OCSP_SIGNING => Self::OcspSigning,
            o if o == oids::KP_DOCUMENT_SIGNING => Self::DocumentSigning,
            other => Self::Other(Oid::from_content(other).to_string()),
        }
    }

    /// A purpose from its dotted OID.
    pub fn from_dotted(oid: &str) -> Option<Self> {
        Oid::parse(oid).map(|o| Self::from_oid(o.content()))
    }

    /// The dotted OID.
    pub fn oid(&self) -> String {
        let known: &[u8] = match self {
            Self::Any => oids::ANY_EXTENDED_KEY_USAGE,
            Self::ServerAuth => oids::KP_SERVER_AUTH,
            Self::ClientAuth => oids::KP_CLIENT_AUTH,
            Self::CodeSigning => oids::KP_CODE_SIGNING,
            Self::EmailProtection => oids::KP_EMAIL_PROTECTION,
            Self::TimeStamping => oids::KP_TIME_STAMPING,
            Self::OcspSigning => oids::KP_OCSP_SIGNING,
            Self::DocumentSigning => oids::KP_DOCUMENT_SIGNING,
            Self::Other(oid) => return oid.clone(),
        };
        Oid::from_content(known).to_string()
    }
}

impl fmt::Display for KeyPurpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("anyExtendedKeyUsage"),
            Self::ServerAuth => f.write_str("serverAuth"),
            Self::ClientAuth => f.write_str("clientAuth"),
            Self::CodeSigning => f.write_str("codeSigning"),
            Self::EmailProtection => f.write_str("emailProtection"),
            Self::TimeStamping => f.write_str("timeStamping"),
            Self::OcspSigning => f.write_str("OCSPSigning"),
            Self::DocumentSigning => f.write_str("documentSigning"),
            Self::Other(oid) => f.write_str(oid),
        }
    }
}

pub(crate) fn parse_extended_key_usage(value: &[u8]) -> Result<Vec<KeyPurpose>, Asn1Error> {
    let (outer, mut seq) = read_all(value, "ExtKeyUsageSyntax")?;
    outer.finish("ExtKeyUsageSyntax")?;
    let mut purposes = Vec::new();
    while !seq.is_empty() {
        check_count(&seq, purposes.len())?;
        purposes.push(KeyPurpose::from_oid(seq.oid("KeyPurposeId")?));
    }
    if purposes.is_empty() {
        return Err(seq.error("empty extended key usage"));
    }
    Ok(purposes)
}

pub(crate) fn parse_general_names_value(value: &[u8]) -> Result<Vec<GeneralName>, Asn1Error> {
    super::general_name::parse_general_names(value)
}

pub(crate) fn parse_key_identifier(value: &[u8]) -> Result<Vec<u8>, Asn1Error> {
    let mut outer = Reader::new(value, Rules::Der);
    let id = outer.octets(Tag::OCTET_STRING, "KeyIdentifier")?.to_vec();
    outer.finish("KeyIdentifier")?;
    Ok(id)
}

/// `authorityKeyIdentifier` (RFC 5280 section 4.2.1.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct AuthorityKeyIdentifier {
    key_identifier: Option<Vec<u8>>,
    issuer: Option<Vec<GeneralName>>,
    serial: Option<Vec<u8>>,
}

impl AuthorityKeyIdentifier {
    /// The issuer's key identifier.
    pub fn key_identifier(&self) -> Option<&[u8]> {
        self.key_identifier.as_deref()
    }

    /// The issuer's issuer names (`authorityCertIssuer`).
    pub fn authority_cert_issuer(&self) -> Option<&[GeneralName]> {
        self.issuer.as_deref()
    }

    /// The issuer certificate's serial number (INTEGER contents).
    pub fn authority_cert_serial(&self) -> Option<&[u8]> {
        self.serial.as_deref()
    }

    pub(crate) fn parse(value: &[u8]) -> Result<Self, Asn1Error> {
        let (outer, mut seq) = read_all(value, "AuthorityKeyIdentifier")?;
        outer.finish("AuthorityKeyIdentifier")?;
        let key_identifier = seq
            .optional(Tag::context(0, false))?
            .map(|t| t.content.to_vec());
        let issuer = match seq.optional(Tag::context(1, true))? {
            Some(tlv) => Some(read_general_names(&mut seq.enter(&tlv)?)?),
            None => None,
        };
        let serial = seq
            .optional(Tag::context(2, false))?
            .map(|t| t.content.to_vec());
        seq.finish("AuthorityKeyIdentifier")?;
        if issuer.is_some() != serial.is_some() {
            return Err(
                seq.error("authorityCertIssuer and authorityCertSerialNumber must appear together")
            );
        }
        Ok(Self {
            key_identifier,
            issuer,
            serial,
        })
    }
}

/// `ReasonFlags` / `CRLReason` values (RFC 5280 sections 4.2.1.13 and
/// 5.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RevocationReason {
    /// 0: `unspecified`.
    Unspecified,
    /// 1: `keyCompromise`.
    KeyCompromise,
    /// 2: `cACompromise`.
    CaCompromise,
    /// 3: `affiliationChanged`.
    AffiliationChanged,
    /// 4: `superseded`.
    Superseded,
    /// 5: `cessationOfOperation`.
    CessationOfOperation,
    /// 6: `certificateHold`.
    CertificateHold,
    /// 8: `removeFromCRL` (only meaningful in delta CRLs).
    RemoveFromCrl,
    /// 9: `privilegeWithdrawn`.
    PrivilegeWithdrawn,
    /// 10: `aACompromise`.
    AaCompromise,
}

impl RevocationReason {
    pub(crate) fn from_code(code: i64) -> Option<Self> {
        Some(match code {
            0 => Self::Unspecified,
            1 => Self::KeyCompromise,
            2 => Self::CaCompromise,
            3 => Self::AffiliationChanged,
            4 => Self::Superseded,
            5 => Self::CessationOfOperation,
            6 => Self::CertificateHold,
            8 => Self::RemoveFromCrl,
            9 => Self::PrivilegeWithdrawn,
            10 => Self::AaCompromise,
            _ => return None,
        })
    }

    /// The numeric `CRLReason` code.
    pub fn code(self) -> u8 {
        match self {
            Self::Unspecified => 0,
            Self::KeyCompromise => 1,
            Self::CaCompromise => 2,
            Self::AffiliationChanged => 3,
            Self::Superseded => 4,
            Self::CessationOfOperation => 5,
            Self::CertificateHold => 6,
            Self::RemoveFromCrl => 8,
            Self::PrivilegeWithdrawn => 9,
            Self::AaCompromise => 10,
        }
    }

    /// Whether the reason says a private key was compromised, so that
    /// signatures made before the revocation date are suspect too.
    pub fn is_compromise(self) -> bool {
        matches!(
            self,
            Self::KeyCompromise | Self::CaCompromise | Self::AaCompromise
        )
    }
}

impl fmt::Display for RevocationReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unspecified => "unspecified",
            Self::KeyCompromise => "keyCompromise",
            Self::CaCompromise => "cACompromise",
            Self::AffiliationChanged => "affiliationChanged",
            Self::Superseded => "superseded",
            Self::CessationOfOperation => "cessationOfOperation",
            Self::CertificateHold => "certificateHold",
            Self::RemoveFromCrl => "removeFromCRL",
            Self::PrivilegeWithdrawn => "privilegeWithdrawn",
            Self::AaCompromise => "aACompromise",
        })
    }
}

/// The name of a distribution point.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DistributionPointName {
    /// `fullName`: general names, typically `http://` URIs.
    FullName(Vec<GeneralName>),
    /// `nameRelativeToCRLIssuer`: the DER of the RDN, relative to the CRL
    /// issuer's name.
    RelativeToIssuer(Vec<u8>),
}

/// One entry of `cRLDistributionPoints` (RFC 5280 section 4.2.1.13).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DistributionPoint {
    name: Option<DistributionPointName>,
    reasons: Option<u16>,
    crl_issuer: Option<Vec<GeneralName>>,
}

impl DistributionPoint {
    /// The distribution point name.
    pub fn name(&self) -> Option<&DistributionPointName> {
        self.name.as_ref()
    }

    /// The `http`, `https` (and other) URIs of the full name.
    pub fn uris(&self) -> Vec<&str> {
        match &self.name {
            Some(DistributionPointName::FullName(names)) => names
                .iter()
                .filter_map(|n| match n {
                    GeneralName::Uri(uri) => Some(uri.as_str()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Whether the point covers only some revocation reasons.
    pub fn is_partial(&self) -> bool {
        self.reasons.is_some()
    }

    /// `reasons` as a mask (bit `n` = `ReasonFlags` bit `n`).
    pub(crate) fn reasons_mask(&self) -> Option<u16> {
        self.reasons
    }

    /// The CRL issuer, when it is not the certificate issuer (indirect
    /// CRLs).
    pub fn crl_issuer(&self) -> Option<&[GeneralName]> {
        self.crl_issuer.as_deref()
    }
}

pub(crate) fn read_distribution_point_name(
    r: &mut Reader<'_>,
    tlv: &crate::asn1::Tlv<'_>,
) -> Result<DistributionPointName, Asn1Error> {
    let mut inner = r.enter(tlv)?;
    let choice = inner.read_tlv()?;
    inner.finish("DistributionPointName")?;
    match (choice.tag.class, choice.tag.number, choice.tag.constructed) {
        (Class::Context, 0, true) => {
            let names = read_general_names(&mut inner.enter(&choice)?)?;
            if names.is_empty() {
                return Err(inner.error("empty fullName"));
            }
            Ok(DistributionPointName::FullName(names))
        }
        (Class::Context, 1, true) => {
            Ok(DistributionPointName::RelativeToIssuer(choice.raw.to_vec()))
        }
        _ => Err(inner.error("invalid DistributionPointName")),
    }
}

pub(crate) fn parse_crl_distribution_points(
    value: &[u8],
) -> Result<Vec<DistributionPoint>, Asn1Error> {
    let (outer, mut seq) = read_all(value, "CRLDistributionPoints")?;
    outer.finish("CRLDistributionPoints")?;
    let mut points = Vec::new();
    while !seq.is_empty() {
        check_count(&seq, points.len())?;
        let mut dp = seq.sequence("DistributionPoint")?;
        let name = match dp.optional(Tag::context(0, true))? {
            Some(tlv) => {
                let mut wrapper = Reader::new(tlv.raw, Rules::Der);
                let tlv = wrapper.read_tlv()?;
                Some(read_distribution_point_name(&mut wrapper, &tlv)?)
            }
            None => None,
        };
        let reasons = match dp.optional(Tag::context(1, false))? {
            Some(tlv) => Some(parse_named_bits(tlv.content, 9).map_err(|r| dp.error(r))?),
            None => None,
        };
        let crl_issuer = match dp.optional(Tag::context(2, true))? {
            Some(tlv) => Some(read_general_names(&mut dp.enter(&tlv)?)?),
            None => None,
        };
        dp.finish("DistributionPoint")?;
        if name.is_none() && crl_issuer.is_none() {
            return Err(seq.error("a distribution point needs a name or a CRL issuer"));
        }
        points.push(DistributionPoint {
            name,
            reasons,
            crl_issuer,
        });
    }
    if points.is_empty() {
        return Err(seq.error("empty cRLDistributionPoints"));
    }
    Ok(points)
}

/// The method of an `AccessDescription`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AccessMethod {
    /// `id-ad-ocsp`.
    Ocsp,
    /// `id-ad-caIssuers`.
    CaIssuers,
    /// Any other method (dotted OID).
    Other(String),
}

/// One `AccessDescription` of `authorityInfoAccess` (RFC 5280 section
/// 4.2.2.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccessDescription {
    method: AccessMethod,
    location: GeneralName,
}

impl AccessDescription {
    /// The access method.
    pub fn method(&self) -> &AccessMethod {
        &self.method
    }

    /// Where to access it.
    pub fn location(&self) -> &GeneralName {
        &self.location
    }
}

pub(crate) fn parse_access_descriptions(value: &[u8]) -> Result<Vec<AccessDescription>, Asn1Error> {
    let (outer, mut seq) = read_all(value, "AuthorityInfoAccessSyntax")?;
    outer.finish("AuthorityInfoAccessSyntax")?;
    let mut out = Vec::new();
    while !seq.is_empty() {
        check_count(&seq, out.len())?;
        let mut ad = seq.sequence("AccessDescription")?;
        let method = match ad.oid("accessMethod")? {
            o if o == oids::AD_OCSP => AccessMethod::Ocsp,
            o if o == oids::AD_CA_ISSUERS => AccessMethod::CaIssuers,
            other => AccessMethod::Other(Oid::from_content(other).to_string()),
        };
        let location = GeneralName::read(&mut ad)?;
        ad.finish("AccessDescription")?;
        out.push(AccessDescription { method, location });
    }
    if out.is_empty() {
        return Err(seq.error("empty access description list"));
    }
    Ok(out)
}

/// One `PolicyInformation` of `certificatePolicies` (RFC 5280 section
/// 4.2.1.4).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PolicyInformation {
    oid: Vec<u8>,
    cps_uris: Vec<String>,
    qualifiers: usize,
}

impl PolicyInformation {
    /// The policy identifier, dotted.
    pub fn oid(&self) -> String {
        Oid::from_content(&self.oid).to_string()
    }

    /// The CPS pointer qualifiers (`id-qt-cps`).
    pub fn cps_uris(&self) -> &[String] {
        &self.cps_uris
    }

    /// How many qualifiers the policy carries (CPS pointers, user notices
    /// and others; user notices are not decoded).
    pub fn qualifier_count(&self) -> usize {
        self.qualifiers
    }

    pub(crate) fn oid_bytes(&self) -> &[u8] {
        &self.oid
    }
}

pub(crate) fn parse_certificate_policies(
    value: &[u8],
) -> Result<Vec<PolicyInformation>, Asn1Error> {
    let (outer, mut seq) = read_all(value, "certificatePolicies")?;
    outer.finish("certificatePolicies")?;
    let mut out: Vec<PolicyInformation> = Vec::new();
    while !seq.is_empty() {
        check_count(&seq, out.len())?;
        let mut info = seq.sequence("PolicyInformation")?;
        let oid = info.oid("policyIdentifier")?.to_vec();
        if out.iter().any(|p| p.oid == oid) {
            return Err(seq.error("a policy appears twice"));
        }
        let mut cps_uris = Vec::new();
        let mut qualifiers = 0;
        if !info.is_empty() {
            let mut list = info.sequence("policyQualifiers")?;
            while !list.is_empty() {
                check_count(&list, qualifiers)?;
                let mut q = list.sequence("PolicyQualifierInfo")?;
                let id = q.oid("policyQualifierId")?;
                let qualifier = q.read_tlv()?;
                q.finish("PolicyQualifierInfo")?;
                if id == oids::QT_CPS && qualifier.tag == Tag::IA5_STRING {
                    cps_uris.push(String::from_utf8_lossy(qualifier.content).into_owned());
                }
                qualifiers += 1;
            }
            if qualifiers == 0 {
                return Err(list.error("empty policyQualifiers"));
            }
        }
        info.finish("PolicyInformation")?;
        out.push(PolicyInformation {
            oid,
            cps_uris,
            qualifiers,
        });
    }
    if out.is_empty() {
        return Err(seq.error("empty certificatePolicies"));
    }
    Ok(out)
}

/// `policyMappings` pairs `(issuerDomainPolicy, subjectDomainPolicy)`.
/// One policy mapping: issuerDomainPolicy and subjectDomainPolicy OIDs
/// (contents octets).
pub(crate) type PolicyMapping = (Vec<u8>, Vec<u8>);

pub(crate) fn parse_policy_mappings(value: &[u8]) -> Result<Vec<PolicyMapping>, Asn1Error> {
    let (outer, mut seq) = read_all(value, "PolicyMappings")?;
    outer.finish("PolicyMappings")?;
    let mut out = Vec::new();
    while !seq.is_empty() {
        check_count(&seq, out.len())?;
        let mut pair = seq.sequence("PolicyMapping")?;
        let issuer = pair.oid("issuerDomainPolicy")?.to_vec();
        let subject = pair.oid("subjectDomainPolicy")?.to_vec();
        pair.finish("PolicyMapping")?;
        out.push((issuer, subject));
    }
    if out.is_empty() {
        return Err(seq.error("empty policyMappings"));
    }
    Ok(out)
}

/// `policyConstraints`: `(requireExplicitPolicy, inhibitPolicyMapping)`.
pub(crate) fn parse_policy_constraints(
    value: &[u8],
) -> Result<(Option<u32>, Option<u32>), Asn1Error> {
    let (outer, mut seq) = read_all(value, "PolicyConstraints")?;
    outer.finish("PolicyConstraints")?;
    let skip_certs = |r: &mut Reader<'_>, tag: Tag| -> Result<Option<u32>, Asn1Error> {
        match r.optional(tag)? {
            Some(tlv) => {
                crate::asn1::check_integer_der(tlv.content).map_err(|e| r.error(e))?;
                crate::asn1::integer_to_i64(tlv.content)
                    .and_then(|v| u32::try_from(v).ok())
                    .map(Some)
                    .ok_or_else(|| r.error("SkipCerts out of range"))
            }
            None => Ok(None),
        }
    };
    let require = skip_certs(&mut seq, Tag::context(0, false))?;
    let inhibit = skip_certs(&mut seq, Tag::context(1, false))?;
    seq.finish("PolicyConstraints")?;
    if require.is_none() && inhibit.is_none() {
        return Err(seq.error("empty PolicyConstraints"));
    }
    Ok((require, inhibit))
}

pub(crate) fn parse_inhibit_any_policy(value: &[u8]) -> Result<u32, Asn1Error> {
    let mut outer = Reader::new(value, Rules::Der);
    let skip = outer.u32(Tag::INTEGER, "InhibitAnyPolicy")?;
    outer.finish("InhibitAnyPolicy")?;
    Ok(skip)
}

/// `nameConstraints` (RFC 5280 section 4.2.1.10).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct NameConstraints {
    permitted: Vec<GeneralName>,
    has_permitted: bool,
    excluded: Vec<GeneralName>,
}

impl NameConstraints {
    /// The permitted subtrees (`None` when the field is absent).
    pub fn permitted(&self) -> Option<&[GeneralName]> {
        self.has_permitted.then_some(self.permitted.as_slice())
    }

    /// The excluded subtrees.
    pub fn excluded(&self) -> &[GeneralName] {
        &self.excluded
    }

    pub(crate) fn parse(value: &[u8]) -> Result<Self, Asn1Error> {
        let (outer, mut seq) = read_all(value, "NameConstraints")?;
        outer.finish("NameConstraints")?;
        let mut read_subtrees = |tag| -> Result<Option<Vec<GeneralName>>, Asn1Error> {
            let Some(tlv) = seq.optional(tag)? else {
                return Ok(None);
            };
            let mut list = seq.enter(&tlv)?;
            let mut out = Vec::new();
            while !list.is_empty() {
                check_count(&list, out.len())?;
                let mut subtree = list.sequence("GeneralSubtree")?;
                let base = GeneralName::read(&mut subtree)?;
                // minimum MUST be zero (omitted in DER), maximum MUST be
                // absent (RFC 5280 section 4.2.1.10).
                if !subtree.is_empty() {
                    return Err(subtree.error("GeneralSubtree minimum / maximum not supported"));
                }
                out.push(base);
            }
            if out.is_empty() {
                return Err(list.error("empty GeneralSubtrees"));
            }
            Ok(Some(out))
        };
        let permitted = read_subtrees(Tag::context(0, true))?;
        let excluded = read_subtrees(Tag::context(1, true))?;
        seq.finish("NameConstraints")?;
        if permitted.is_none() && excluded.is_none() {
            return Err(seq.error("empty NameConstraints"));
        }
        Ok(Self {
            has_permitted: permitted.is_some(),
            permitted: permitted.unwrap_or_default(),
            excluded: excluded.unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_bits() {
        // digitalSignature + keyCertSign: 1000 0100, 2 unused bits.
        assert_eq!(parse_named_bits(&[0x02, 0x84], 9), Ok(0b10_0001));
        // Trailing zero bit not trimmed.
        assert!(parse_named_bits(&[0x01, 0x84], 9).is_err());
        assert!(parse_named_bits(&[0x00, 0x00], 9).is_err());
        assert_eq!(parse_named_bits(&[0x00], 9), Ok(0));
        // decipherOnly (bit 8).
        assert_eq!(parse_named_bits(&[0x07, 0x00, 0x80], 9), Ok(1 << 8));
        assert!(parse_named_bits(&[0x06, 0x00, 0x40], 9).is_err());
    }

    #[test]
    fn key_usage_accepts_an_untrimmed_last_octet_only() -> Result<(), Asn1Error> {
        // AMD's ASK: keyCertSign with one unused bit instead of two.
        let amd = KeyUsage::parse(&[0x03, 0x02, 0x01, 0x04])?;
        assert_eq!(amd, KeyUsage::parse(&[0x03, 0x02, 0x02, 0x04])?);
        assert!(amd.contains(KeyUsageBit::KeyCertSign));
        assert!(!amd.contains(KeyUsageBit::CrlSign));
        // A set unused bit, a zero last octet, an unknown bit, a bad count.
        for bad in [
            &[0x03, 0x02, 0x03, 0x04][..],
            &[0x03, 0x02, 0x00, 0x00],
            &[0x03, 0x03, 0x07, 0x04, 0x00],
            &[0x03, 0x03, 0x06, 0x00, 0x40],
            &[0x03, 0x02, 0x08, 0x04],
        ] {
            assert!(KeyUsage::parse(bad).is_err(), "{bad:02x?}");
        }
        Ok(())
    }

    #[test]
    fn basic_constraints() -> Result<(), Asn1Error> {
        assert_eq!(
            BasicConstraints::parse(&[0x30, 0x06, 0x01, 0x01, 0xff, 0x02, 0x01, 0x02])?,
            BasicConstraints {
                ca: true,
                path_len: Some(2)
            }
        );
        assert_eq!(
            BasicConstraints::parse(&[0x30, 0x00])?,
            BasicConstraints::default()
        );
        assert!(BasicConstraints::parse(&[0x30, 0x03, 0x01, 0x01, 0x00]).is_err());
        Ok(())
    }
}
