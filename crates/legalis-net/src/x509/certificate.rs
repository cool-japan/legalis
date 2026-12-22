//! X.509 certificates (RFC 5280 section 4): strict, bounded DER and PEM
//! parsing, typed extensions, and signature checks with the certificate's
//! key.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;
use std::time::SystemTime;

use crate::asn1::{Asn1Error, Class, Reader, Rules, Tag, parse_x509_time, unsigned_magnitude};
use crate::error::NetError;

use super::algorithm::{
    AlgorithmIdentifier, AlgorithmPolicy, ParsedSignatureAlgorithm, SignatureAlgorithm,
    read_signature_algorithm,
};
use super::error::X509Error;
use super::extensions::{
    AccessDescription, AuthorityKeyIdentifier, BasicConstraints, DistributionPoint, KeyPurpose,
    KeyUsage, NameConstraints, PolicyInformation, parse_access_descriptions,
    parse_certificate_policies, parse_crl_distribution_points, parse_extended_key_usage,
    parse_general_names_value, parse_inhibit_any_policy, parse_key_identifier,
    parse_policy_constraints, parse_policy_mappings,
};
use super::general_name::GeneralName;
use super::name::Name;
use super::oids;
use super::pem;
use super::public_key::SubjectPublicKeyInfo;

/// Largest certificate accepted (an ML-DSA-87 certificate is about 7.5
/// KiB).
pub const MAX_CERTIFICATE_SIZE: usize = 256 * 1024;
/// Most extensions accepted in one certificate.
const MAX_EXTENSIONS: usize = 64;

/// One extension, as encoded.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Extension {
    oid: Vec<u8>,
    critical: bool,
    value: Vec<u8>,
}

impl Extension {
    /// The extension identifier, dotted.
    pub fn oid(&self) -> String {
        crate::asn1::Oid::from_content(&self.oid).to_string()
    }

    /// Whether the extension is marked critical.
    pub fn is_critical(&self) -> bool {
        self.critical
    }

    /// The DER value inside `extnValue`.
    pub fn value(&self) -> &[u8] {
        &self.value
    }

    pub(crate) fn oid_bytes(&self) -> &[u8] {
        &self.oid
    }
}

/// Read the `Extensions` SEQUENCE in `r`, refusing duplicates.
pub(crate) fn read_extensions(r: &mut Reader<'_>) -> Result<Vec<Extension>, Asn1Error> {
    let mut extensions: Vec<Extension> = Vec::new();
    let mut list = r.sequence("Extensions")?;
    while !list.is_empty() {
        if extensions.len() >= MAX_EXTENSIONS {
            return Err(list.error("too many extensions"));
        }
        let mut ext = list.sequence("Extension")?;
        let oid = ext.oid("extnID")?.to_vec();
        let critical = match ext.optional(Tag::BOOLEAN)? {
            Some(tlv) if tlv.content == [0xff] => true,
            Some(_) => return Err(ext.error("critical encoded with its default value")),
            None => false,
        };
        let value = ext.octets(Tag::OCTET_STRING, "extnValue")?.to_vec();
        ext.finish("Extension")?;
        if extensions.iter().any(|e| e.oid == oid) {
            return Err(list.error("an extension appears twice"));
        }
        extensions.push(Extension {
            oid,
            critical,
            value,
        });
    }
    if extensions.is_empty() {
        return Err(list.error("empty Extensions"));
    }
    Ok(extensions)
}

