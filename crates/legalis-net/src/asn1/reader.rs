//! Bounded TLV reader.

use super::{Asn1Error, Class, MAX_DEPTH, Tag};

/// Encoding rules enforced by a [`Reader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rules {
    /// BER with definite lengths only (LDAP, RFC 4511 section 5.1).
    Ber,
    /// DER: additionally minimal lengths, minimal integers and canonical
    /// booleans.
    Der,
}

/// One decoded element.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tlv<'a> {
    pub(crate) tag: Tag,
    /// The contents octets.
    pub(crate) content: &'a [u8],
    /// The whole element: identifier, length and contents.
    pub(crate) raw: &'a [u8],
    /// Absolute offset of the contents within the outermost input.
    pub(crate) content_offset: usize,
}

/// Longest length field accepted, in octets after the initial one.
const MAX_LENGTH_OCTETS: usize = 4;
/// Longest high-tag-number form accepted, in octets after the initial one.
const MAX_TAG_OCTETS: usize = 4;

/// The parsed identifier and length of an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) tag: Tag,
    pub(crate) header_len: usize,
    pub(crate) content_len: usize,
}

/// Parse the identifier and length octets at the start of `input`.
///
/// `Ok(None)` means `input` ends before the header does (a streaming reader
/// should wait for more bytes); `Err` means the header is invalid whatever
/// follows.
pub(crate) fn parse_header(input: &[u8], rules: Rules) -> Result<Option<Header>, &'static str> {
    let Some(&first) = input.first() else {
        return Ok(None);
    };
    let class = match first >> 6 {
        0 => Class::Universal,
        1 => Class::Application,
        2 => Class::Context,
        _ => Class::Private,
    };
    let constructed = first & 0x20 != 0;
    let mut pos = 1;
    let number = if first & 0x1f == 0x1f {
        let mut number: u32 = 0;
        let mut octets = 0;
        loop {
            let Some(&byte) = input.get(pos) else {
                return Ok(None);
            };
            if octets == 0 && byte == 0x80 && rules == Rules::Der {
                return Err("non-minimal high tag number");
            }
            octets += 1;
            if octets > MAX_TAG_OCTETS {
                return Err("tag number too large");
            }
            number = (number << 7) | u32::from(byte & 0x7f);
            pos += 1;
            if byte & 0x80 == 0 {
                break;
            }
        }
        if number < 31 && rules == Rules::Der {
            return Err("high tag number form used for a low tag number");
        }
        number
    } else {
        u32::from(first & 0x1f)
    };
    let Some(&length_octet) = input.get(pos) else {
        return Ok(None);
    };
    pos += 1;
    let content_len = if length_octet < 0x80 {
        usize::from(length_octet)
    } else if length_octet == 0x80 {
        return Err("indefinite length");
    } else {
        let count = usize::from(length_octet & 0x7f);
        if count > MAX_LENGTH_OCTETS {
            return Err("length field too long");
        }
        let Some(bytes) = input.get(pos..pos + count) else {
            return Ok(None);
        };
        pos += count;
        let mut len: usize = 0;
        for &b in bytes {
            len = (len << 8) | usize::from(b);
        }
        if rules == Rules::Der && (len < 0x80 || bytes.first() == Some(&0)) {
            return Err("non-minimal length");
        }
        len
    };
    Ok(Some(Header {
        tag: Tag::new(class, constructed, number),
        header_len: pos,
        content_len,
    }))
}

