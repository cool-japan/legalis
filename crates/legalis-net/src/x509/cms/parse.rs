//! Parsing of CMS `ContentInfo` / `SignedData` (RFC 5652 section 5).
//!
//! The outer structure is read with BER definite-length rules (CMS is BER;
//! indefinite lengths and constructed OCTET STRINGs are refused as
//! unsupported), certificates and signed attributes as DER.

use crate::asn1::{Asn1Error, Class, Reader, Rules, Tag};
use crate::x509::error::X509Error;
use crate::x509::oids;

/// Largest CMS message accepted.
pub const MAX_CMS_SIZE: usize = 64 * 1024 * 1024;
/// Most signers in one message.
pub const MAX_SIGNERS: usize = 16;
/// Most certificates carried in one message.
pub const MAX_CERTIFICATES: usize = 64;
/// Most CRLs carried in one message.
pub const MAX_CRLS: usize = 16;

/// How a `SignerInfo` names its certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Sid {
    IssuerSerial { issuer: Vec<u8>, serial: Vec<u8> },
    KeyId(Vec<u8>),
}

/// One `SignerInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedSigner {
    pub(crate) sid: Sid,
    /// `digestAlgorithm` OID contents.
    pub(crate) digest_algorithm: Vec<u8>,
    /// `signedAttrs` as received (tag `[0]` included).
    pub(crate) signed_attributes: Option<Vec<u8>>,
    /// The DER `signatureAlgorithm` AlgorithmIdentifier.
    pub(crate) signature_algorithm: Vec<u8>,
    pub(crate) signature: Vec<u8>,
}

/// A `SignedData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedSignedData {
    pub(crate) content_type: Vec<u8>,
    pub(crate) content: Option<Vec<u8>>,
    pub(crate) certificates: Vec<Vec<u8>>,
    pub(crate) other_certificates: usize,
    pub(crate) crls: Vec<Vec<u8>>,
    pub(crate) signers: Vec<ParsedSigner>,
}

fn malformed(e: Asn1Error) -> X509Error {
    X509Error::malformed("CMS SignedData", e.to_string())
}

fn read_signer(set: &mut Reader<'_>) -> Result<ParsedSigner, Asn1Error> {
    let mut signer = set.sequence("SignerInfo")?;
    let version = signer.i64(Tag::INTEGER, "SignerInfo version")?;
    let sid = match signer.peek_tag() {
        Some(tag) if tag == Tag::SEQUENCE => {
            if version != 1 {
                return Err(signer.error("issuerAndSerialNumber requires SignerInfo version 1"));
            }
            let mut ias = signer.sequence("issuerAndSerialNumber")?;
            let issuer = ias.expect(Tag::SEQUENCE, "issuer")?.raw.to_vec();
            let serial = ias.integer_bytes(Tag::INTEGER, "serialNumber")?.to_vec();
            ias.finish("issuerAndSerialNumber")?;
            Sid::IssuerSerial { issuer, serial }
        }
        Some(tag) if tag == Tag::context(0, false) => {
            if version != 3 {
                return Err(signer.error("subjectKeyIdentifier requires SignerInfo version 3"));
            }
            Sid::KeyId(signer.octets(tag, "subjectKeyIdentifier")?.to_vec())
        }
        _ => return Err(signer.error("unsupported signer identifier")),
    };
    let mut digest = signer.sequence("digestAlgorithm")?;
    let digest_algorithm = digest.oid("digest algorithm")?.to_vec();
    if !digest.is_empty() {
        digest.null("digest algorithm parameters")?;
    }
    digest.finish("digestAlgorithm")?;
    let signed_attributes = signer
        .optional(Tag::context(0, true))?
        .map(|t| t.raw.to_vec());
    let signature_algorithm = signer
        .expect(Tag::SEQUENCE, "signatureAlgorithm")?
        .raw
        .to_vec();
    let signature = signer.octets(Tag::OCTET_STRING, "signature")?.to_vec();
    // Unsigned attributes [1] (counter-signatures, archive time stamps)
    // are not interpreted.
    signer.optional(Tag::context(1, true))?;
    signer.finish("SignerInfo")?;
    Ok(ParsedSigner {
        sid,
        digest_algorithm,
        signed_attributes,
        signature_algorithm,
        signature,
    })
}

