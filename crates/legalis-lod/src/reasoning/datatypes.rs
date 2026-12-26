//! The datatypes of OWL 2 RL (*OWL 2 Profiles*, section 4.2) and the values
//! of their literals.

use oxixml_xsd::{DateTime, Double, Float};
use std::cmp::Ordering;
use std::str::FromStr;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";

/// The names of the supported datatypes in the XML Schema namespace.
const XSD_NAMES: [&str; 29] = [
    "anyURI",
    "base64Binary",
    "boolean",
    "byte",
    "dateTime",
    "dateTimeStamp",
    "decimal",
    "double",
    "float",
    "hexBinary",
    "int",
    "integer",
    "language",
    "long",
    "Name",
    "NCName",
    "negativeInteger",
    "NMTOKEN",
    "nonNegativeInteger",
    "nonPositiveInteger",
    "normalizedString",
    "positiveInteger",
    "short",
    "string",
    "token",
    "unsignedByte",
    "unsignedInt",
    "unsignedLong",
    "unsignedShort",
];

/// The full IRIs of the supported datatypes.
pub(super) fn all() -> impl Iterator<Item = String> {
    XSD_NAMES.iter().map(|name| format!("{XSD}{name}")).chain([
        format!("{RDF}PlainLiteral"),
        format!("{RDF}XMLLiteral"),
        format!("{RDFS}Literal"),
    ])
}

/// A number of any size: its sign, the digits before the point without
/// leading zeros, and those after it without trailing zeros.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Decimal {
    negative: bool,
    whole: String,
    fraction: String,
}

impl Decimal {
    fn parse(text: &str) -> Option<Self> {
        let (negative, digits) = match text.as_bytes().first()? {
            b'-' => (true, &text[1..]),
            b'+' => (false, &text[1..]),
            _ => (false, text),
        };
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let numeric = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
        if !numeric(whole) || !numeric(fraction) || (whole.is_empty() && fraction.is_empty()) {
            return None;
        }
        let whole = whole.trim_start_matches('0').to_string();
        let fraction = fraction.trim_end_matches('0').to_string();
        Some(Self {
            negative: negative && !(whole.is_empty() && fraction.is_empty()),
            whole,
            fraction,
        })
    }

    fn is_zero(&self) -> bool {
        self.whole.is_empty() && self.fraction.is_empty()
    }

    /// Compares an integer with a bound that is written without zeros in
    /// front, `0` being the empty text.
    fn within(&self, low: Option<(bool, &str)>, high: Option<(bool, &str)>) -> bool {
        let compare = |(negative, digits): (bool, &str)| {
            let size = |a: &str, b: &str| a.len().cmp(&b.len()).then_with(|| a.cmp(b));
            match (self.negative, negative) {
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => size(&self.whole, digits),
                (true, true) => size(digits, &self.whole),
            }
        };
        low.is_none_or(|bound| compare(bound).is_ge())
            && high.is_none_or(|bound| compare(bound).is_le())
    }
}

/// The value of a literal of a supported datatype. Two literals are the same
/// in OWL exactly when their values are equal here: the value spaces of
/// numbers, `xsd:float` and `xsd:double` have nothing in common, and two
/// times in different time zones are not the same even at the same instant.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Value {
    Decimal(Decimal),
    Float(u32),
    Double(u64),
    Text(String),
    Tagged(String, String),
    Boolean(bool),
    Hex(Vec<u8>),
    Base64(String),
    Uri(String),
    /// The canonical text, and whether it has a time zone.
    DateTime(String, bool),
    /// The text; two texts may stand for one value.
    Xml(String),
    /// The literal is not one of its datatype.
    IllTyped,
}