/// The typed extensions of a certificate.
#[derive(Debug, Clone, Default)]
pub(crate) struct TypedExtensions {
    pub(crate) basic_constraints: Option<BasicConstraints>,
    pub(crate) key_usage: Option<KeyUsage>,
    pub(crate) extended_key_usage: Option<Vec<KeyPurpose>>,
    pub(crate) subject_alt_names: Option<Vec<GeneralName>>,
    pub(crate) issuer_alt_names: Option<Vec<GeneralName>>,
    pub(crate) authority_key_id: Option<AuthorityKeyIdentifier>,
    pub(crate) subject_key_id: Option<Vec<u8>>,
    pub(crate) crl_distribution_points: Option<Vec<DistributionPoint>>,
    pub(crate) freshest_crl: Option<Vec<DistributionPoint>>,
    pub(crate) authority_info_access: Option<Vec<AccessDescription>>,
    pub(crate) subject_info_access: Option<Vec<AccessDescription>>,
    pub(crate) certificate_policies: Option<Vec<PolicyInformation>>,
    pub(crate) policy_mappings: Option<Vec<(Vec<u8>, Vec<u8>)>>,
    pub(crate) policy_constraints: Option<(Option<u32>, Option<u32>)>,
    pub(crate) inhibit_any_policy: Option<u32>,
    pub(crate) name_constraints: Option<NameConstraints>,
    /// Critical extensions this implementation does not process.
    pub(crate) unhandled_critical: Vec<Vec<u8>>,
}

impl TypedExtensions {
    fn interpret(extensions: &[Extension]) -> Result<Self, Asn1Error> {
        let mut t = Self::default();
        for ext in extensions {
            let v = ext.value.as_slice();
            let context = |e: Asn1Error| Asn1Error {
                reason: format!("extension {}: {}", ext.oid(), e.reason),
                offset: e.offset,
            };
            match ext.oid.as_slice() {
                o if o == oids::EXT_BASIC_CONSTRAINTS => {
                    t.basic_constraints = Some(BasicConstraints::parse(v).map_err(context)?);
                }
                o if o == oids::EXT_KEY_USAGE => {
                    t.key_usage = Some(KeyUsage::parse(v).map_err(context)?);
                }
                o if o == oids::EXT_EXTENDED_KEY_USAGE => {
                    t.extended_key_usage = Some(parse_extended_key_usage(v).map_err(context)?);
                }
                o if o == oids::EXT_SUBJECT_ALT_NAME => {
                    t.subject_alt_names = Some(parse_general_names_value(v).map_err(context)?);
                }
                o if o == oids::EXT_ISSUER_ALT_NAME => {
                    t.issuer_alt_names = Some(parse_general_names_value(v).map_err(context)?);
                }
                o if o == oids::EXT_AUTHORITY_KEY_ID => {
                    if ext.critical {
                        return Err(context(Asn1Error {
                            reason: "MUST be non-critical".to_string(),
                            offset: 0,
                        }));
                    }
                    t.authority_key_id = Some(AuthorityKeyIdentifier::parse(v).map_err(context)?);
                }
                o if o == oids::EXT_SUBJECT_KEY_ID => {
                    t.subject_key_id = Some(parse_key_identifier(v).map_err(context)?);
                }
                o if o == oids::EXT_CRL_DISTRIBUTION_POINTS => {
                    t.crl_distribution_points =
                        Some(parse_crl_distribution_points(v).map_err(context)?);
                }
                o if o == oids::EXT_FRESHEST_CRL => {
                    // Delta CRLs are not used; a critical freshestCRL is
                    // invalid (RFC 5280 section 4.2.1.15).
                    t.freshest_crl = Some(parse_crl_distribution_points(v).map_err(context)?);
                    if ext.critical {
                        t.unhandled_critical.push(ext.oid.clone());
                    }
                }
                o if o == oids::EXT_AUTHORITY_INFO_ACCESS => {
                    t.authority_info_access = Some(parse_access_descriptions(v).map_err(context)?);
                }
                o if o == oids::EXT_SUBJECT_INFO_ACCESS => {
                    t.subject_info_access = Some(parse_access_descriptions(v).map_err(context)?);
                }
                o if o == oids::EXT_CERTIFICATE_POLICIES => {
                    t.certificate_policies = Some(parse_certificate_policies(v).map_err(context)?);
                }
                o if o == oids::EXT_POLICY_MAPPINGS => {
                    t.policy_mappings = Some(parse_policy_mappings(v).map_err(context)?);
                }
                o if o == oids::EXT_POLICY_CONSTRAINTS => {
                    t.policy_constraints = Some(parse_policy_constraints(v).map_err(context)?);
                }
                o if o == oids::EXT_INHIBIT_ANY_POLICY => {
                    t.inhibit_any_policy = Some(parse_inhibit_any_policy(v).map_err(context)?);
                }
                o if o == oids::EXT_NAME_CONSTRAINTS => {
                    t.name_constraints = Some(NameConstraints::parse(v).map_err(context)?);
                }
                _ => {
                    if ext.critical {
                        t.unhandled_critical.push(ext.oid.clone());
                    }
                }
            }
        }
        Ok(t)
    }
}

