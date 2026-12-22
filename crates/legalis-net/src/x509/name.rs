//! Distinguished names: parsing, RFC 4514 text, attribute access and the
//! name comparison of RFC 5280 section 7.1.

use std::fmt;

use crate::asn1::{Asn1Error, Oid, Reader, Rules, Tag};

use super::oids;

/// Most relative distinguished names accepted in one name.
const MAX_RDNS: usize = 64;
/// Most attributes accepted in one relative distinguished name.
const MAX_ATTRIBUTES_PER_RDN: usize = 16;

/// One `AttributeTypeAndValue` of a distinguished name.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct AttributeTypeAndValue {
    oid: Vec<u8>,
    tag: Tag,
    value: Vec<u8>,
}

impl fmt::Debug for AttributeTypeAndValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={}", self.type_name(), self.value_text())
    }
}

impl AttributeTypeAndValue {
    /// The attribute type as a dotted OID (for example `2.5.4.3` for the
    /// common name).
    pub fn oid(&self) -> String {
        Oid::from_content(&self.oid).to_string()
    }

    /// The RFC 4514 short name (`CN`, `O`, ...) or the dotted OID.
    pub fn type_name(&self) -> String {
        short_name(&self.oid).map_or_else(|| self.oid(), str::to_string)
    }

    /// The value as text, when it is one of the directory string types
    /// (UTF8String, PrintableString, IA5String, TeletexString, BMPString,
    /// UniversalString) and decodes; `None` otherwise.
    pub fn value_string(&self) -> Option<String> {
        decode_string(self.tag, &self.value)
    }

    /// The value as RFC 4514 text: the string, or `#` and the hex of its
    /// DER encoding when it is not a string.
    fn value_text(&self) -> String {
        match self.value_string() {
            Some(text) => escape_rfc4514(&text),
            None => {
                let mut der = crate::asn1::Writer::new();
                der.tlv(self.tag, &self.value);
                format!("#{}", hex::encode(der.into_bytes()))
            }
        }
    }
}

/// An X.509 `Name` (a distinguished name).
///
/// Equality (`==`) compares the DER encodings. Path validation compares
/// names as RFC 5280 section 7.1 asks (see [`Name::matches`]).
///
/// ```
/// use legalis_net::x509::Certificate;
///
/// # let pki = legalis_net::test_util::TestPki::generate()?;
/// let cert = Certificate::from_der(pki.ca_der())?;
/// // RFC 4514 text lists the most specific RDN first.
/// assert!(cert.subject().to_string().contains("CN=legalis-net test CA"));
/// assert_eq!(cert.subject().common_name().as_deref().map(|cn| cn.starts_with("legalis")), Some(true));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Name {
    der: Vec<u8>,
    rdns: Vec<Vec<AttributeTypeAndValue>>,
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Name({self})")
    }
}

impl fmt::Display for Name {
    /// RFC 4514 text: the last RDN first, attributes of one RDN joined by
    /// `+`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for rdn in self.rdns.iter().rev() {
            if !first {
                f.write_str(",")?;
            }
            first = false;
            let mut first_ava = true;
            for ava in rdn {
                if !first_ava {
                    f.write_str("+")?;
                }
                first_ava = false;
                write!(f, "{}={}", ava.type_name(), ava.value_text())?;
            }
        }
        Ok(())
    }
}

impl Name {
    /// Parse a DER `Name`.
    pub(crate) fn parse(der: &[u8]) -> Result<Self, Asn1Error> {
        let mut outer = Reader::new(der, Rules::Der);
        let name = Self::read(&mut outer)?;
        outer.finish("Name")?;
        Ok(name)
    }

    /// Read one `Name` element from `r`.
    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Asn1Error> {
        let tlv = r.expect(Tag::SEQUENCE, "Name")?;
        let mut seq = r.enter(&tlv)?;
        let mut rdns = Vec::new();
        while !seq.is_empty() {
            if rdns.len() >= MAX_RDNS {
                return Err(seq.error("too many relative distinguished names"));
            }
            let mut set = seq.constructed(Tag::SET, "RelativeDistinguishedName")?;
            let mut rdn = Vec::new();
            while !set.is_empty() {
                if rdn.len() >= MAX_ATTRIBUTES_PER_RDN {
                    return Err(set.error("too many attributes in one RDN"));
                }
                let mut ava = set.sequence("AttributeTypeAndValue")?;
                let oid = ava.oid("attribute type")?.to_vec();
                let value = ava.read_tlv()?;
                ava.finish("AttributeTypeAndValue")?;
                rdn.push(AttributeTypeAndValue {
                    oid,
                    tag: value.tag,
                    value: value.content.to_vec(),
                });
            }
            if rdn.is_empty() {
                return Err(seq.error("empty RelativeDistinguishedName"));
            }
            rdns.push(rdn);
        }
        Ok(Self {
            der: tlv.raw.to_vec(),
            rdns,
        })
    }

    /// The DER encoding.
    pub fn as_der(&self) -> &[u8] {
        &self.der
    }

