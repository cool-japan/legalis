//! Search filters: the RFC 4515 string form, parsed into the RFC 4511
//! `Filter` structure that goes on the wire.

mod parse;

use std::fmt;

use crate::asn1::{Asn1Error, Reader, Tag, Writer};
use crate::error::NetError;

use super::escape::escape_filter_bytes;

/// Deepest nesting of `&`, `|` and `!` accepted when parsing or decoding.
pub const MAX_FILTER_DEPTH: usize = 32;

/// An LDAP search filter (RFC 4511 section 4.5.1.7).
///
/// Build one with [`Filter::parse`] from RFC 4515 text, or with the
/// constructors, which take raw (unescaped) values, so user input never
/// needs manual escaping. [`fmt::Display`] produces the canonical RFC 4515
/// text with every special character escaped.
///
/// ```
/// use legalis_net::ldap::Filter;
///
/// let parsed = Filter::parse("(&(objectClass=person)(|(uid=al*)(mail=*@example.org)))")?;
/// let built = Filter::and([
///     Filter::equality("objectClass", "person"),
///     Filter::or([
///         Filter::substrings("uid", Some("al"), Vec::<&str>::new(), None),
///         Filter::substrings("mail", None, Vec::<&str>::new(), Some("@example.org")),
///     ]),
/// ]);
/// assert_eq!(parsed, built);
/// assert_eq!(Filter::equality("cn", "a*b").to_string(), r"(cn=a\2ab)");
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Filter {
    /// `(&...)`: every sub-filter matches.
    And(Vec<Filter>),
    /// `(|...)`: at least one sub-filter matches.
    Or(Vec<Filter>),
    /// `(!...)`: the sub-filter does not match.
    Not(Box<Filter>),
    /// `(attr=value)`.
    #[non_exhaustive]
    Equality {
        /// Attribute description.
        attribute: String,
        /// Assertion value (unescaped).
        value: Vec<u8>,
    },
    /// `(attr=initial*any*...*final)`.
    #[non_exhaustive]
    Substrings {
        /// Attribute description.
        attribute: String,
        /// The leading part, if any.
        initial: Option<Vec<u8>>,
        /// The middle parts, in order.
        any: Vec<Vec<u8>>,
        /// The trailing part, if any.
        final_part: Option<Vec<u8>>,
    },
    /// `(attr>=value)`.
    #[non_exhaustive]
    GreaterOrEqual {
        /// Attribute description.
        attribute: String,
        /// Assertion value.
        value: Vec<u8>,
    },
    /// `(attr<=value)`.
    #[non_exhaustive]
    LessOrEqual {
        /// Attribute description.
        attribute: String,
        /// Assertion value.
        value: Vec<u8>,
    },
    /// `(attr=*)`.
    #[non_exhaustive]
    Present {
        /// Attribute description.
        attribute: String,
    },
    /// `(attr~=value)`.
    #[non_exhaustive]
    Approx {
        /// Attribute description.
        attribute: String,
        /// Assertion value.
        value: Vec<u8>,
    },
    /// `(attr:dn:rule:=value)` and its variants.
    #[non_exhaustive]
    Extensible {
        /// The matching rule, if given.
        matching_rule: Option<String>,
        /// The attribute description, if given.
        attribute: Option<String>,
        /// Assertion value.
        value: Vec<u8>,
        /// Whether the attributes of the entry's DN are matched too.
        dn_attributes: bool,
    },
}

impl Filter {
    /// Parse RFC 4515 filter text. A single item without the outer
    /// parentheses (`uid=alice`) is accepted too.
    ///
    /// # Errors
    ///
    /// [`NetError::Ldap`] with [`super::LdapError::InvalidFilter`] naming the
    /// byte offset of the problem.
    pub fn parse(text: &str) -> Result<Self, NetError> {
        parse::parse(text).map_err(NetError::from)
    }

    /// `(&...)` of `filters`.
    pub fn and(filters: impl IntoIterator<Item = Filter>) -> Self {
        Self::And(filters.into_iter().collect())
    }

    /// `(|...)` of `filters`.
    pub fn or(filters: impl IntoIterator<Item = Filter>) -> Self {
        Self::Or(filters.into_iter().collect())
    }

    /// `(!filter)`.
    #[allow(clippy::should_implement_trait)]
    pub fn not(filter: Filter) -> Self {
        Self::Not(Box::new(filter))
    }

    /// `(attribute=value)` with a raw value.
    pub fn equality(attribute: impl Into<String>, value: impl AsRef<[u8]>) -> Self {
        Self::Equality {
            attribute: attribute.into(),
            value: value.as_ref().to_vec(),
        }
    }

