//! `GeneralName` (RFC 5280 section 4.2.1.6): the name forms of subject
//! alternative names, distribution points, access descriptions and name
//! constraints.

use std::fmt;
use std::net::IpAddr;

use crate::asn1::{Asn1Error, Class, Oid, Reader, Rules, Tag};

use super::name::Name;

/// Most names accepted in one `GeneralNames` sequence.
const MAX_NAMES: usize = 256;

/// One `GeneralName`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GeneralName {
    /// `otherName` `[0]`: a type OID (dotted) and the DER of its value.
    OtherName {
        /// The type identifier, dotted.
        type_id: String,
        /// The DER encoding of the value (inside the `[0]` wrapper).
        value: Vec<u8>,
    },
    /// `rfc822Name` `[1]`: an e-mail address (or, in a name constraint, a
    /// host or domain).
    Email(String),
    /// `dNSName` `[2]`.
    Dns(String),
    /// `x400Address` `[3]`: the contents octets, not interpreted.
    X400Address(Vec<u8>),
    /// `directoryName` `[4]`.
    DirectoryName(Name),
    /// `ediPartyName` `[5]`: the contents octets, not interpreted.
    EdiPartyName(Vec<u8>),
    /// `uniformResourceIdentifier` `[6]`.
    Uri(String),
    /// `iPAddress` `[7]`: 4 or 16 octets in a certificate, an address
    /// followed by a mask (8 or 32 octets) in a name constraint.
    IpAddress(Vec<u8>),
    /// `registeredID` `[8]`, dotted.
    RegisteredId(String),
}

impl GeneralName {
    /// The address, when this is an [`GeneralName::IpAddress`] of 4 or 16
    /// octets.
    pub fn ip_addr(&self) -> Option<IpAddr> {
        match self {
            Self::IpAddress(bytes) => match bytes.len() {
                4 => <[u8; 4]>::try_from(bytes.as_slice()).ok().map(IpAddr::from),
                16 => <[u8; 16]>::try_from(bytes.as_slice())
                    .ok()
                    .map(IpAddr::from),
                _ => None,
            },
            _ => None,
        }
    }

    /// Read one `GeneralName` from `r`.
    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Asn1Error> {
        let tlv = r.read_tlv()?;
        if tlv.tag.class != Class::Context {
            return Err(r.error("GeneralName is not context-tagged"));
        }
        let text = |what: &str| -> Result<String, Asn1Error> {
            if tlv.tag.constructed || !tlv.content.is_ascii() {
                return Err(r.error(format!("{what} is not a primitive IA5String")));
            }
            Ok(String::from_utf8_lossy(tlv.content).into_owned())
        };
        Ok(match (tlv.tag.number, tlv.tag.constructed) {
            (0, true) => {
                let mut inner = r.enter(&tlv)?;
                let type_id = Oid::from_content(inner.oid("otherName type-id")?).to_string();
                let wrapper = inner.expect(Tag::context(0, true), "otherName value")?;
                inner.finish("otherName")?;
                Self::OtherName {
                    type_id,
                    value: wrapper.content.to_vec(),
                }
            }
            (1, _) => Self::Email(text("rfc822Name")?),
            (2, _) => Self::Dns(text("dNSName")?),
            (3, true) => Self::X400Address(tlv.content.to_vec()),
            (4, true) => {
                let mut inner = r.enter(&tlv)?;
                let name = Name::read(&mut inner)?;
                inner.finish("directoryName")?;
                Self::DirectoryName(name)
            }
            (5, true) => Self::EdiPartyName(tlv.content.to_vec()),
            (6, _) => Self::Uri(text("uniformResourceIdentifier")?),
            (7, false) => match tlv.content.len() {
                4 | 8 | 16 | 32 => Self::IpAddress(tlv.content.to_vec()),
                _ => return Err(r.error("iPAddress of an invalid length")),
            },
            (8, false) => {
                if !crate::asn1::is_valid_oid(tlv.content) {
                    return Err(r.error("malformed registeredID"));
                }
                Self::RegisteredId(Oid::from_content(tlv.content).to_string())
            }
            _ => return Err(r.error("invalid GeneralName")),
        })
    }

    /// The `[n]` tag number of this name form.
    pub(crate) fn form(&self) -> u32 {
        match self {
            Self::OtherName { .. } => 0,
            Self::Email(_) => 1,
            Self::Dns(_) => 2,
            Self::X400Address(_) => 3,
            Self::DirectoryName(_) => 4,
            Self::EdiPartyName(_) => 5,
            Self::Uri(_) => 6,
            Self::IpAddress(_) => 7,
            Self::RegisteredId(_) => 8,
        }
    }
}

impl fmt::Display for GeneralName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherName { type_id, .. } => write!(f, "otherName:{type_id}"),
            Self::Email(v) => write!(f, "email:{v}"),
            Self::Dns(v) => write!(f, "DNS:{v}"),
            Self::X400Address(_) => f.write_str("x400Address"),
            Self::DirectoryName(n) => write!(f, "dirName:{n}"),
            Self::EdiPartyName(_) => f.write_str("ediPartyName"),
            Self::Uri(v) => write!(f, "URI:{v}"),
            Self::IpAddress(bytes) => match self.ip_addr() {
                Some(ip) => write!(f, "IP:{ip}"),
                None => write!(f, "IP:{}", hex::encode(bytes)),
            },
            Self::RegisteredId(v) => write!(f, "RID:{v}"),
        }
    }
}

/// Read `GeneralNames` (a SEQUENCE OF GeneralName) whose contents are in
/// `r`.
pub(crate) fn read_general_names(r: &mut Reader<'_>) -> Result<Vec<GeneralName>, Asn1Error> {
    let mut names = Vec::new();
    while !r.is_empty() {
        if names.len() >= MAX_NAMES {
            return Err(r.error("too many general names"));
        }
        names.push(GeneralName::read(r)?);
    }
    Ok(names)
}

/// Parse a DER `GeneralNames` element.
pub(crate) fn parse_general_names(der: &[u8]) -> Result<Vec<GeneralName>, Asn1Error> {
    let mut outer = Reader::new(der, Rules::Der);
    let mut seq = outer.sequence("GeneralNames")?;
    outer.finish("GeneralNames")?;
    let names = read_general_names(&mut seq)?;
    if names.is_empty() {
        return Err(seq.error("empty GeneralNames"));
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms() -> Result<(), Asn1Error> {
        // SEQUENCE { [2] "a.example", [7] 127.0.0.1, [6] "http://x/" }
        let der = [
            0x30, 0x1a, 0x82, 0x09, b'a', b'.', b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x87,
            0x04, 127, 0, 0, 1, 0x86, 0x07, b'h', b't', b't', b'p', b':', b'/', b'/',
        ];
        let names = parse_general_names(&der)?;
        assert_eq!(names[0], GeneralName::Dns("a.example".into()));
        assert_eq!(names[1].ip_addr(), Some(IpAddr::from([127, 0, 0, 1])));
        assert_eq!(names[2].to_string(), "URI:http://");
        assert!(parse_general_names(&[0x30, 0x03, 0x87, 0x01, 0x00]).is_err());
        assert!(parse_general_names(&[0x30, 0x00]).is_err());
        Ok(())
    }
}