struct Inner {
    der: Vec<u8>,
    tbs: Range<usize>,
    issuer_range: Range<usize>,
    serial_range: Range<usize>,
    version: u8,
    serial: Vec<u8>,
    signature_algorithm: Vec<u8>,
    issuer: Name,
    subject: Name,
    not_before: SystemTime,
    not_after: SystemTime,
    public_key: SubjectPublicKeyInfo,
    extensions: Vec<Extension>,
    typed: TypedExtensions,
    signature: Vec<u8>,
    fingerprint: [u8; 32],
}

/// A parsed X.509 certificate.
///
/// Parsing checks the structure strictly (DER, RFC 5280 profile: version,
/// matching signature algorithms, valid times, well-formed extensions,
/// no duplicate extensions) but establishes no trust: use
/// [`super::PathValidator`] for that. Cloning is cheap (shared).
///
/// ```
/// use legalis_net::x509::{Certificate, KeyUsageBit};
///
/// # let pki = legalis_net::test_util::TestPki::generate()?;
/// let ca = Certificate::from_pem(pki.ca_pem().as_bytes())?;
/// assert!(ca.basic_constraints().is_some_and(|bc| bc.is_ca()));
/// assert!(ca.key_usage().is_some_and(|ku| ku.contains(KeyUsageBit::KeyCertSign)));
/// assert!(ca.is_self_issued());
/// assert_eq!(ca.fingerprint_sha256().len(), 32);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct Certificate {
    inner: Arc<Inner>,
}

impl fmt::Debug for Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Certificate")
            .field("subject", &self.inner.subject.to_string())
            .field("issuer", &self.inner.issuer.to_string())
            .field("serial", &hex::encode(self.serial_number()))
            .field("public_key", self.inner.public_key.algorithm())
            .finish_non_exhaustive()
    }
}

impl PartialEq for Certificate {
    fn eq(&self, other: &Self) -> bool {
        self.inner.der == other.inner.der
    }
}

impl Eq for Certificate {}

impl std::hash::Hash for Certificate {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.inner.der.hash(state);
    }
}

fn malformed(e: impl fmt::Display) -> X509Error {
    X509Error::malformed("certificate", e.to_string())
}

impl Certificate {
    /// Parse a DER certificate.
    ///
    /// # Errors
    ///
    /// [`X509Error::TooLarge`] beyond [`MAX_CERTIFICATE_SIZE`],
    /// [`X509Error::Malformed`] for anything that is not a well-formed
    /// RFC 5280 certificate (both inside [`NetError::X509`]).
    pub fn from_der(der: &[u8]) -> Result<Self, NetError> {
        Ok(Self::parse(der)?)
    }

    /// Parse the single certificate of a PEM text.
    ///
    /// # Errors
    ///
    /// [`X509Error::Malformed`] for invalid PEM, no certificate, or more
    /// than one; otherwise as [`Certificate::from_der`].
    pub fn from_pem(pem_text: &[u8]) -> Result<Self, NetError> {
        let mut blocks = pem::parse_label(pem_text, "CERTIFICATE")?;
        match (blocks.pop(), blocks.is_empty()) {
            (Some(der), true) => Self::from_der(&der),
            (None, _) => Err(X509Error::malformed("PEM", "no CERTIFICATE block").into()),
            (Some(_), false) => Err(X509Error::malformed(
                "PEM",
                "more than one certificate (use Certificate::chain_from_pem)",
            )
            .into()),
        }
    }

