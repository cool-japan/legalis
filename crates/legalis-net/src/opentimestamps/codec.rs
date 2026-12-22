//! The OpenTimestamps byte codec: unsigned LEB128 integers ("varuint"),
//! length-prefixed byte strings ("varbytes") and a bounded reader.
//!
//! Integers are read strictly: at most [`MAX_VARUINT_BYTES`] bytes and the
//! minimal encoding only, so that every accepted input re-serializes to the
//! same bytes.

use super::error::malformed;
use crate::error::NetError;

/// Longest varuint accepted (9 bytes, 63 bits), as in the reference
/// implementation.
pub const MAX_VARUINT_BYTES: usize = 9;

/// A reader over a byte slice that never reads past its end.
#[derive(Debug)]
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    pub(crate) fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], NetError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| {
                malformed(format!(
                    "truncated: {len} bytes needed at offset {}",
                    self.pos
                ))
            })?;
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    pub(crate) fn read_u8(&mut self) -> Result<u8, NetError> {
        Ok(self.read_bytes(1)?[0])
    }

    pub(crate) fn read_varuint(&mut self) -> Result<u64, NetError> {
        let start = self.pos;
        let mut value: u64 = 0;
        for index in 0..MAX_VARUINT_BYTES {
            let byte = self.read_u8()?;
            value |= u64::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                if index > 0 && byte == 0 {
                    return Err(malformed(format!(
                        "non-minimal integer encoding at offset {start}"
                    )));
                }
                return Ok(value);
            }
        }
        Err(malformed(format!(
            "integer longer than {MAX_VARUINT_BYTES} bytes at offset {start}"
        )))
    }

    /// A length-prefixed byte string of `min..=max` bytes.
    pub(crate) fn read_varbytes(
        &mut self,
        min: usize,
        max: usize,
        what: &str,
    ) -> Result<&'a [u8], NetError> {
        let len = self.read_varuint()?;
        let len = usize::try_from(len)
            .ok()
            .filter(|len| *len <= max)
            .ok_or_else(|| malformed(format!("{what} longer than {max} bytes")))?;
        if len < min {
            return Err(malformed(format!("{what} shorter than {min} bytes")));
        }
        self.read_bytes(len)
    }

    pub(crate) fn expect_eof(&self) -> Result<(), NetError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(malformed(format!(
                "{} trailing bytes after the proof",
                self.bytes.len() - self.pos
            )))
        }
    }
}

pub(crate) fn write_varuint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

pub(crate) fn write_varbytes(out: &mut Vec<u8>, bytes: &[u8]) {
    write_varuint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varuint_round_trip_and_strictness() -> Result<(), NetError> {
        for value in [
            0u64,
            1,
            127,
            128,
            255,
            256,
            16_383,
            16_384,
            u64::from(u32::MAX),
            (1 << 63) - 1,
        ] {
            let mut out = Vec::new();
            write_varuint(&mut out, value);
            let mut reader = Reader::new(&out);
            assert_eq!(reader.read_varuint()?, value);
            reader.expect_eof()?;
        }
        // Non-minimal: 0x80 0x00 encodes 0 in two bytes.
        assert!(Reader::new(&[0x80, 0x00]).read_varuint().is_err());
        // Ten bytes.
        assert!(Reader::new(&[0xff; 10]).read_varuint().is_err());
        // Truncated.
        assert!(Reader::new(&[0x80]).read_varuint().is_err());
        Ok(())
    }
}