    /// `(attribute=*)`.
    pub fn present(attribute: impl Into<String>) -> Self {
        Self::Present {
            attribute: attribute.into(),
        }
    }

    /// `(attribute>=value)`.
    pub fn greater_or_equal(attribute: impl Into<String>, value: impl AsRef<[u8]>) -> Self {
        Self::GreaterOrEqual {
            attribute: attribute.into(),
            value: value.as_ref().to_vec(),
        }
    }

    /// `(attribute<=value)`.
    pub fn less_or_equal(attribute: impl Into<String>, value: impl AsRef<[u8]>) -> Self {
        Self::LessOrEqual {
            attribute: attribute.into(),
            value: value.as_ref().to_vec(),
        }
    }

    /// `(attribute~=value)`.
    pub fn approx(attribute: impl Into<String>, value: impl AsRef<[u8]>) -> Self {
        Self::Approx {
            attribute: attribute.into(),
            value: value.as_ref().to_vec(),
        }
    }

    /// `(attribute=initial*any1*any2*final)`; empty parts are dropped.
    pub fn substrings<V: AsRef<[u8]>>(
        attribute: impl Into<String>,
        initial: Option<V>,
        any: impl IntoIterator<Item = V>,
        final_part: Option<V>,
    ) -> Self {
        let non_empty = |v: V| Some(v.as_ref().to_vec()).filter(|v| !v.is_empty());
        Self::Substrings {
            attribute: attribute.into(),
            initial: initial.and_then(non_empty),
            any: any.into_iter().filter_map(non_empty).collect(),
            final_part: final_part.and_then(non_empty),
        }
    }

    /// An extensible match.
    pub fn extensible(
        attribute: Option<String>,
        matching_rule: Option<String>,
        value: impl AsRef<[u8]>,
        dn_attributes: bool,
    ) -> Self {
        Self::Extensible {
            matching_rule,
            attribute,
            value: value.as_ref().to_vec(),
            dn_attributes,
        }
    }

    /// BER encoding (RFC 4511).
    pub(crate) fn encode(&self, w: &mut Writer) {
        let octets = |w: &mut Writer, s: &[u8]| w.octets(Tag::OCTET_STRING, s);
        match self {
            Self::And(items) => w.constructed(Tag::context(0, true), |w| {
                items.iter().for_each(|f| f.encode(w));
            }),
            Self::Or(items) => w.constructed(Tag::context(1, true), |w| {
                items.iter().for_each(|f| f.encode(w));
            }),
            Self::Not(inner) => w.constructed(Tag::context(2, true), |w| inner.encode(w)),
            Self::Equality { attribute, value } => ava(w, 3, attribute, value),
            Self::Substrings {
                attribute,
                initial,
                any,
                final_part,
            } => w.constructed(Tag::context(4, true), |w| {
                octets(w, attribute.as_bytes());
                w.sequence(|w| {
                    if let Some(v) = initial {
                        w.octets(Tag::context(0, false), v);
                    }
                    for v in any {
                        w.octets(Tag::context(1, false), v);
                    }
                    if let Some(v) = final_part {
                        w.octets(Tag::context(2, false), v);
                    }
                });
            }),
            Self::GreaterOrEqual { attribute, value } => ava(w, 5, attribute, value),
            Self::LessOrEqual { attribute, value } => ava(w, 6, attribute, value),
            Self::Present { attribute } => w.octets(Tag::context(7, false), attribute.as_bytes()),
            Self::Approx { attribute, value } => ava(w, 8, attribute, value),
            Self::Extensible {
                matching_rule,
                attribute,
                value,
                dn_attributes,
            } => w.constructed(Tag::context(9, true), |w| {
                if let Some(rule) = matching_rule {
                    w.octets(Tag::context(1, false), rule.as_bytes());
                }
                if let Some(attribute) = attribute {
                    w.octets(Tag::context(2, false), attribute.as_bytes());
                }
                w.octets(Tag::context(3, false), value);
                if *dn_attributes {
                    w.boolean(Tag::context(4, false), true);
                }
            }),
        }
    }

    /// Decode one filter from `r`.
    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, Asn1Error> {
        decode_at(r, 0)
    }

    /// Nesting depth of `&`, `|` and `!` (an item alone has depth 0).
    pub fn depth(&self) -> usize {
        match self {
            Self::And(items) | Self::Or(items) => {
                1 + items.iter().map(Filter::depth).max().unwrap_or(0)
            }
            Self::Not(inner) => 1 + inner.depth(),
            _ => 0,
        }
    }
}

