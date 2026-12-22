//! The protobuf wire format, as far as dag-pb and UnixFS need it: minimal
//! unsigned varints, varint fields and length-delimited fields.

use super::error::malformed;
use crate::error::NetError;

pub(crate) const WIRE_VARINT: u8 = 0;
pub(crate) const WIRE_LEN: u8 = 2;

/// A bounded reader over one protobuf message.
pub(crate) struct PbReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    what: &'static str,
}

impl<'a> PbReader<'a> {
    pub(crate) fn new(bytes: &'a [u8], what: &'static str) -> Self {
        Self {
            bytes,
            pos: 0,
            what,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    pub(crate) fn varint(&mut self) -> Result<u64, NetError> {
        let start = self.pos;
        let mut value: u64 = 0;
        for index in 0..10 {
            let byte = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| malformed(self.what, "truncated varint"))?;
            self.pos += 1;
            let bits = u64::from(byte & 0x7f);
            if index == 9 && bits > 1 {
                return Err(malformed(self.what, "varint overflows 64 bits"));
            }
            value |= bits << (7 * index);
            if byte & 0x80 == 0 {
                if index > 0 && byte == 0 {
                    return Err(malformed(
                        self.what,
                        format!("non-minimal varint at offset {start}"),
                    ));
                }
                return Ok(value);
            }
        }
        Err(malformed(self.what, "varint longer than 10 bytes"))
    }

    /// The next field key: (field number, wire type).
    pub(crate) fn key(&mut self) -> Result<(u64, u8), NetError> {
        let key = self.varint()?;
        Ok((key >> 3, (key & 7) as u8))
    }

    pub(crate) fn bytes(&mut self) -> Result<&'a [u8], NetError> {
        let len = self.varint()?;
        let len = usize::try_from(len)
            .map_err(|_| malformed(self.what, "length does not fit in memory"))?;
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| malformed(self.what, "length-delimited field runs past the end"))?;
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }
}

pub(crate) fn put_varint(out: &mut Vec<u8>, mut value: u64) {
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

pub(crate) fn put_key(out: &mut Vec<u8>, field: u64, wire: u8) {
    put_varint(out, (field << 3) | u64::from(wire));
}

pub(crate) fn put_bytes_field(out: &mut Vec<u8>, field: u64, bytes: &[u8]) {
    put_key(out, field, WIRE_LEN);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

pub(crate) fn put_varint_field(out: &mut Vec<u8>, field: u64, value: u64) {
    put_key(out, field, WIRE_VARINT);
    put_varint(out, value);
}

/// Length of the CID at the start of `bytes` (CIDv0: 34 bytes; CIDv1:
/// version, codec and multihash varints plus the digest), without
/// validating it.
pub(crate) fn cid_len_prefix(bytes: &[u8]) -> Result<usize, NetError> {
    if bytes.len() >= 2 && bytes[0] == 0x12 && bytes[1] == 0x20 {
        return Ok(34);
    }
    let mut reader = PbReader::new(bytes, "CID");
    let version = reader.varint()?;
    if version != 1 {
        return Err(malformed("CID", format!("version {version}")));
    }
    let _codec = reader.varint()?;
    let _hash = reader.varint()?;
    let digest_len = reader.varint()?;
    let digest_len = usize::try_from(digest_len)
        .map_err(|_| malformed("CID", "digest length does not fit in memory"))?;
    reader
        .pos
        .checked_add(digest_len)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| malformed("CID", "truncated digest"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_are_minimal_and_bounded() -> Result<(), NetError> {
        for value in [0u64, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            let mut out = Vec::new();
            put_varint(&mut out, value);
            assert_eq!(PbReader::new(&out, "t").varint()?, value);
        }
        assert!(PbReader::new(&[0x80, 0x00], "t").varint().is_err());
        assert!(PbReader::new(&[0xff; 10], "t").varint().is_err());
        assert!(
            PbReader::new(
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02],
                "t"
            )
            .varint()
            .is_err()
        );
        Ok(())
    }
}