    /// Parse every certificate of a PEM text (a chain or a bundle), in
    /// order. Blocks with other labels are ignored.
    ///
    /// # Errors
    ///
    /// As [`Certificate::from_pem`]; an empty result is an error.
    pub fn chain_from_pem(pem_text: &[u8]) -> Result<Vec<Self>, NetError> {
        let blocks = pem::parse_label(pem_text, "CERTIFICATE")?;
        if blocks.is_empty() {
            return Err(X509Error::malformed("PEM", "no CERTIFICATE block").into());
        }
        blocks.iter().map(|der| Self::from_der(der)).collect()
    }

    pub(crate) fn parse(der: &[u8]) -> Result<Self, X509Error> {
        if der.len() > MAX_CERTIFICATE_SIZE {
            return Err(X509Error::TooLarge {
                what: "certificate",
                limit: MAX_CERTIFICATE_SIZE,
            });
        }
        let mut outer = Reader::new(der, Rules::Der);
        let mut cert = outer.sequence("Certificate").map_err(malformed)?;
        outer.finish("Certificate").map_err(malformed)?;
        let tbs_tlv = cert
            .expect(Tag::SEQUENCE, "TBSCertificate")
            .map_err(malformed)?;
        let tbs_start = tbs_tlv.content_offset - (tbs_tlv.raw.len() - tbs_tlv.content.len());
        let tbs_range = tbs_start..tbs_start + tbs_tlv.raw.len();
        let outer_alg = cert
            .expect(Tag::SEQUENCE, "signatureAlgorithm")
            .map_err(malformed)?
            .raw
            .to_vec();
        let signature = cert
            .primitive(Tag::BIT_STRING, "signatureValue")
            .map_err(malformed)?;
        cert.finish("Certificate").map_err(malformed)?;
        let signature = match signature.split_first() {
            Some((0, bits)) => bits.to_vec(),
            _ => return Err(malformed("signature BIT STRING with unused bits")),
        };

        let mut tbs = cert.enter(&tbs_tlv).map_err(malformed)?;
        let version = match tbs.optional(Tag::context(0, true)).map_err(malformed)? {
            Some(tlv) => {
                let mut v = tbs.enter(&tlv).map_err(malformed)?;
                let value = v.i64(Tag::INTEGER, "version").map_err(malformed)?;
                v.finish("version").map_err(malformed)?;
                match value {
                    // DER: v1 is the default and must be omitted.
                    1 => 2,
                    2 => 3,
                    _ => return Err(malformed("unsupported or non-DER version")),
                }
            }
            None => 1,
        };
        let serial_tlv = tbs.clone().read_tlv().map_err(malformed)?;
        let serial_range =
            serial_tlv.content_offset..serial_tlv.content_offset + serial_tlv.content.len();
        let serial = tbs
            .integer_bytes(Tag::INTEGER, "serialNumber")
            .map_err(malformed)?
            .to_vec();
        if serial.len() > 21 {
            // RFC 5280 section 4.1.2.2: at most 20 octets (plus a sign
            // octet).
            return Err(malformed("serial number longer than 20 octets"));
        }
        let inner_alg = tbs
            .expect(Tag::SEQUENCE, "signature")
            .map_err(malformed)?
            .raw;
        if inner_alg != outer_alg.as_slice() {
            return Err(malformed(
                "the signature algorithms inside and outside the TBSCertificate differ",
            ));
        }
        let issuer_tlv = tbs.clone().read_tlv().map_err(malformed)?;
        let issuer_start =
            issuer_tlv.content_offset - (issuer_tlv.raw.len() - issuer_tlv.content.len());
        let issuer_range = issuer_start..issuer_start + issuer_tlv.raw.len();
        let issuer = Name::read(&mut tbs).map_err(malformed)?;
        if issuer.is_empty() {
            return Err(malformed("empty issuer name"));
        }
        let mut validity = tbs.sequence("validity").map_err(malformed)?;
        let read_time = |r: &mut Reader<'_>, what: &str| -> Result<SystemTime, X509Error> {
            let tlv = r.read_tlv().map_err(malformed)?;
            parse_x509_time(tlv.tag, tlv.content)
                .ok_or_else(|| malformed(format!("{what} is not a valid RFC 5280 time")))
        };
        let not_before = read_time(&mut validity, "notBefore")?;
        let not_after = read_time(&mut validity, "notAfter")?;
        validity.finish("validity").map_err(malformed)?;
        let subject = Name::read(&mut tbs).map_err(malformed)?;
        let public_key = SubjectPublicKeyInfo::read(&mut tbs).map_err(malformed)?;
        // issuerUniqueID [1], subjectUniqueID [2]: v2 / v3 only.
        for number in [1, 2] {
            if tbs
                .optional(Tag::context(number, false))
                .map_err(malformed)?
                .is_some()
                && version < 2
            {
                return Err(malformed("unique identifier in a version 1 certificate"));
            }
        }
        let extensions = match tbs.optional(Tag::context(3, true)).map_err(malformed)? {
            Some(tlv) => {
                if version != 3 {
                    return Err(malformed("extensions in a version 1 or 2 certificate"));
                }
                let mut wrapper = tbs.enter(&tlv).map_err(malformed)?;
                let list = read_extensions(&mut wrapper).map_err(malformed)?;
                wrapper.finish("extensions").map_err(malformed)?;
                list
            }
            None => Vec::new(),
        };
        if !tbs.is_empty() {
            let next = tbs.read_tlv().map_err(malformed)?;
            let reason = if next.tag.class == Class::Context {
                "unexpected field in TBSCertificate"
            } else {
                "unexpected data after the TBSCertificate fields"
            };
            return Err(malformed(reason));
        }
        let typed = TypedExtensions::interpret(&extensions).map_err(malformed)?;
        if subject.is_empty() && typed.subject_alt_names.as_ref().is_none_or(Vec::is_empty) {
            return Err(malformed(
                "an empty subject requires a subject alternative name",
            ));
        }
        let fingerprint = crate::digest::sha256(der)
            .map_err(|e| X509Error::malformed("certificate", e.to_string()))?;
        Ok(Self {
            inner: Arc::new(Inner {
                der: der.to_vec(),
                tbs: tbs_range,
                issuer_range,
                serial_range,
                version,
                serial,
                signature_algorithm: outer_alg,
                issuer,
                subject,
                not_before,
                not_after,
                public_key,
                extensions,
                typed,
                signature,
                fingerprint,
            }),
        })
    }

    /// The DER encoding.
    pub fn as_der(&self) -> &[u8] {
        &self.inner.der
    }

    /// The PEM encoding.
    pub fn to_pem(&self) -> String {
        pem::encode("CERTIFICATE", &self.inner.der)
    }

    /// The version: 1, 2 or 3.
    pub fn version(&self) -> u8 {
        self.inner.version
    }

    /// The serial number as an unsigned big-endian magnitude (no leading
    /// zero octets). RFC 5280 forbids negative serial numbers, but some
    /// CAs issue them; for those the two's-complement contents are
    /// returned unchanged.
    pub fn serial_number(&self) -> &[u8] {
        unsigned_magnitude(&self.inner.serial).unwrap_or(&self.inner.serial)
    }

    pub(crate) fn serial_der_content(&self) -> &[u8] {
        &self.inner.serial
    }

    /// The issuer name.
    pub fn issuer(&self) -> &Name {
        &self.inner.issuer
    }

    /// The subject name.
    pub fn subject(&self) -> &Name {
        &self.inner.subject
    }

    /// The start of the validity period.
    pub fn not_before(&self) -> SystemTime {
        self.inner.not_before
    }

    /// The end of the validity period (inclusive).
    pub fn not_after(&self) -> SystemTime {
        self.inner.not_after
    }

    /// Whether `time` lies within the validity period (both ends
    /// inclusive).
    pub fn is_valid_at(&self, time: SystemTime) -> bool {
        self.inner.not_before <= time && time <= self.inner.not_after
    }

    /// The subject public key.
    pub fn public_key(&self) -> &SubjectPublicKeyInfo {
        &self.inner.public_key
    }

    /// The algorithm the issuer signed this certificate with.
    ///
    /// # Errors
    ///
    /// [`X509Error::UnsupportedAlgorithm`] / [`X509Error::AlgorithmRefused`]
    /// when it is not one this crate verifies.
    pub fn signature_algorithm(&self) -> Result<SignatureAlgorithm, NetError> {
        Ok(self.parsed_signature_algorithm()?.algorithm)
    }

    pub(crate) fn parsed_signature_algorithm(&self) -> Result<ParsedSignatureAlgorithm, X509Error> {
        let mut r = Reader::new(&self.inner.signature_algorithm, Rules::Der);
        read_signature_algorithm(&mut r)
    }

    /// Every extension, in encoding order.
    pub fn extensions(&self) -> &[Extension] {
        &self.inner.extensions
    }

    /// `basicConstraints`.
    pub fn basic_constraints(&self) -> Option<&BasicConstraints> {
        self.inner.typed.basic_constraints.as_ref()
    }

    /// `keyUsage`.
    pub fn key_usage(&self) -> Option<&KeyUsage> {
        self.inner.typed.key_usage.as_ref()
    }

    /// `extendedKeyUsage`.
    pub fn extended_key_usage(&self) -> Option<&[KeyPurpose]> {
        self.inner.typed.extended_key_usage.as_deref()
    }

    /// `subjectAltName` (empty when absent).
    pub fn subject_alt_names(&self) -> &[GeneralName] {
        self.inner.typed.subject_alt_names.as_deref().unwrap_or(&[])
    }

    /// `issuerAltName` (empty when absent).
    pub fn issuer_alt_names(&self) -> &[GeneralName] {
        self.inner.typed.issuer_alt_names.as_deref().unwrap_or(&[])
    }

    /// `authorityKeyIdentifier`.
    pub fn authority_key_identifier(&self) -> Option<&AuthorityKeyIdentifier> {
        self.inner.typed.authority_key_id.as_ref()
    }

    /// `subjectKeyIdentifier`.
    pub fn subject_key_identifier(&self) -> Option<&[u8]> {
        self.inner.typed.subject_key_id.as_deref()
    }

    /// `cRLDistributionPoints` (empty when absent).
    pub fn crl_distribution_points(&self) -> &[DistributionPoint] {
        self.inner
            .typed
            .crl_distribution_points
            .as_deref()
            .unwrap_or(&[])
    }

    /// `authorityInfoAccess` (empty when absent).
    pub fn authority_info_access(&self) -> &[AccessDescription] {
        self.inner
            .typed
            .authority_info_access
            .as_deref()
            .unwrap_or(&[])
    }

    /// `certificatePolicies` (empty when absent).
    pub fn certificate_policies(&self) -> &[PolicyInformation] {
        self.inner
            .typed
            .certificate_policies
            .as_deref()
            .unwrap_or(&[])
    }

    /// `nameConstraints`.
    pub fn name_constraints(&self) -> Option<&NameConstraints> {
        self.inner.typed.name_constraints.as_ref()
    }

    /// The critical extensions this implementation does not process
    /// (dotted OIDs). Path validation refuses a certificate with any.
    pub fn unhandled_critical_extensions(&self) -> Vec<String> {
        self.inner
            .typed
            .unhandled_critical
            .iter()
            .map(|oid| crate::asn1::Oid::from_content(oid).to_string())
            .collect()
    }

    /// The SHA-256 fingerprint of the DER encoding.
    pub fn fingerprint_sha256(&self) -> [u8; 32] {
        self.inner.fingerprint
    }

    /// Whether issuer and subject are the same name (RFC 5280 "self-issued").
    pub fn is_self_issued(&self) -> bool {
        self.inner.issuer.matches(&self.inner.subject)
    }

    pub(crate) fn typed(&self) -> &TypedExtensions {
        &self.inner.typed
    }

    /// Where the issuer `Name` (full TLV) and the serial number (INTEGER
    /// contents) lie within [`Certificate::as_der`].
    pub(crate) fn issuer_and_serial_ranges(&self) -> (Range<usize>, Range<usize>) {
        (
            self.inner.issuer_range.clone(),
            self.inner.serial_range.clone(),
        )
    }

    pub(crate) fn tbs_der(&self) -> &[u8] {
        self.inner
            .der
            .get(self.inner.tbs.clone())
            .unwrap_or_default()
    }

    pub(crate) fn signature_value(&self) -> &[u8] {
        &self.inner.signature
    }

    /// Verify that `issuer`'s key signed this certificate, under
    /// `policy`. This checks the signature only: names, validity and
    /// constraints are path validation's business.
    ///
    /// # Errors
    ///
    /// [`X509Error::SignatureInvalid`], or the algorithm errors of
    /// [`Certificate::signature_algorithm`] and the policy's refusals.
    pub fn verify_issued_by(
        &self,
        issuer: &Certificate,
        policy: &AlgorithmPolicy,
    ) -> Result<(), NetError> {
        Ok(self.check_issued_by(issuer.public_key(), policy)?)
    }

    pub(crate) fn check_issued_by(
        &self,
        issuer_key: &SubjectPublicKeyInfo,
        policy: &AlgorithmPolicy,
    ) -> Result<(), X509Error> {
        let algorithm = self.parsed_signature_algorithm()?;
        issuer_key.verify(algorithm, self.tbs_der(), self.signature_value(), policy)
    }

    /// Verify a detached `signature` over `message` made with this
    /// certificate's key, the algorithm given as a DER
    /// `AlgorithmIdentifier` (for example taken from a signed document's
    /// metadata). This proves only that the holder of the key signed;
    /// whether the certificate is trusted, valid at the signing time and
    /// not revoked is path validation's business.
    ///
    /// # Errors
    ///
    /// [`X509Error::SignatureInvalid`], [`X509Error::KeyMismatch`] when the
    /// key cannot make such signatures, and the policy's refusals.
    pub fn verify_signature(
        &self,
        algorithm: &AlgorithmIdentifier,
        message: &[u8],
        signature: &[u8],
        policy: &AlgorithmPolicy,
    ) -> Result<(), NetError> {
        let parsed = algorithm.parsed()?;
        Ok(self
            .inner
            .public_key
            .verify(parsed, message, signature, policy)?)
    }

    /// Like [`Certificate::verify_signature`] with the algorithm named
    /// directly (RSASSA-PSS with a salt as long as the hash).
    ///
    /// # Errors
    ///
    /// As [`Certificate::verify_signature`].
    pub fn verify_signature_with(
        &self,
        algorithm: SignatureAlgorithm,
        message: &[u8],
        signature: &[u8],
        policy: &AlgorithmPolicy,
    ) -> Result<(), NetError> {
        let parsed = ParsedSignatureAlgorithm {
            algorithm,
            pss_salt: algorithm
                .digest()
                .filter(|_| algorithm.is_rsa_pss())
                .map(|d| d.output_len()),
        };
        Ok(self
            .inner
            .public_key
            .verify(parsed, message, signature, policy)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_garbage() {
        assert!(Certificate::parse(&[]).is_err());
        assert!(Certificate::parse(&[0x30, 0x00]).is_err());
        assert!(Certificate::parse(&[0x30, 0x03, 0x30, 0x01, 0x00]).is_err());
        assert!(matches!(
            Certificate::parse(&vec![0; MAX_CERTIFICATE_SIZE + 1]),
            Err(X509Error::TooLarge { .. })
        ));
    }
}