/// Parse a `ContentInfo` holding a `SignedData`.
pub(crate) fn parse(der: &[u8]) -> Result<ParsedSignedData, X509Error> {
    if der.len() > MAX_CMS_SIZE {
        return Err(X509Error::TooLarge {
            what: "CMS message",
            limit: MAX_CMS_SIZE,
        });
    }
    let mut outer = Reader::new(der, Rules::Ber);
    let mut content_info = outer.sequence("ContentInfo").map_err(malformed)?;
    outer.finish("ContentInfo").map_err(malformed)?;
    if content_info.oid("contentType").map_err(malformed)? != oids::SIGNED_DATA {
        return Err(X509Error::unsupported(
            "CMS content types other than SignedData",
        ));
    }
    let mut explicit = content_info
        .constructed(Tag::context(0, true), "content")
        .map_err(malformed)?;
    content_info.finish("ContentInfo").map_err(malformed)?;
    let mut sd = explicit.sequence("SignedData").map_err(malformed)?;
    explicit.finish("content").map_err(malformed)?;

    let version = sd
        .i64(Tag::INTEGER, "SignedData version")
        .map_err(malformed)?;
    if !(1..=5).contains(&version) {
        return Err(X509Error::malformed(
            "CMS SignedData",
            "unsupported version",
        ));
    }
    let mut digest_set = sd
        .constructed(Tag::SET, "digestAlgorithms")
        .map_err(malformed)?;
    let mut digests = 0;
    while !digest_set.is_empty() {
        digests += 1;
        if digests > MAX_SIGNERS * 4 {
            return Err(X509Error::TooLarge {
                what: "CMS digest algorithms",
                limit: MAX_SIGNERS * 4,
            });
        }
        digest_set.read_tlv().map_err(malformed)?;
    }
    let mut encap = sd.sequence("encapContentInfo").map_err(malformed)?;
    let content_type = encap.oid("eContentType").map_err(malformed)?.to_vec();
    let content = match encap.optional(Tag::context(0, true)).map_err(malformed)? {
        Some(tlv) => {
            let mut inner = encap.enter(&tlv).map_err(malformed)?;
            let octets = inner.read_tlv().map_err(malformed)?;
            inner.finish("eContent").map_err(malformed)?;
            if octets.tag == Tag::new(Class::Universal, true, 4) {
                return Err(X509Error::unsupported(
                    "constructed (BER segmented) eContent; re-encode the message as DER",
                ));
            }
            if octets.tag != Tag::OCTET_STRING {
                return Err(X509Error::malformed(
                    "CMS SignedData",
                    "eContent is not an OCTET STRING",
                ));
            }
            Some(octets.content.to_vec())
        }
        None => None,
    };
    encap.finish("encapContentInfo").map_err(malformed)?;

    let mut certificates = Vec::new();
    let mut other_certificates = 0;
    if let Some(tlv) = sd.optional(Tag::context(0, true)).map_err(malformed)? {
        let mut set = sd.enter(&tlv).map_err(malformed)?;
        while !set.is_empty() {
            let choice = set.read_tlv().map_err(malformed)?;
            if certificates.len() + other_certificates >= MAX_CERTIFICATES {
                return Err(X509Error::TooLarge {
                    what: "CMS certificates",
                    limit: MAX_CERTIFICATES,
                });
            }
            if choice.tag == Tag::SEQUENCE {
                certificates.push(choice.raw.to_vec());
            } else {
                // Attribute certificates and other formats: not used.
                other_certificates += 1;
            }
        }
    }
    let mut crls = Vec::new();
    if let Some(tlv) = sd.optional(Tag::context(1, true)).map_err(malformed)? {
        let mut set = sd.enter(&tlv).map_err(malformed)?;
        while !set.is_empty() {
            let choice = set.read_tlv().map_err(malformed)?;
            if crls.len() >= MAX_CRLS {
                return Err(X509Error::TooLarge {
                    what: "CMS CRLs",
                    limit: MAX_CRLS,
                });
            }
            if choice.tag == Tag::SEQUENCE {
                crls.push(choice.raw.to_vec());
            }
        }
    }
    let mut signer_set = sd.constructed(Tag::SET, "signerInfos").map_err(malformed)?;
    sd.finish("SignedData").map_err(malformed)?;
    let mut signers = Vec::new();
    while !signer_set.is_empty() {
        if signers.len() >= MAX_SIGNERS {
            return Err(X509Error::TooLarge {
                what: "CMS signers",
                limit: MAX_SIGNERS,
            });
        }
        signers.push(read_signer(&mut signer_set).map_err(malformed)?);
    }
    Ok(ParsedSignedData {
        content_type,
        content,
        certificates,
        other_certificates,
        crls,
        signers,
    })
}