/// A cursor over a sequence of BER / DER elements.
#[derive(Debug, Clone)]
pub(crate) struct Reader<'a> {
    input: &'a [u8],
    pos: usize,
    base: usize,
    rules: Rules,
    depth: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `input` (a sequence of elements, usually one).
    pub(crate) fn new(input: &'a [u8], rules: Rules) -> Self {
        Self {
            input,
            pos: 0,
            base: 0,
            rules,
            depth: 0,
        }
    }

    pub(crate) fn rules(&self) -> Rules {
        self.rules
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pos >= self.input.len()
    }

    pub(crate) fn error(&self, reason: impl Into<String>) -> Asn1Error {
        Asn1Error {
            reason: reason.into(),
            offset: self.base + self.pos,
        }
    }

    /// The tag of the next element, without consuming it; `None` at the end
    /// or when the next header is malformed (reading it reports why).
    pub(crate) fn peek_tag(&self) -> Option<Tag> {
        let rest = self.input.get(self.pos..)?;
        parse_header(rest, self.rules)
            .ok()
            .flatten()
            .map(|header| header.tag)
    }

    /// Read the next element.
    pub(crate) fn read_tlv(&mut self) -> Result<Tlv<'a>, Asn1Error> {
        let rest = self.input.get(self.pos..).unwrap_or_default();
        if rest.is_empty() {
            return Err(self.error("unexpected end of data"));
        }
        let header = match parse_header(rest, self.rules) {
            Ok(Some(header)) => header,
            Ok(None) => return Err(self.error("truncated header")),
            Err(reason) => return Err(self.error(reason)),
        };
        let end = header
            .header_len
            .checked_add(header.content_len)
            .filter(|&end| end <= rest.len())
            .ok_or_else(|| self.error("length exceeds the remaining data"))?;
        let tlv = Tlv {
            tag: header.tag,
            content: &rest[header.header_len..end],
            raw: &rest[..end],
            content_offset: self.base + self.pos + header.header_len,
        };
        if !tlv.tag.constructed
            && tlv.tag.class == Class::Universal
            && matches!(tlv.tag.number, 16 | 17)
        {
            return Err(self.error("primitive SEQUENCE or SET"));
        }
        self.pos += end;
        Ok(tlv)
    }

    /// Read the next element, which must carry `tag`.
    pub(crate) fn expect(&mut self, tag: Tag, what: &str) -> Result<Tlv<'a>, Asn1Error> {
        match self.peek_tag() {
            Some(found) if found == tag => self.read_tlv(),
            Some(_) => Err(self.error(format!("expected {what}"))),
            None => match self.read_tlv() {
                // A malformed header: report the precise reason.
                Err(e) => Err(e),
                Ok(_) => Err(self.error(format!("expected {what}"))),
            },
        }
    }

    /// The next element if it carries `tag`.
    pub(crate) fn optional(&mut self, tag: Tag) -> Result<Option<Tlv<'a>>, Asn1Error> {
        if self.peek_tag() == Some(tag) {
            self.read_tlv().map(Some)
        } else {
            Ok(None)
        }
    }

    /// A reader over the contents of the constructed element `tlv`.
    pub(crate) fn enter(&self, tlv: &Tlv<'a>) -> Result<Reader<'a>, Asn1Error> {
        if !tlv.tag.constructed {
            return Err(Asn1Error {
                reason: "expected a constructed value".to_string(),
                offset: tlv.content_offset,
            });
        }
        if self.depth + 1 > MAX_DEPTH {
            return Err(Asn1Error {
                reason: "nesting too deep".to_string(),
                offset: tlv.content_offset,
            });
        }
        Ok(Reader {
            input: tlv.content,
            pos: 0,
            base: tlv.content_offset,
            rules: self.rules,
            depth: self.depth + 1,
        })
    }

    /// Read a constructed element with `tag` and return a reader over its
    /// contents.
    pub(crate) fn constructed(&mut self, tag: Tag, what: &str) -> Result<Reader<'a>, Asn1Error> {
        let tlv = self.expect(tag, what)?;
        self.enter(&tlv)
    }

    /// Read a `SEQUENCE`.
    pub(crate) fn sequence(&mut self, what: &str) -> Result<Reader<'a>, Asn1Error> {
        self.constructed(Tag::SEQUENCE, what)
    }

    /// Fail unless every element was consumed.
    pub(crate) fn finish(&self, what: &str) -> Result<(), Asn1Error> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(self.error(format!("unexpected data after {what}")))
        }
    }

    /// The contents of a primitive element with `tag`.
    pub(crate) fn primitive(&mut self, tag: Tag, what: &str) -> Result<&'a [u8], Asn1Error> {
        let tlv = self.expect(tag, what)?;
        if tlv.tag.constructed {
            return Err(self.error(format!("{what} must be primitive")));
        }
        Ok(tlv.content)
    }

    /// The contents octets of an INTEGER (or ENUMERATED) with `tag`,
    /// two's complement, big-endian.
    pub(crate) fn integer_bytes(&mut self, tag: Tag, what: &str) -> Result<&'a [u8], Asn1Error> {
        let content = self.primitive(tag, what)?;
        check_integer(content, self.rules)
            .map_err(|reason| self.error(format!("{what}: {reason}")))?;
        Ok(content)
    }

    /// An INTEGER or ENUMERATED that fits an `i64`.
    pub(crate) fn i64(&mut self, tag: Tag, what: &str) -> Result<i64, Asn1Error> {
        let content = self.integer_bytes(tag, what)?;
        integer_to_i64(content).ok_or_else(|| self.error(format!("{what} out of range")))
    }

    /// A non-negative INTEGER or ENUMERATED that fits a `u32`.
    pub(crate) fn u32(&mut self, tag: Tag, what: &str) -> Result<u32, Asn1Error> {
        let value = self.i64(tag, what)?;
        u32::try_from(value).map_err(|_| self.error(format!("{what} out of range")))
    }

    /// A BOOLEAN with `tag`.
    pub(crate) fn boolean(&mut self, tag: Tag, what: &str) -> Result<bool, Asn1Error> {
        let content = self.primitive(tag, what)?;
        match (content, self.rules) {
            ([0], _) => Ok(false),
            ([0xff], _) => Ok(true),
            ([_], Rules::Ber) => Ok(true),
            _ => Err(self.error(format!("{what}: invalid BOOLEAN"))),
        }
    }

    /// An OCTET STRING (primitive) with `tag`.
    pub(crate) fn octets(&mut self, tag: Tag, what: &str) -> Result<&'a [u8], Asn1Error> {
        self.primitive(tag, what)
    }

    /// An OBJECT IDENTIFIER: its validated contents octets.
    pub(crate) fn oid(&mut self, what: &str) -> Result<&'a [u8], Asn1Error> {
        let content = self.primitive(Tag::OID, what)?;
        if !super::oid::is_valid_oid(content) {
            return Err(self.error(format!("{what}: malformed OBJECT IDENTIFIER")));
        }
        Ok(content)
    }

    /// A NULL.
    pub(crate) fn null(&mut self, what: &str) -> Result<(), Asn1Error> {
        let content = self.primitive(Tag::NULL, what)?;
        if content.is_empty() {
            Ok(())
        } else {
            Err(self.error(format!("{what}: NULL with contents")))
        }
    }
}