    /// Whether the name has no RDN (allowed for subjects that carry their
    /// identity in the subject alternative name).
    pub fn is_empty(&self) -> bool {
        self.rdns.is_empty()
    }

    /// The relative distinguished names, most significant (for example the
    /// country) first, as encoded.
    pub fn rdns(&self) -> &[Vec<AttributeTypeAndValue>] {
        &self.rdns
    }

    /// Every attribute, in encoding order.
    pub fn attributes(&self) -> impl Iterator<Item = &AttributeTypeAndValue> {
        self.rdns.iter().flatten()
    }

    /// The string values of every attribute of type `oid` (dotted).
    pub fn values_of(&self, oid: &str) -> Vec<String> {
        let Some(wanted) = Oid::parse(oid) else {
            return Vec::new();
        };
        self.attributes()
            .filter(|a| a.oid == wanted.content())
            .filter_map(AttributeTypeAndValue::value_string)
            .collect()
    }

    /// The most specific (last) common name, if any.
    pub fn common_name(&self) -> Option<String> {
        self.attributes()
            .filter(|a| a.oid == oids::AT_COMMON_NAME)
            .filter_map(AttributeTypeAndValue::value_string)
            .last()
    }

    /// The `emailAddress` attributes (legacy e-mail addresses in subject
    /// names, which RFC 5280 section 4.2.1.10 subjects to `rfc822Name`
    /// constraints).
    pub(crate) fn email_addresses(&self) -> Vec<String> {
        self.attributes()
            .filter(|a| a.oid == oids::AT_EMAIL_ADDRESS)
            .filter_map(AttributeTypeAndValue::value_string)
            .collect()
    }

    /// RFC 5280 section 7.1 name comparison: identical encodings, or the
    /// same RDNs (attributes of one RDN in any order) whose values compare
    /// equal after the RFC 4518 preparation this implementation performs
    /// for directory strings: leading and trailing spaces removed, inner
    /// runs of spaces collapsed, case folded. Values of other types compare
    /// by their encodings.
    pub fn matches(&self, other: &Name) -> bool {
        if self.der == other.der {
            return true;
        }
        self.rdns.len() == other.rdns.len()
            && self
                .rdns
                .iter()
                .zip(&other.rdns)
                .all(|(a, b)| rdn_matches(a, b))
    }

    /// Whether `prefix`'s RDNs are the first RDNs of this name (the
    /// `directoryName` subtree test of RFC 5280 section 4.2.1.10).
    pub(crate) fn within_subtree(&self, prefix: &Name) -> bool {
        prefix.rdns.len() <= self.rdns.len()
            && prefix
                .rdns
                .iter()
                .zip(&self.rdns)
                .all(|(a, b)| rdn_matches(a, b))
    }
}

fn rdn_matches(a: &[AttributeTypeAndValue], b: &[AttributeTypeAndValue]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut used = vec![false; b.len()];
    for ava in a {
        let found = b
            .iter()
            .enumerate()
            .position(|(i, other)| !used[i] && value_matches(ava, other));
        match found {
            Some(i) => used[i] = true,
            None => return false,
        }
    }
    true
}

fn is_directory_string(tag: Tag) -> bool {
    tag == Tag::UTF8_STRING
        || tag == Tag::PRINTABLE_STRING
        || tag == Tag::TELETEX_STRING
        || tag == Tag::BMP_STRING
        || tag == Tag::UNIVERSAL_STRING
        || tag == Tag::IA5_STRING
}

fn value_matches(a: &AttributeTypeAndValue, b: &AttributeTypeAndValue) -> bool {
    if a.oid != b.oid {
        return false;
    }
    if a.tag == b.tag && a.value == b.value {
        return true;
    }
    if is_directory_string(a.tag) && is_directory_string(b.tag) {
        return match (a.value_string(), b.value_string()) {
            (Some(x), Some(y)) => prepare(&x) == prepare(&y),
            _ => false,
        };
    }
    false
}

/// The parts of RFC 4518 string preparation applied: insignificant space
/// handling and case folding.
fn prepare(text: &str) -> String {
    let folded = text.to_lowercase();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Decode a directory string value.
pub(crate) fn decode_string(tag: Tag, value: &[u8]) -> Option<String> {
    if tag == Tag::UTF8_STRING {
        std::str::from_utf8(value).ok().map(str::to_string)
    } else if tag == Tag::PRINTABLE_STRING {
        value
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b" '()+,-./:=?".contains(&b))
            .then(|| String::from_utf8_lossy(value).into_owned())
    } else if tag == Tag::IA5_STRING {
        value
            .is_ascii()
            .then(|| String::from_utf8_lossy(value).into_owned())
    } else if tag == Tag::TELETEX_STRING {
        // Commonly Latin-1 in practice (RFC 5280 section 4.1.2.4).
        Some(value.iter().map(|&b| char::from(b)).collect())
    } else if tag == Tag::BMP_STRING {
        if !value.len().is_multiple_of(2) {
            return None;
        }
        let units: Vec<u16> = value
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).ok()
    } else if tag == Tag::UNIVERSAL_STRING {
        if !value.len().is_multiple_of(4) {
            return None;
        }
        value
            .chunks_exact(4)
            .map(|c| char::from_u32(u32::from_be_bytes([c[0], c[1], c[2], c[3]])))
            .collect()
    } else {
        None
    }
}

