//! Kafka wire primitives: big-endian integers, zig-zag varints, classic
//! and compact (flexible-version) strings, bytes and arrays, and tagged
//! fields.
//!
//! [`Reader`] never panics and never allocates more than the input can
//! justify: every length is checked against the bytes that remain before
//! anything is copied or reserved.

/// Why a frame could not be decoded. Turned into a protocol error by the
/// caller, which knows the peer.
pub(crate) type DecodeError = String;

/// Appends Kafka primitives to a buffer.
#[derive(Debug, Default)]
pub(crate) struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub(crate) fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.buf.len()
    }

    pub(crate) fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub(crate) fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buf
    }

    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub(crate) fn bool(&mut self, value: bool) {
        self.buf.push(u8::from(value));
    }

    pub(crate) fn i8(&mut self, value: i8) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub(crate) fn i16(&mut self, value: i16) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub(crate) fn i32(&mut self, value: i32) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub(crate) fn i64(&mut self, value: i64) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub(crate) fn u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub(crate) fn uuid(&mut self, value: &[u8; 16]) {
        self.buf.extend_from_slice(value);
    }

    /// Unsigned LEB128 (`UNSIGNED_VARINT`).
    pub(crate) fn uvarint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.buf.push((value as u8 & 0x7f) | 0x80);
            value >>= 7;
        }
        self.buf.push(value as u8);
    }

    /// Zig-zag `VARINT` (32-bit).
    pub(crate) fn varint(&mut self, value: i32) {
        self.uvarint(u64::from(((value << 1) ^ (value >> 31)) as u32));
    }

    /// Zig-zag `VARLONG` (64-bit).
    pub(crate) fn varlong(&mut self, value: i64) {
        self.uvarint(((value << 1) ^ (value >> 63)) as u64);
    }

    /// Length as a non-negative `i32`; callers check limits before encoding,
    /// so a longer value is an internal error reported as such.
    fn len_i32(len: usize) -> Result<i32, String> {
        i32::try_from(len).map_err(|_| format!("a field of {len} bytes is too long to encode"))
    }

    fn len_i16(len: usize) -> Result<i16, String> {
        i16::try_from(len).map_err(|_| format!("a string of {len} bytes is longer than 32767"))
    }

    /// `STRING` (int16 length).
    pub(crate) fn string(&mut self, value: &str) -> Result<(), String> {
        self.i16(Self::len_i16(value.len())?);
        self.raw(value.as_bytes());
        Ok(())
    }

    /// `NULLABLE_STRING` (int16 length, -1 for null).
    pub(crate) fn nullable_string(&mut self, value: Option<&str>) -> Result<(), String> {
        match value {
            Some(v) => self.string(v),
            None => {
                self.i16(-1);
                Ok(())
            }
        }
    }

    /// `COMPACT_STRING` (unsigned varint length + 1).
    pub(crate) fn compact_string(&mut self, value: &str) -> Result<(), String> {
        Self::len_i16(value.len())?;
        self.uvarint(value.len() as u64 + 1);
        self.raw(value.as_bytes());
        Ok(())
    }

    /// `COMPACT_NULLABLE_STRING` (0 for null).
    pub(crate) fn compact_nullable_string(&mut self, value: Option<&str>) -> Result<(), String> {
        match value {
            Some(v) => self.compact_string(v),
            None => {
                self.uvarint(0);
                Ok(())
            }
        }
    }

    /// `BYTES` (int32 length).
    pub(crate) fn bytes(&mut self, value: &[u8]) -> Result<(), String> {
        self.i32(Self::len_i32(value.len())?);
        self.raw(value);
        Ok(())
    }

    /// `NULLABLE_BYTES`.
    pub(crate) fn nullable_bytes(&mut self, value: Option<&[u8]>) -> Result<(), String> {
        match value {
            Some(v) => self.bytes(v),
            None => {
                self.i32(-1);
                Ok(())
            }
        }
    }

    /// `COMPACT_BYTES`.
    pub(crate) fn compact_bytes(&mut self, value: &[u8]) -> Result<(), String> {
        Self::len_i32(value.len())?;
        self.uvarint(value.len() as u64 + 1);
        self.raw(value);
        Ok(())
    }

    /// `COMPACT_NULLABLE_BYTES`.
    pub(crate) fn compact_nullable_bytes(&mut self, value: Option<&[u8]>) -> Result<(), String> {
        match value {
            Some(v) => self.compact_bytes(v),
            None => {
                self.uvarint(0);
                Ok(())
            }
        }
    }

    /// The length prefix of an `ARRAY` or `COMPACT_ARRAY`.
    pub(crate) fn array_len(&mut self, len: usize, flexible: bool) -> Result<(), String> {
        let n = Self::len_i32(len)?;
        if flexible {
            self.uvarint(len as u64 + 1);
        } else {
            self.i32(n);
        }
        Ok(())
    }

    /// An empty tagged-field section (flexible versions only).
    pub(crate) fn tags(&mut self, flexible: bool) {
        if flexible {
            self.uvarint(0);
        }
    }
}

