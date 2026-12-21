//! The parts of an X.509 certificate the time-stamp verifier needs: issuer
//! and serial number (to find the signer), subject key identifier, public
//! key, and the extended key usage extension. Path validation itself is
//! done by `rustls-webpki` (see [`super::verify`]).

use crate::asn1::{Asn1Error, Class, Reader, Rules, Tag};

use super::error::TsaError;
use super::oids;

/// One extension.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Extension<'a> {
    pub(crate) oid: &'a [u8],
    pub(crate) critical: bool,
    pub(crate) value: &'a [u8],
}

/// A parsed certificate, borrowing from its DER encoding.
#[derive(Debug, Clone)]
pub(crate) struct Certificate<'a> {
    pub(crate) der: &'a [u8],
    /// The issuer `Name`, whole element.
    pub(crate) issuer: &'a [u8],
    /// The serial number INTEGER contents.
    pub(crate) serial: &'a [u8],
    /// The whole `SubjectPublicKeyInfo` element.
    pub(crate) spki: &'a [u8],
    pub(crate) key_algorithm: &'a [u8],
    /// The key algorithm parameters (whole element), if any.
    pub(crate) key_parameters: Option<&'a [u8]>,
    /// The public key bits (BIT STRING contents without the unused-bits
    /// octet).
    pub(crate) public_key: &'a [u8],
    pub(crate) extensions: Vec<Extension<'a>>,
}

impl<'a> Certificate<'a> {
    pub(crate) fn parse(der: &'a [u8]) -> Result<Self, TsaError> {
        Self::parse_inner(der).map_err(|e| TsaError::malformed(format!("certificate: {e}")))
    }

    fn parse_inner(der: &'a [u8]) -> Result<Self, Asn1Error> {
        let mut outer = Reader::new(der, Rules::Der);
        let mut cert = outer.sequence("Certificate")?;
        outer.finish("Certificate")?;
        let mut tbs = cert.sequence("TBSCertificate")?;
        let _signature_algorithm = cert.sequence("signatureAlgorithm")?;
        cert.primitive(Tag::BIT_STRING, "signatureValue")?;
        cert.finish("Certificate")?;

        if let Some(version) = tbs.optional(Tag::context(0, true))? {
            let mut v = tbs.enter(&version)?;
            v.i64(Tag::INTEGER, "version")?;
            v.finish("version")?;
        }
        let serial = tbs.integer_bytes(Tag::INTEGER, "serialNumber")?;
        tbs.sequence("signature")?;
        let issuer = tbs.expect(Tag::SEQUENCE, "issuer")?.raw;
        tbs.sequence("validity")?;
        tbs.expect(Tag::SEQUENCE, "subject")?;
        let spki_tlv = tbs.expect(Tag::SEQUENCE, "subjectPublicKeyInfo")?;
        let mut spki = tbs.enter(&spki_tlv)?;
        let mut algorithm = spki.sequence("algorithm")?;
        let key_algorithm = algorithm.oid("public key algorithm")?;
        let key_parameters = if algorithm.is_empty() {
            None
        } else {
            Some(algorithm.read_tlv()?.raw)
        };
        algorithm.finish("algorithm")?;
        let bits = spki.primitive(Tag::BIT_STRING, "subjectPublicKey")?;
        spki.finish("subjectPublicKeyInfo")?;
        let public_key = match bits.split_first() {
            Some((0, key)) => key,
            _ => return Err(spki.error("public key BIT STRING with unused bits")),
        };
        let mut extensions = Vec::new();
        while !tbs.is_empty() {
            let element = tbs.read_tlv()?;
            if element.tag.class != Class::Context {
                return Err(tbs.error("unexpected element in TBSCertificate"));
            }
            if element.tag.number == 3 && element.tag.constructed {
                let mut wrapper = tbs.enter(&element)?;
                let mut list = wrapper.sequence("extensions")?;
                wrapper.finish("extensions")?;
                while !list.is_empty() {
                    let mut ext = list.sequence("Extension")?;
                    let oid = ext.oid("extnID")?;
                    let critical = if ext.peek_tag() == Some(Tag::BOOLEAN) {
                        ext.boolean(Tag::BOOLEAN, "critical")?
                    } else {
                        false
                    };
                    let value = ext.octets(Tag::OCTET_STRING, "extnValue")?;
                    ext.finish("Extension")?;
                    if extensions.iter().any(|e: &Extension<'_>| e.oid == oid) {
                        return Err(list.error("duplicate extension"));
                    }
                    extensions.push(Extension {
                        oid,
                        critical,
                        value,
                    });
                }
            }
        }
        Ok(Self {
            der,
            issuer,
            serial,
            spki: spki_tlv.raw,
            key_algorithm,
            key_parameters,
            public_key,
            extensions,
        })
    }

    fn extension(&self, oid: &[u8]) -> Option<&Extension<'a>> {
        self.extensions.iter().find(|e| e.oid == oid)
    }

    /// The subject key identifier, if the extension is present.
    pub(crate) fn subject_key_id(&self) -> Option<&'a [u8]> {
        let ext = self.extension(oids::EXT_SUBJECT_KEY_ID)?;
        Reader::new(ext.value, Rules::Der)
            .octets(Tag::OCTET_STRING, "keyIdentifier")
            .ok()
    }

    /// RFC 3161 section 2.3: "The corresponding certificate MUST contain
    /// only one instance of the extended key usage field extension ...
    /// with KeyPurposeID having value id-kp-timeStamping. This extension
    /// MUST be critical."
    pub(crate) fn check_time_stamping_purpose(&self) -> Result<(), TsaError> {
        let purpose = |reason: &str| TsaError::CertificatePurpose {
            reason: reason.to_string(),
        };
        let ext = self
            .extension(oids::EXT_EXTENDED_KEY_USAGE)
            .ok_or_else(|| purpose("no extended key usage extension"))?;
        if !ext.critical {
            return Err(purpose("the extended key usage extension is not critical"));
        }
        let mut outer = Reader::new(ext.value, Rules::Der);
        let mut list = outer
            .sequence("ExtKeyUsageSyntax")
            .map_err(|_| purpose("malformed extended key usage"))?;
        let mut purposes = Vec::new();
        while !list.is_empty() {
            purposes.push(
                list.oid("KeyPurposeId")
                    .map_err(|_| purpose("malformed extended key usage"))?,
            );
        }
        match purposes.as_slice() {
            [only] if *only == oids::KP_TIME_STAMPING => Ok(()),
            [] => Err(purpose("empty extended key usage")),
            list if list.contains(&oids::KP_TIME_STAMPING) => Err(purpose(
                "the extended key usage has purposes besides id-kp-timeStamping",
            )),
            _ => Err(purpose("id-kp-timeStamping is not among the key purposes")),
        }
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
    }
}
