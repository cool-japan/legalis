//! DER writer (definite, minimal lengths). Every encoding produced here is
//! also valid BER, so the LDAP client uses it too.

use super::{Class, Tag};

/// An append-only DER encoder.
#[derive(Debug, Default, Clone)]
pub(crate) struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    fn identifier(&mut self, tag: Tag) {
        let class_bits = match tag.class {
            Class::Universal => 0x00,
            Class::Application => 0x40,
            Class::Context => 0x80,
            Class::Private => 0xc0,
        };
        let constructed = if tag.constructed { 0x20 } else { 0x00 };
        if tag.number < 31 {
            // Fits in five bits.
            self.buf
                .push(class_bits | constructed | (tag.number & 0x1f) as u8);
        } else {
            self.buf.push(class_bits | constructed | 0x1f);
            let mut groups = Vec::new();
            let mut number = tag.number;
            loop {
                groups.push((number & 0x7f) as u8);
                number >>= 7;
                if number == 0 {
                    break;
                }
            }
            for (i, group) in groups.iter().enumerate().rev() {
                self.buf.push(if i == 0 { *group } else { group | 0x80 });
            }
        }
    }

    fn length(&mut self, len: usize) {
        if len < 0x80 {
            self.buf.push(len as u8);
        } else {
            let bytes = len.to_be_bytes();
            let skip = bytes.iter().take_while(|&&b| b == 0).count();
            let significant = &bytes[skip..];
            self.buf.push(0x80 | significant.len() as u8);
            self.buf.extend_from_slice(significant);
        }
    }

    /// A primitive or constructed element with the given contents.
    pub(crate) fn tlv(&mut self, tag: Tag, content: &[u8]) {
        self.identifier(tag);
        self.length(content.len());
        self.buf.extend_from_slice(content);
    }

    /// Append already-encoded elements verbatim.
    pub(crate) fn raw(&mut self, encoded: &[u8]) {
        self.buf.extend_from_slice(encoded);
    }

    /// A constructed element whose contents `body` writes.
    pub(crate) fn constructed(&mut self, tag: Tag, body: impl FnOnce(&mut Writer)) {
        let mut inner = Writer::new();
        body(&mut inner);
        self.tlv(tag, &inner.buf);
    }

    pub(crate) fn sequence(&mut self, body: impl FnOnce(&mut Writer)) {
        self.constructed(Tag::SEQUENCE, body);
    }

    /// A `SET OF` whose elements are sorted by their encodings (DER).
    pub(crate) fn set_of_sorted(&mut self, tag: Tag, mut elements: Vec<Vec<u8>>) {
        elements.sort();
        let content: Vec<u8> = elements.concat();
        self.tlv(tag, &content);
    }

    /// An INTEGER (or ENUMERATED, with that tag) holding `value`.
    pub(crate) fn integer_i64(&mut self, tag: Tag, value: i64) {
        let bytes = value.to_be_bytes();
        let mut start = 0;
        while start < 7 {
            let (a, b) = (bytes[start], bytes[start + 1]);
            if (a == 0 && b & 0x80 == 0) || (a == 0xff && b & 0x80 != 0) {
                start += 1;
            } else {
                break;
            }
        }
        self.tlv(tag, &bytes[start..]);
    }

    /// A non-negative INTEGER from its big-endian magnitude.
    pub(crate) fn integer_unsigned(&mut self, magnitude: &[u8]) {
        let start = magnitude
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(magnitude.len());
        let trimmed = &magnitude[start..];
        let mut content = Vec::with_capacity(trimmed.len() + 1);
        if trimmed.first().is_none_or(|b| b & 0x80 != 0) {
            content.push(0);
        }
        content.extend_from_slice(trimmed);
        self.tlv(Tag::INTEGER, &content);
    }

    pub(crate) fn boolean(&mut self, tag: Tag, value: bool) {
        self.tlv(tag, &[if value { 0xff } else { 0x00 }]);
    }

    pub(crate) fn octets(&mut self, tag: Tag, value: &[u8]) {
        self.tlv(tag, value);
    }

    /// A BIT STRING with no unused bits.
    pub(crate) fn bit_string(&mut self, bits: &[u8]) {
        let mut content = Vec::with_capacity(bits.len() + 1);
        content.push(0);
        content.extend_from_slice(bits);
        self.tlv(Tag::BIT_STRING, &content);
    }

    pub(crate) fn null(&mut self) {
        self.tlv(Tag::NULL, &[]);
    }

    /// An OBJECT IDENTIFIER from its contents octets.
    pub(crate) fn oid(&mut self, content: &[u8]) {
        self.tlv(Tag::OID, content);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_minimal() {
        let encode = |v: i64| {
            let mut w = Writer::new();
            w.integer_i64(Tag::INTEGER, v);
            w.into_bytes()
        };
        assert_eq!(encode(0), [0x02, 0x01, 0x00]);
        assert_eq!(encode(127), [0x02, 0x01, 0x7f]);
        assert_eq!(encode(128), [0x02, 0x02, 0x00, 0x80]);
        assert_eq!(encode(-1), [0x02, 0x01, 0xff]);
        assert_eq!(encode(-129), [0x02, 0x02, 0xff, 0x7f]);
        assert_eq!(encode(i64::MAX).len(), 10);

        let mut w = Writer::new();
        w.integer_unsigned(&[0x00, 0x00, 0x80]);
        assert_eq!(w.into_bytes(), [0x02, 0x02, 0x00, 0x80]);
        let mut w = Writer::new();
        w.integer_unsigned(&[]);
        assert_eq!(w.into_bytes(), [0x02, 0x01, 0x00]);
    }

    #[test]
    fn long_lengths_and_high_tags() {
        let mut w = Writer::new();
        w.octets(Tag::OCTET_STRING, &[0; 300]);
        let bytes = w.into_bytes();
        assert_eq!(&bytes[..4], &[0x04, 0x82, 0x01, 0x2c]);

        let mut w = Writer::new();
        w.tlv(Tag::context(128, false), &[]);
        assert_eq!(w.into_bytes(), [0x9f, 0x81, 0x00, 0x00]);
    }
}