/// Reads Kafka primitives from a byte slice.
#[derive(Debug, Clone)]
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// Fails unless every byte was consumed.
    pub(crate) fn finish(&self, what: &str) -> Result<(), DecodeError> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "{} unexpected trailing bytes in {what}",
                self.remaining()
            ))
        }
    }

    pub(crate) fn take(&mut self, len: usize) -> Result<&'a [u8], DecodeError> {
        if len > self.remaining() {
            return Err(format!(
                "a field of {len} bytes overruns the {} bytes left",
                self.remaining()
            ));
        }
        let start = self.pos;
        self.pos += len;
        Ok(&self.data[start..self.pos])
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let bytes = self.take(N)?;
        let mut out = [0_u8; N];
        out.copy_from_slice(bytes);
        Ok(out)
    }

    pub(crate) fn bool(&mut self) -> Result<bool, DecodeError> {
        match self.array::<1>()?[0] {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("invalid boolean {other}")),
        }
    }

    pub(crate) fn i8(&mut self) -> Result<i8, DecodeError> {
        Ok(i8::from_be_bytes(self.array()?))
    }

    pub(crate) fn i16(&mut self) -> Result<i16, DecodeError> {
        Ok(i16::from_be_bytes(self.array()?))
    }

    pub(crate) fn i32(&mut self) -> Result<i32, DecodeError> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    pub(crate) fn i64(&mut self) -> Result<i64, DecodeError> {
        Ok(i64::from_be_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    pub(crate) fn uuid(&mut self) -> Result<[u8; 16], DecodeError> {
        self.array()
    }

    /// Unsigned LEB128 of at most `max_bytes` bytes.
    fn uvarint_bounded(&mut self, max_bytes: usize) -> Result<u64, DecodeError> {
        let mut value = 0_u64;
        for i in 0..max_bytes {
            let byte = self.array::<1>()?[0];
            value |= u64::from(byte & 0x7f) << (7 * i);
            if byte & 0x80 == 0 {
                // The last allowed byte may only carry the remaining bits:
                // 4 of a 32-bit value, 1 of a 64-bit value.
                if i == max_bytes - 1
                    && ((max_bytes == 5 && byte > 0x0f) || (max_bytes == 10 && byte > 0x01))
                {
                    return Err("varint overflows its width".to_string());
                }
                return Ok(value);
            }
        }
        Err("varint is too long".to_string())
    }

    /// `UNSIGNED_VARINT` (32-bit).
    pub(crate) fn uvarint(&mut self) -> Result<u32, DecodeError> {
        let value = self.uvarint_bounded(5)?;
        u32::try_from(value).map_err(|_| "unsigned varint overflows 32 bits".to_string())
    }

    /// Zig-zag `VARINT`.
    pub(crate) fn varint(&mut self) -> Result<i32, DecodeError> {
        let raw = self.uvarint()?;
        Ok(((raw >> 1) as i32) ^ -((raw & 1) as i32))
    }

    /// Zig-zag `VARLONG`.
    pub(crate) fn varlong(&mut self) -> Result<i64, DecodeError> {
        let raw = self.uvarint_bounded(10)?;
        Ok(((raw >> 1) as i64) ^ -((raw & 1) as i64))
    }

    fn utf8(bytes: &[u8]) -> Result<String, DecodeError> {
        String::from_utf8(bytes.to_vec()).map_err(|_| "a string is not valid UTF-8".to_string())
    }

    /// `STRING`.
    pub(crate) fn string(&mut self) -> Result<String, DecodeError> {
        self.nullable_string()?
            .ok_or_else(|| "a non-nullable string is null".to_string())
    }

    /// `NULLABLE_STRING`.
    pub(crate) fn nullable_string(&mut self) -> Result<Option<String>, DecodeError> {
        let len = self.i16()?;
        if len < 0 {
            if len != -1 {
                return Err(format!("invalid string length {len}"));
            }
            return Ok(None);
        }
        Ok(Some(Self::utf8(self.take(len as usize)?)?))
    }

    /// `COMPACT_STRING`.
    pub(crate) fn compact_string(&mut self) -> Result<String, DecodeError> {
        self.compact_nullable_string()?
            .ok_or_else(|| "a non-nullable compact string is null".to_string())
    }

    /// `COMPACT_NULLABLE_STRING`.
    pub(crate) fn compact_nullable_string(&mut self) -> Result<Option<String>, DecodeError> {
        let len = self.uvarint()?;
        if len == 0 {
            return Ok(None);
        }
        let len = (len - 1) as usize;
        if len > i16::MAX as usize {
            return Err(format!("string length {len} exceeds 32767"));
        }
        Ok(Some(Self::utf8(self.take(len)?)?))
    }

    /// `NULLABLE_BYTES`, borrowed.
    pub(crate) fn nullable_bytes(&mut self) -> Result<Option<&'a [u8]>, DecodeError> {
        let len = self.i32()?;
        if len < 0 {
            if len != -1 {
                return Err(format!("invalid bytes length {len}"));
            }
            return Ok(None);
        }
        Ok(Some(self.take(len as usize)?))
    }

    /// `COMPACT_NULLABLE_BYTES`, borrowed.
    pub(crate) fn compact_nullable_bytes(&mut self) -> Result<Option<&'a [u8]>, DecodeError> {
        let len = self.uvarint()?;
        if len == 0 {
            return Ok(None);
        }
        Ok(Some(self.take((len - 1) as usize)?))
    }

    /// `COMPACT_BYTES`, borrowed.
    pub(crate) fn compact_bytes(&mut self) -> Result<&'a [u8], DecodeError> {
        self.compact_nullable_bytes()?
            .ok_or_else(|| "non-nullable compact bytes are null".to_string())
    }

    /// The element count of an `ARRAY` / `COMPACT_ARRAY` (null arrays read as
    /// empty). The count is bounded by the bytes left: every element takes
    /// at least `min_element` bytes.
    pub(crate) fn array_len(
        &mut self,
        flexible: bool,
        min_element: usize,
    ) -> Result<usize, DecodeError> {
        let len = if flexible {
            let raw = self.uvarint()?;
            if raw == 0 {
                return Ok(0);
            }
            (raw - 1) as usize
        } else {
            let raw = self.i32()?;
            if raw < 0 {
                if raw != -1 {
                    return Err(format!("invalid array length {raw}"));
                }
                return Ok(0);
            }
            raw as usize
        };
        if len.saturating_mul(min_element.max(1)) > self.remaining() {
            return Err(format!(
                "an array of {len} elements cannot fit in the {} bytes left",
                self.remaining()
            ));
        }
        Ok(len)
    }

    /// Skip a tagged-field section (flexible versions only).
    pub(crate) fn tags(&mut self, flexible: bool) -> Result<(), DecodeError> {
        if !flexible {
            return Ok(());
        }
        let count = self.uvarint()?;
        let mut last: Option<u32> = None;
        for _ in 0..count {
            let tag = self.uvarint()?;
            if last.is_some_and(|l| tag <= l) {
                return Err("tagged fields are not in ascending order".to_string());
            }
            last = Some(tag);
            let size = self.uvarint()? as usize;
            self.take(size)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_match_the_protocol_examples() -> Result<(), DecodeError> {
        // Zig-zag examples from the Protocol Buffers encoding guide, which
        // Kafka's VARINT follows.
        for (value, encoded) in [
            (0_i32, vec![0x00]),
            (-1, vec![0x01]),
            (1, vec![0x02]),
            (-2, vec![0x03]),
            (2147483647, vec![0xfe, 0xff, 0xff, 0xff, 0x0f]),
            (-2147483648, vec![0xff, 0xff, 0xff, 0xff, 0x0f]),
            (300, vec![0xd8, 0x04]),
        ] {
            let mut w = Writer::new();
            w.varint(value);
            assert_eq!(w.as_slice(), encoded.as_slice(), "{value}");
            assert_eq!(Reader::new(&encoded).varint()?, value);
        }
        let mut w = Writer::new();
        w.varlong(i64::MIN);
        assert_eq!(Reader::new(w.as_slice()).varlong()?, i64::MIN);
        assert_eq!(w.len(), 10);
        // An over-long or overflowing varint is refused.
        assert!(
            Reader::new(&[0xff, 0xff, 0xff, 0xff, 0x1f])
                .varint()
                .is_err()
        );
        assert!(
            Reader::new(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01])
                .uvarint()
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn compact_and_classic_fields_round_trip() -> Result<(), String> {
        let mut w = Writer::new();
        w.compact_string("topic")?;
        w.compact_nullable_string(None)?;
        w.string("x")?;
        w.nullable_bytes(None)?;
        w.compact_bytes(b"\x01\x02")?;
        w.array_len(2, true)?;
        w.tags(true);
        let bytes = w.into_inner();
        let mut r = Reader::new(&bytes);
        assert_eq!(r.compact_string()?, "topic");
        assert_eq!(r.compact_nullable_string()?, None);
        assert_eq!(r.string()?, "x");
        assert_eq!(r.nullable_bytes()?, None);
        assert_eq!(r.compact_bytes()?, b"\x01\x02");
        // Two elements need at least two bytes; one (the tag count) is left.
        assert!(r.clone().array_len(true, 1).is_err());
        Ok(())
    }

    #[test]
    fn huge_lengths_are_refused_without_allocating() {
        let mut r = Reader::new(&[0x7f, 0xff, 0xff, 0xff]);
        assert!(r.array_len(false, 1).is_err());
        let mut r = Reader::new(&[0x00, 0x05, b'a']);
        assert!(r.string().is_err());
        let mut r = Reader::new(&[0x02, 0x01, 0x05, 0x00]);
        assert!(r.tags(true).is_err());
    }
}