fn ava(w: &mut Writer, number: u32, attribute: &str, value: &[u8]) {
    w.constructed(Tag::context(number, true), |w| {
        w.octets(Tag::OCTET_STRING, attribute.as_bytes());
        w.octets(Tag::OCTET_STRING, value);
    });
}

fn utf8(r: &Reader<'_>, bytes: &[u8], what: &str) -> Result<String, Asn1Error> {
    String::from_utf8(bytes.to_vec()).map_err(|_| r.error(format!("{what} is not UTF-8")))
}

fn decode_ava(r: &mut Reader<'_>, mut inner: Reader<'_>) -> Result<(String, Vec<u8>), Asn1Error> {
    let attribute = inner.octets(Tag::OCTET_STRING, "attribute description")?;
    let attribute = utf8(r, attribute, "attribute description")?;
    let value = inner.octets(Tag::OCTET_STRING, "assertion value")?.to_vec();
    inner.finish("attribute value assertion")?;
    Ok((attribute, value))
}

fn decode_at(r: &mut Reader<'_>, depth: usize) -> Result<Filter, Asn1Error> {
    if depth > MAX_FILTER_DEPTH {
        return Err(r.error("filter nested too deeply"));
    }
    let tlv = r.read_tlv()?;
    if tlv.tag.class != crate::asn1::Class::Context {
        return Err(r.error("expected a filter"));
    }
    let constructed = tlv.tag.constructed;
    let filter = match (tlv.tag.number, constructed) {
        (0 | 1, true) => {
            let mut inner = r.enter(&tlv)?;
            let mut items = Vec::new();
            while !inner.is_empty() {
                items.push(decode_at(&mut inner, depth + 1)?);
            }
            if tlv.tag.number == 0 {
                Filter::And(items)
            } else {
                Filter::Or(items)
            }
        }
        (2, true) => {
            let mut inner = r.enter(&tlv)?;
            let item = decode_at(&mut inner, depth + 1)?;
            inner.finish("not filter")?;
            Filter::Not(Box::new(item))
        }
        (3 | 5 | 6 | 8, true) => {
            let inner = r.enter(&tlv)?;
            let (attribute, value) = decode_ava(r, inner)?;
            match tlv.tag.number {
                3 => Filter::Equality { attribute, value },
                5 => Filter::GreaterOrEqual { attribute, value },
                6 => Filter::LessOrEqual { attribute, value },
                _ => Filter::Approx { attribute, value },
            }
        }
        (4, true) => {
            let mut inner = r.enter(&tlv)?;
            let attribute = utf8(r, inner.octets(Tag::OCTET_STRING, "type")?, "type")?;
            let mut parts = inner.sequence("substrings")?;
            inner.finish("substring filter")?;
            let (mut initial, mut any, mut final_part) = (None, Vec::new(), None);
            let mut count = 0;
            while !parts.is_empty() {
                let part = parts.read_tlv()?;
                if part.tag.constructed || part.tag.class != crate::asn1::Class::Context {
                    return Err(parts.error("malformed substring"));
                }
                match part.tag.number {
                    0 if count == 0 => initial = Some(part.content.to_vec()),
                    1 if final_part.is_none() => any.push(part.content.to_vec()),
                    2 if final_part.is_none() => final_part = Some(part.content.to_vec()),
                    _ => return Err(parts.error("misplaced substring component")),
                }
                count += 1;
            }
            if count == 0 {
                return Err(r.error("substring filter without components"));
            }
            Filter::Substrings {
                attribute,
                initial,
                any,
                final_part,
            }
        }
        (7, false) => Filter::Present {
            attribute: utf8(r, tlv.content, "attribute description")?,
        },
        (9, true) => {
            let mut inner = r.enter(&tlv)?;
            let matching_rule = match inner.optional(Tag::context(1, false))? {
                Some(t) => Some(utf8(r, t.content, "matching rule")?),
                None => None,
            };
            let attribute = match inner.optional(Tag::context(2, false))? {
                Some(t) => Some(utf8(r, t.content, "type")?),
                None => None,
            };
            let value = inner
                .octets(Tag::context(3, false), "match value")?
                .to_vec();
            let dn_attributes = if inner.peek_tag() == Some(Tag::context(4, false)) {
                inner.boolean(Tag::context(4, false), "dnAttributes")?
            } else {
                false
            };
            inner.finish("extensible match")?;
            if matching_rule.is_none() && attribute.is_none() {
                return Err(r.error("extensible match without rule or type"));
            }
            Filter::Extensible {
                matching_rule,
                attribute,
                value,
                dn_attributes,
            }
        }
        _ => return Err(r.error("unknown filter choice")),
    };
    Ok(filter)
}

