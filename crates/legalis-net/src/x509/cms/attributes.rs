//! CMS signed attributes (RFC 5652 section 11, RFC 5035 ESS
//! signing-certificate, RFC 6211 algorithm protection): parsing for
//! verification and encoding for creation.

use std::time::SystemTime;

use crate::asn1::{
    Asn1Error, Class, Reader, Rules, Tag, Writer, format_x509_time, parse_x509_time,
};
use crate::x509::certificate::Certificate;
use crate::x509::digest::{DigestAlgorithm, read_digest_algorithm, write_digest_algorithm_absent};
use crate::x509::oids;

/// Most signed attributes accepted.
const MAX_ATTRIBUTES: usize = 64;

/// The signed attributes this implementation interprets. Others are
/// covered by the signature but not interpreted.
#[derive(Debug, Clone, Default)]
pub(crate) struct SignedAttributes {
    pub(crate) content_type: Vec<u8>,
    pub(crate) message_digest: Vec<u8>,
    pub(crate) signing_time: Option<SystemTime>,
    pub(crate) signing_certificate_v2: Option<Vec<u8>>,
    pub(crate) signing_certificate_v1: Option<Vec<u8>>,
    pub(crate) algorithm_protection: Option<Vec<u8>>,
}

/// Parse a received `signedAttrs` element (tag `[0]` included); returns
/// the attributes and the DER `SET OF` the signature covers.
pub(crate) fn parse(raw: &[u8]) -> Result<(SignedAttributes, Vec<u8>), String> {
    let parse = || -> Result<SignedAttributes, Asn1Error> {
        // Signed attributes MUST be DER (RFC 5652 section 5.3).
        let mut outer = Reader::new(raw, Rules::Der);
        let mut set = outer.constructed(Tag::context(0, true), "signedAttrs")?;
        outer.finish("signedAttrs")?;
        let mut seen: Vec<&[u8]> = Vec::new();
        let mut content_type = None;
        let mut message_digest = None;
        let mut attrs = SignedAttributes::default();
        while !set.is_empty() {
            if seen.len() >= MAX_ATTRIBUTES {
                return Err(set.error("too many signed attributes"));
            }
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
            let interpreted = [
                oids::ATTR_CONTENT_TYPE,
                oids::ATTR_MESSAGE_DIGEST,
                oids::ATTR_SIGNING_TIME,
                oids::ATTR_SIGNING_CERTIFICATE,
                oids::ATTR_SIGNING_CERTIFICATE_V2,
                oids::ATTR_CMS_ALGORITHM_PROTECTION,
            ]
            .contains(&kind);
            if interpreted && !single {
                return Err(set.error("an attribute has more than one value"));
            }
            match kind {
                k if k == oids::ATTR_CONTENT_TYPE => {
                    if value.tag != Tag::OID {
                        return Err(set.error("content-type is not an OID"));
                    }
                    content_type = Some(value.content.to_vec());
                }
                k if k == oids::ATTR_MESSAGE_DIGEST => {
                    if value.tag != Tag::OCTET_STRING {
                        return Err(set.error("message-digest is not an OCTET STRING"));
                    }
                    message_digest = Some(value.content.to_vec());
                }
                k if k == oids::ATTR_SIGNING_TIME => {
                    attrs.signing_time = Some(
                        parse_x509_time(value.tag, value.content)
                            .ok_or_else(|| set.error("invalid signing-time"))?,
                    );
                }
                k if k == oids::ATTR_SIGNING_CERTIFICATE_V2 => {
                    attrs.signing_certificate_v2 = Some(value.raw.to_vec());
                }
                k if k == oids::ATTR_SIGNING_CERTIFICATE => {
                    attrs.signing_certificate_v1 = Some(value.raw.to_vec());
                }
                k if k == oids::ATTR_CMS_ALGORITHM_PROTECTION => {
                    attrs.algorithm_protection = Some(value.raw.to_vec());
                }
                _ => {}
            }
        }
        attrs.content_type = content_type.ok_or_else(|| set.error("no content-type attribute"))?;
        attrs.message_digest =
            message_digest.ok_or_else(|| set.error("no message-digest attribute"))?;
        Ok(attrs)
    };
    let attrs = parse().map_err(|e| e.to_string())?;
    // The signature covers the DER SET OF: the received bytes with the
    // [0] IMPLICIT tag replaced by SET.
    let mut signed = raw.to_vec();
    if let Some(first) = signed.first_mut() {
        *first = 0x31;
    }
    Ok((attrs, signed))
}

/// `(hash algorithm, certHash, (issuer Name, serial number))` of an
/// `ESSCertID` / `ESSCertIDv2`.
type EssCertId = (DigestAlgorithm, Vec<u8>, Option<(Vec<u8>, Vec<u8>)>);