impl Value {
    /// `None` when the datatype is not one of OWL 2 RL, or when the time is
    /// outside of what can be represented here.
    pub(super) fn parse(text: &str, datatype: &str, language: &str) -> Option<Self> {
        if !language.is_empty() {
            return Some(Self::Tagged(text.to_string(), language.to_string()));
        }
        let name = match datatype.strip_prefix(XSD) {
            Some(name) => name,
            None if datatype == format!("{RDF}XMLLiteral") => {
                return Some(Self::Xml(text.to_string()));
            }
            None if datatype == format!("{RDF}PlainLiteral") => {
                return Some(match text.rsplit_once('@') {
                    None => Self::IllTyped,
                    Some((text, "")) => Self::Text(text.to_string()),
                    Some((text, tag)) => Self::Tagged(text.to_string(), tag.to_ascii_lowercase()),
                });
            }
            None => return None,
        };
        let value = match name {
            "string" | "normalizedString" | "token" | "language" | "Name" | "NCName"
            | "NMTOKEN" => Some(Self::Text(text.to_string())),
            "boolean" => match text {
                "true" | "1" => Some(Self::Boolean(true)),
                "false" | "0" => Some(Self::Boolean(false)),
                _ => None,
            },
            "float" => Float::from_str(text)
                .ok()
                .map(|x| Self::Float(f32::from(x).to_bits())),
            "double" => Double::from_str(text)
                .ok()
                .map(|x| Self::Double(f64::from(x).to_bits())),
            "anyURI" => Some(Self::Uri(text.to_string())),
            "hexBinary" => legalis_crypto::encoding::hex_decode(text)
                .ok()
                .map(Self::Hex),
            "base64Binary" => base64(text).map(Self::Base64),
            "dateTime" | "dateTimeStamp" => match DateTime::from_str(text) {
                Ok(time) => Some(Self::DateTime(
                    time.to_string(),
                    time.timezone_offset().is_some(),
                )),
                // It may be a time that is only out of range.
                Err(_) if text.contains('T') && text.len() > 18 => return None,
                Err(_) => None,
            },
            _ if XSD_NAMES.contains(&name) => {
                let integer = name != "decimal";
                Decimal::parse(text)
                    .filter(|_| !(integer && text.contains('.')))
                    .map(Self::Decimal)
            }
            _ => return None,
        };
        Some(
            value
                .filter(|value| value.is_in(datatype))
                .unwrap_or(Self::IllTyped),
        )
    }

    /// Whether the value is known to differ from another one.
    pub(super) fn differs_from(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::IllTyped, _) | (_, Self::IllTyped) | (Self::Xml(_), Self::Xml(_)) => false,
            (a, b) => a != b,
        }
    }

    /// Whether the value belongs to a supported datatype.
    pub(super) fn is_in(&self, datatype: &str) -> bool {
        if *self == Self::IllTyped {
            return false;
        }
        if datatype == format!("{RDFS}Literal") {
            return true;
        }
        let Some(name) = datatype.strip_prefix(XSD) else {
            return match self {
                Self::Text(_) | Self::Tagged(..) => datatype == format!("{RDF}PlainLiteral"),
                Self::Xml(_) => datatype == format!("{RDF}XMLLiteral"),
                _ => false,
            };
        };
        match self {
            Self::Decimal(number) => number_is_in(number, name),
            Self::Float(_) => name == "float",
            Self::Double(_) => name == "double",
            Self::Boolean(_) => name == "boolean",
            Self::Hex(_) => name == "hexBinary",
            Self::Base64(_) => name == "base64Binary",
            Self::Uri(_) => name == "anyURI",
            Self::DateTime(_, zoned) => name == "dateTime" || (*zoned && name == "dateTimeStamp"),
            Self::Text(text) => text_is_in(text, name),
            Self::Tagged(..) | Self::Xml(_) | Self::IllTyped => false,
        }
    }
}

fn number_is_in(number: &Decimal, name: &str) -> bool {
    if name == "decimal" {
        return true;
    }
    if !number.fraction.is_empty() {
        return false;
    }
    let signed = |low: &'static str, high: &'static str| {
        number.within(Some((true, low)), Some((false, high)))
    };
    let unsigned = |high: &'static str| number.within(Some((false, "")), Some((false, high)));
    match name {
        "integer" => true,
        "nonNegativeInteger" => !number.negative,
        "positiveInteger" => !number.negative && !number.is_zero(),
        "nonPositiveInteger" => number.negative || number.is_zero(),
        "negativeInteger" => number.negative,
        "long" => signed("9223372036854775808", "9223372036854775807"),
        "int" => signed("2147483648", "2147483647"),
        "short" => signed("32768", "32767"),
        "byte" => signed("128", "127"),
        "unsignedLong" => unsigned("18446744073709551615"),
        "unsignedInt" => unsigned("4294967295"),
        "unsignedShort" => unsigned("65535"),
        "unsignedByte" => unsigned("255"),
        _ => false,
    }
}