impl fmt::Display for Filter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let esc = |v: &[u8]| escape_filter_bytes(v);
        match self {
            Self::And(items) | Self::Or(items) => {
                f.write_str(if matches!(self, Self::And(_)) {
                    "(&"
                } else {
                    "(|"
                })?;
                for item in items {
                    write!(f, "{item}")?;
                }
                f.write_str(")")
            }
            Self::Not(inner) => write!(f, "(!{inner})"),
            Self::Equality { attribute, value } => write!(f, "({attribute}={})", esc(value)),
            Self::GreaterOrEqual { attribute, value } => {
                write!(f, "({attribute}>={})", esc(value))
            }
            Self::LessOrEqual { attribute, value } => write!(f, "({attribute}<={})", esc(value)),
            Self::Approx { attribute, value } => write!(f, "({attribute}~={})", esc(value)),
            Self::Present { attribute } => write!(f, "({attribute}=*)"),
            Self::Substrings {
                attribute,
                initial,
                any,
                final_part,
            } => {
                write!(f, "({attribute}=")?;
                if let Some(v) = initial {
                    f.write_str(&esc(v))?;
                }
                f.write_str("*")?;
                for v in any {
                    write!(f, "{}*", esc(v))?;
                }
                if let Some(v) = final_part {
                    f.write_str(&esc(v))?;
                }
                f.write_str(")")
            }
            Self::Extensible {
                matching_rule,
                attribute,
                value,
                dn_attributes,
            } => {
                f.write_str("(")?;
                if let Some(attribute) = attribute {
                    f.write_str(attribute)?;
                }
                if *dn_attributes {
                    f.write_str(":dn")?;
                }
                if let Some(rule) = matching_rule {
                    write!(f, ":{rule}")?;
                }
                write!(f, ":={})", esc(value))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asn1::Rules;

    fn encode(filter: &Filter) -> Vec<u8> {
        let mut w = Writer::new();
        filter.encode(&mut w);
        w.into_bytes()
    }

    /// Known-answer encodings, written out by hand from RFC 4511.
    #[test]
    fn ber_known_answers() {
        // (objectClass=*) -> [7] "objectClass"
        assert_eq!(
            encode(&Filter::present("objectClass")),
            b"\x87\x0bobjectClass".to_vec()
        );
        // (&(uid=jo)(!(cn=x*))) ->
        // a0 18 { a3 09 {04 03 "uid" 04 02 "jo"}
        //         a2 0b { a4 09 { 04 02 "cn" 30 03 { 80 01 "x" } } } }
        let filter = Filter::and([
            Filter::equality("uid", "jo"),
            Filter::not(Filter::substrings(
                "cn",
                Some("x"),
                Vec::<&str>::new(),
                None,
            )),
        ]);
        let expected: Vec<u8> = [
            &[0xa0, 0x18][..],
            &[0xa3, 0x09, 0x04, 0x03],
            b"uid",
            &[0x04, 0x02],
            b"jo",
            &[0xa2, 0x0b, 0xa4, 0x09, 0x04, 0x02],
            b"cn",
            &[0x30, 0x03, 0x80, 0x01],
            b"x",
        ]
        .concat();
        assert_eq!(encode(&filter), expected);
        let mut r = Reader::new(&expected, Rules::Ber);
        assert_eq!(Filter::decode(&mut r).ok(), Some(filter));
    }

    #[test]
    fn extensible_round_trip() {
        let filter = Filter::extensible(
            Some("cn".to_string()),
            Some("2.5.13.2".to_string()),
            "Fred",
            true,
        );
        assert_eq!(filter.to_string(), "(cn:dn:2.5.13.2:=Fred)");
        let bytes = encode(&filter);
        let mut r = Reader::new(&bytes, Rules::Ber);
        assert_eq!(Filter::decode(&mut r).ok(), Some(filter));
    }

    #[test]
    fn decoding_limits_depth() {
        let mut filter = Filter::present("x");
        for _ in 0..=MAX_FILTER_DEPTH {
            filter = Filter::not(filter);
        }
        let bytes = encode(&filter);
        let mut r = Reader::new(&bytes, Rules::Ber);
        assert!(Filter::decode(&mut r).is_err());
    }
}