fn short_name(oid: &[u8]) -> Option<&'static str> {
    Some(match oid {
        o if o == oids::AT_COMMON_NAME => "CN",
        o if o == oids::AT_LOCALITY => "L",
        o if o == oids::AT_STATE => "ST",
        o if o == oids::AT_ORGANIZATION => "O",
        o if o == oids::AT_ORGANIZATIONAL_UNIT => "OU",
        o if o == oids::AT_COUNTRY => "C",
        o if o == oids::AT_STREET => "STREET",
        o if o == oids::AT_DOMAIN_COMPONENT => "DC",
        o if o == oids::AT_USER_ID => "UID",
        _ => return None,
    })
}

/// RFC 4514 section 2.4 escaping.
fn escape_rfc4514(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let count = text.chars().count();
    for (i, c) in text.chars().enumerate() {
        match c {
            ',' | '+' | '"' | '\\' | '<' | '>' | ';' => {
                out.push('\\');
                out.push(c);
            }
            '#' if i == 0 => out.push_str("\\#"),
            ' ' if i == 0 || i + 1 == count => out.push_str("\\ "),
            '\0' => out.push_str("\\00"),
            c if c.is_control() => {
                let mut buf = [0_u8; 4];
                for b in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("\\{b:02x}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asn1::Writer;

    fn name(rdns: &[&[(&[u8], Tag, &str)]]) -> Vec<u8> {
        let mut w = Writer::new();
        w.sequence(|w| {
            for rdn in rdns {
                w.constructed(Tag::SET, |w| {
                    for (oid, tag, value) in *rdn {
                        w.sequence(|w| {
                            w.oid(oid);
                            w.tlv(*tag, value.as_bytes());
                        });
                    }
                });
            }
        });
        w.into_bytes()
    }

    #[test]
    fn rfc4514_text_and_matching() -> Result<(), Asn1Error> {
        let der = name(&[
            &[(oids::AT_COUNTRY, Tag::PRINTABLE_STRING, "JP")],
            &[(oids::AT_ORGANIZATION, Tag::UTF8_STRING, "Legalis, Inc.")],
            &[
                (oids::AT_COMMON_NAME, Tag::UTF8_STRING, " Alice"),
                (oids::AT_USER_ID, Tag::UTF8_STRING, "a1"),
            ],
        ]);
        let parsed = Name::parse(&der)?;
        assert_eq!(
            parsed.to_string(),
            "CN=\\ Alice+UID=a1,O=Legalis\\, Inc.,C=JP"
        );
        assert_eq!(parsed.common_name().as_deref(), Some(" Alice"));
        assert_eq!(parsed.values_of("2.5.4.6"), vec!["JP".to_string()]);

        // Case, spacing and string type differ: still the same name.
        let other = Name::parse(&name(&[
            &[(oids::AT_COUNTRY, Tag::UTF8_STRING, "jp")],
            &[(
                oids::AT_ORGANIZATION,
                Tag::PRINTABLE_STRING,
                "LEGALIS,   INC.",
            )],
            &[
                (oids::AT_USER_ID, Tag::UTF8_STRING, "A1"),
                (oids::AT_COMMON_NAME, Tag::UTF8_STRING, "alice "),
            ],
        ]))?;
        assert!(parsed.matches(&other));
        assert_ne!(parsed, other);
        let different = Name::parse(&name(&[&[(oids::AT_COUNTRY, Tag::UTF8_STRING, "JP")]]))?;
        assert!(!parsed.matches(&different));
        assert!(parsed.within_subtree(&different));
        assert!(!different.within_subtree(&parsed));
        Ok(())
    }

    #[test]
    fn non_strings_are_hex() -> Result<(), Asn1Error> {
        let mut w = Writer::new();
        w.sequence(|w| {
            w.constructed(Tag::SET, |w| {
                w.sequence(|w| {
                    w.oid(&[0x2a, 0x03]);
                    w.integer_i64(Tag::INTEGER, 5);
                });
            });
        });
        let parsed = Name::parse(&w.into_bytes())?;
        assert_eq!(parsed.to_string(), "1.2.3=#020105");
        Ok(())
    }

    #[test]
    fn bad_names_are_refused() {
        assert!(Name::parse(&[0x30, 0x02, 0x31, 0x00]).is_err());
        assert!(Name::parse(&[0x31, 0x00]).is_err());
        assert!(decode_string(Tag::PRINTABLE_STRING, b"a@b").is_none());
        assert!(decode_string(Tag::BMP_STRING, &[0x00]).is_none());
    }
}