/// Check the first `ESSCertID` / `ESSCertIDv2` of an ESS
/// signing-certificate attribute value against `signer`.
pub(crate) fn check_signing_certificate(
    value: &[u8],
    v2: bool,
    signer: &Certificate,
) -> Result<(), String> {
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
        parse().map_err(|e| format!("malformed attribute: {e}"))?;
    let actual = algorithm
        .digest(signer.as_der())
        .map_err(|e| e.to_string())?;
    if actual != hash {
        return Err("the certificate hash differs".to_string());
    }
    if let Some((issuer, serial)) = issuer_serial {
        let issuer_matches = crate::x509::name::Name::parse(&issuer)
            .map(|name| name.matches(signer.issuer()))
            .unwrap_or(false);
        let serial = crate::asn1::unsigned_magnitude(&serial).unwrap_or(&serial);
        if !issuer_matches || serial != signer.serial_number() {
            return Err("issuer and serial number differ".to_string());
        }
    }
    Ok(())
}

/// Check an RFC 6211 `CMSAlgorithmProtection` value against the
/// `SignerInfo` algorithms (compared as DER).
pub(crate) fn check_algorithm_protection(
    value: &[u8],
    digest_oid: &[u8],
    signature_algorithm: &[u8],
) -> Result<(), String> {
    let parse = || -> Result<(Vec<u8>, Option<Vec<u8>>), Asn1Error> {
        let mut outer = Reader::new(value, Rules::Der);
        let mut seq = outer.sequence("CMSAlgorithmProtection")?;
        outer.finish("CMSAlgorithmProtection")?;
        let mut digest = seq.sequence("digestAlgorithm")?;
        let oid = digest.oid("digest algorithm")?.to_vec();
        if !digest.is_empty() {
            digest.null("digest parameters")?;
        }
        digest.finish("digestAlgorithm")?;
        let signature = match seq.optional(Tag::context(1, true))? {
            Some(tlv) => {
                // [1] IMPLICIT AlgorithmIdentifier: re-tag as SEQUENCE.
                let mut der = tlv.raw.to_vec();
                if let Some(first) = der.first_mut() {
                    *first = 0x30;
                }
                Some(der)
            }
            None => None,
        };
        // macAlgorithm [2] is for authenticated data only.
        seq.finish("CMSAlgorithmProtection")?;
        Ok((oid, signature))
    };
    let (oid, signature) = parse().map_err(|e| format!("malformed CMSAlgorithmProtection: {e}"))?;
    if oid != digest_oid {
        return Err("CMSAlgorithmProtection names another digest algorithm".to_string());
    }
    match signature {
        Some(sig) if sig == signature_algorithm => Ok(()),
        Some(_) => Err("CMSAlgorithmProtection names another signature algorithm".to_string()),
        None => Err("CMSAlgorithmProtection without a signature algorithm".to_string()),
    }
}

/// One encoded `Attribute`.
pub(crate) fn attribute(oid: &[u8], value: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.sequence(|w| {
        w.oid(oid);
        w.constructed(Tag::SET, value);
    });
    w.into_bytes()
}

/// The signed attributes of a new signature, as the DER `SET OF` that is
/// signed.
pub(crate) fn build(
    content_type: &[u8],
    message_digest: &[u8],
    signing_time: Option<SystemTime>,
    certificate: Option<&Certificate>,
    digest: DigestAlgorithm,
    signature_algorithm_der: &[u8],
) -> Result<Vec<u8>, crate::NetError> {
    let mut attributes = vec![
        attribute(oids::ATTR_CONTENT_TYPE, |w| w.oid(content_type)),
        attribute(oids::ATTR_MESSAGE_DIGEST, |w| {
            w.octets(Tag::OCTET_STRING, message_digest);
        }),
    ];
    if let Some(time) = signing_time {
        let (tag, text) = format_x509_time(time)?;
        attributes.push(attribute(oids::ATTR_SIGNING_TIME, |w| {
            w.tlv(tag, text.as_bytes());
        }));
    }
    // ESS signing-certificate v2 with SHA-256 (the default hash, so the
    // algorithm is omitted) and the issuer / serial number.
    if let Some(certificate) = certificate {
        let cert_hash = DigestAlgorithm::Sha256.digest(certificate.as_der())?;
        let (issuer_range, _) = certificate.issuer_and_serial_ranges();
        let issuer_der = certificate
            .as_der()
            .get(issuer_range)
            .unwrap_or_default()
            .to_vec();
        let serial = certificate.serial_der_content().to_vec();
        attributes.push(attribute(oids::ATTR_SIGNING_CERTIFICATE_V2, |w| {
            w.sequence(|w| {
                w.sequence(|w| {
                    w.sequence(|w| {
                        w.octets(Tag::OCTET_STRING, &cert_hash);
                        w.sequence(|w| {
                            w.sequence(|w| {
                                w.constructed(Tag::context(4, true), |w| w.raw(&issuer_der));
                            });
                            w.tlv(Tag::INTEGER, &serial);
                        });
                    });
                });
            });
        }));
    }
    // RFC 6211 algorithm protection (RFC 9882 section 4: SHOULD).
    let mut retagged = signature_algorithm_der.to_vec();
    if let Some(first) = retagged.first_mut() {
        *first = 0xa1;
    }
    attributes.push(attribute(oids::ATTR_CMS_ALGORITHM_PROTECTION, |w| {
        w.sequence(|w| {
            write_digest_algorithm_absent(w, digest.oid());
            w.raw(&retagged);
        });
    }));
    let mut set = Writer::new();
    set.set_of_sorted(Tag::SET, attributes);
    Ok(set.into_bytes())
}