fn text_is_in(text: &str, name: &str) -> bool {
    let token = || {
        !text.contains(['\t', '\n', '\r']) && !text.contains("  ") && text.trim_matches(' ') == text
    };
    match name {
        "string" => true,
        "normalizedString" => !text.contains(['\t', '\n', '\r']),
        "token" => token(),
        "language" => {
            let mut parts = text.split('-');
            let fits = |part: &str| (1..=8).contains(&part.len());
            parts
                .next()
                .is_some_and(|p| fits(p) && p.bytes().all(|b| b.is_ascii_alphabetic()))
                && parts.all(|p| fits(p) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
        }
        "NMTOKEN" => !text.is_empty() && text.chars().all(is_name_char),
        "Name" | "NCName" => {
            text.chars().next().is_some_and(is_name_start)
                && text.chars().all(is_name_char)
                && (name == "Name" || !text.contains(':'))
        }
        _ => false,
    }
}

/// `NameStartChar` of XML 1.0.
fn is_name_start(c: char) -> bool {
    matches!(c,
        ':' | '_' | 'A'..='Z' | 'a'..='z'
        | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
        | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

/// `NameChar` of XML 1.0.
fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}'
            | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

/// The text of a base64 literal without its spaces, `None` when it is none.
fn base64(text: &str) -> Option<String> {
    let plain: String = text.chars().filter(|c| *c != ' ').collect();
    legalis_crypto::encoding::base64_decode(&plain).ok()?;
    Some(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str, name: &str) -> Option<Value> {
        Value::parse(text, &format!("{XSD}{name}"), "")
    }

    #[test]
    fn literals_with_one_value_are_equal() {
        for (a, a_type, b, b_type) in [
            ("1", "integer", "+01", "integer"),
            ("1", "byte", "1.0", "decimal"),
            ("-0", "integer", "0", "nonNegativeInteger"),
            ("true", "boolean", "1", "boolean"),
            ("a", "string", "a", "NCName"),
            ("0a", "hexBinary", "0A", "hexBinary"),
            ("1e1", "double", "10", "double"),
            (
                "2026-01-01T00:00:00Z",
                "dateTime",
                "2026-01-01T00:00:00.0+00:00",
                "dateTimeStamp",
            ),
        ] {
            let (a, b) = (value(a, a_type).unwrap(), value(b, b_type).unwrap());
            assert_ne!(a, Value::IllTyped);
            assert_eq!(a, b);
        }
        for (a, a_type, b, b_type) in [
            ("1", "integer", "1", "double"),
            ("1", "float", "1", "double"),
            ("a", "string", "a", "anyURI"),
            (
                "2026-01-01T00:00:00Z",
                "dateTime",
                "2026-01-01T01:00:00+01:00",
                "dateTime",
            ),
        ] {
            let (a, b) = (value(a, a_type).unwrap(), value(b, b_type).unwrap());
            assert!(a.differs_from(&b), "{a:?} {b:?}");
        }
    }

    #[test]
    fn values_belong_to_the_types_that_contain_them() {
        let belongs = |text: &str, name: &str, other: &str| {
            value(text, name).unwrap().is_in(&format!("{XSD}{other}"))
        };
        for (text, name, other) in [
            ("-128", "integer", "byte"),
            ("18446744073709551615", "integer", "unsignedLong"),
            ("5.0", "decimal", "positiveInteger"),
            ("de-CH", "string", "language"),
            ("a b", "string", "token"),
        ] {
            assert!(belongs(text, name, other), "{text} {other}");
        }
        for (text, name, other) in [
            ("-129", "integer", "byte"),
            ("18446744073709551616", "integer", "unsignedLong"),
            ("5.1", "decimal", "integer"),
            ("0", "integer", "positiveInteger"),
            ("a  b", "string", "token"),
            ("1a", "string", "Name"),
            ("2026-01-01T00:00:00", "dateTime", "dateTimeStamp"),
        ] {
            assert!(!belongs(text, name, other), "{text} {other}");
        }
        for (text, name) in [
            ("x", "integer"),
            ("1.0", "integer"),
            ("300", "byte"),
            ("", "decimal"),
            ("yes", "boolean"),
            ("0", "hexBinary"),
            ("tomorrow", "dateTime"),
        ] {
            assert_eq!(value(text, name), Some(Value::IllTyped), "{text} {name}");
        }
        assert_eq!(value("2026-01-01", "date"), None);
        assert_eq!(all().count(), 32);
    }
}