/// Validate the contents of an INTEGER.
fn check_integer(content: &[u8], rules: Rules) -> Result<(), &'static str> {
    match content {
        [] => Err("empty INTEGER"),
        [0, next, ..] if rules == Rules::Der && next & 0x80 == 0 => Err("non-minimal INTEGER"),
        [0xff, next, ..] if rules == Rules::Der && next & 0x80 != 0 => Err("non-minimal INTEGER"),
        _ => Ok(()),
    }
}

/// Validate the contents of a DER INTEGER (non-empty, minimal).
pub(crate) fn check_integer_der(content: &[u8]) -> Result<(), &'static str> {
    check_integer(content, Rules::Der)
}

/// Two's-complement big-endian bytes to `i64`, if they fit.
pub(crate) fn integer_to_i64(content: &[u8]) -> Option<i64> {
    let first = *content.first()?;
    // Strip redundant sign octets (BER allows them).
    let mut bytes = content;
    while bytes.len() > 1 {
        let (a, b) = (bytes[0], bytes[1]);
        if (a == 0 && b & 0x80 == 0) || (a == 0xff && b & 0x80 != 0) {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    if bytes.len() > 8 {
        return None;
    }
    let mut value: i64 = if first & 0x80 != 0 { -1 } else { 0 };
    for &b in bytes {
        value = (value << 8) | i64::from(b);
    }
    Some(value)
}

/// The magnitude of a non-negative INTEGER without leading zero octets
/// (`[]` for zero); `None` for a negative value.
pub(crate) fn unsigned_magnitude(content: &[u8]) -> Option<&[u8]> {
    if content.first().is_some_and(|b| b & 0x80 != 0) {
        return None;
    }
    let start = content
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(content.len());
    Some(&content[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_forms() {
        assert_eq!(
            parse_header(&[0x30, 0x03], Rules::Der),
            Ok(Some(Header {
                tag: Tag::SEQUENCE,
                header_len: 2,
                content_len: 3
            }))
        );
        assert_eq!(parse_header(&[0x30], Rules::Der), Ok(None));
        assert_eq!(parse_header(&[0x30, 0x82, 0x01], Rules::Der), Ok(None));
        assert_eq!(
            parse_header(&[0x30, 0x80], Rules::Ber),
            Err("indefinite length")
        );
        assert_eq!(
            parse_header(&[0x04, 0x81, 0x05], Rules::Der),
            Err("non-minimal length")
        );
        assert!(matches!(
            parse_header(&[0x04, 0x81, 0x05], Rules::Ber),
            Ok(Some(Header { content_len: 5, .. }))
        ));
        assert_eq!(
            parse_header(&[0x04, 0x85, 1, 0, 0, 0, 0], Rules::Ber),
            Err("length field too long")
        );
        // High tag number 0x1f 0x81 0x00 = 128, context class.
        assert!(matches!(
            parse_header(&[0x9f, 0x81, 0x00, 0x00], Rules::Der),
            Ok(Some(Header {
                tag: Tag {
                    class: Class::Context,
                    number: 128,
                    ..
                },
                ..
            }))
        ));
    }

    #[test]
    fn integers() {
        assert_eq!(integer_to_i64(&[0x00]), Some(0));
        assert_eq!(integer_to_i64(&[0x7f]), Some(127));
        assert_eq!(integer_to_i64(&[0x00, 0x80]), Some(128));
        assert_eq!(integer_to_i64(&[0xff]), Some(-1));
        assert_eq!(integer_to_i64(&[0xff, 0x7f]), Some(-129));
        assert_eq!(integer_to_i64(&[0x00, 0x00, 0x05]), Some(5));
        assert_eq!(integer_to_i64(&[1; 9]), None);
        assert_eq!(
            check_integer(&[0x00, 0x05], Rules::Der),
            Err("non-minimal INTEGER")
        );
        assert_eq!(check_integer(&[0x00, 0x05], Rules::Ber), Ok(()));
        assert_eq!(
            unsigned_magnitude(&[0x00, 0x80, 0x01]),
            Some(&[0x80, 0x01][..])
        );
        assert_eq!(unsigned_magnitude(&[0x80]), None);
        assert_eq!(unsigned_magnitude(&[0x00]), Some(&[][..]));
    }

    #[test]
    fn nested_reading_and_limits() -> Result<(), Asn1Error> {
        // SEQUENCE { INTEGER 5, OCTET STRING "ab" }
        let data = [0x30, 0x07, 0x02, 0x01, 0x05, 0x04, 0x02, b'a', b'b'];
        let mut outer = Reader::new(&data, Rules::Der);
        let mut seq = outer.sequence("test")?;
        assert_eq!(seq.i64(Tag::INTEGER, "n")?, 5);
        assert_eq!(seq.octets(Tag::OCTET_STRING, "s")?, b"ab");
        seq.finish("test")?;
        outer.finish("outer")?;

        // Length beyond the data.
        let mut short = Reader::new(&[0x04, 0x05, 0x00], Rules::Ber);
        assert!(short.read_tlv().is_err());

        // Too deep: MAX_DEPTH + 1 nested sequences.
        let mut deep = vec![0x05, 0x00];
        for _ in 0..=MAX_DEPTH {
            let mut wrapped = vec![0x30];
            let len = deep.len();
            if len < 0x80 {
                wrapped.push(len as u8);
            } else {
                wrapped.extend_from_slice(&[0x82, (len >> 8) as u8, len as u8]);
            }
            wrapped.extend_from_slice(&deep);
            deep = wrapped;
        }
        let mut reader = Reader::new(&deep, Rules::Ber);
        let mut result = Ok(());
        let mut current = reader.sequence("level");
        while let Ok(mut level) = current {
            if level.peek_tag() == Some(Tag::NULL) {
                break;
            }
            current = level.sequence("level");
            if let Err(e) = &current {
                result = Err(e.clone());
            }
        }
        assert!(result.is_err_and(|e| e.reason.contains("too deep")));
        Ok(())
    }

    #[test]
    fn booleans_follow_the_rules() {
        assert!(
            Reader::new(&[0x01, 0x01, 0x01], Rules::Ber)
                .boolean(Tag::BOOLEAN, "b")
                .is_ok_and(|b| b)
        );
        assert!(
            Reader::new(&[0x01, 0x01, 0x01], Rules::Der)
                .boolean(Tag::BOOLEAN, "b")
                .is_err()
        );
    }
}
