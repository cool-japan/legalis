//! The MQTT 3.1.1 and 5.0 packet codec.
//!
//! Decoding is strict: reserved fixed-header flags, malformed variable
//! byte integers, strings that are not UTF-8 or contain U+0000, QoS 3,
//! DUP on QoS 0, trailing bytes and duplicate properties are errors, and
//! a packet is refused before it is buffered when its remaining length
//! exceeds the limit. The in-process mock broker uses the same codec.

#[cfg(test)]
mod fuzz;
mod packets;
mod properties;

pub(crate) use packets::{
    Ack, Connect, Disconnect, LastWill, Packet, Publish, Subscribe, Unsubscribe,
};
#[cfg(feature = "test-util")]
pub(crate) use packets::{ConnAck, SubAck, UnsubAck};
pub(crate) use properties::Properties;

/// Largest remaining length the encoding allows (four bytes).
pub(crate) const MAX_REMAINING: u32 = 268_435_455;

/// A cursor over a packet body.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.data.len() < n {
            return Err("packet shorter than its fields".into());
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }

    pub(crate) fn rest(&mut self) -> &'a [u8] {
        let rest = self.data;
        self.data = &[];
        rest
    }

    pub(crate) fn sub(&mut self, n: usize) -> Result<Reader<'a>, String> {
        Ok(Reader::new(self.take(n)?))
    }

    pub(crate) fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub(crate) fn varint(&mut self) -> Result<u32, String> {
        let mut value: u32 = 0;
        for i in 0..4 {
            let byte = self.u8()?;
            value |= u32::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                if i > 0 && byte == 0 {
                    return Err("variable byte integer not minimally encoded".into());
                }
                return Ok(value);
            }
        }
        Err("variable byte integer longer than four bytes".into())
    }

    pub(crate) fn binary(&mut self) -> Result<Vec<u8>, String> {
        let n = usize::from(self.u16()?);
        Ok(self.take(n)?.to_vec())
    }

    pub(crate) fn string(&mut self) -> Result<String, String> {
        let n = usize::from(self.u16()?);
        let bytes = self.take(n)?;
        let text = std::str::from_utf8(bytes).map_err(|_| "a string is not UTF-8")?;
        if text.contains('\u{0}') {
            return Err("a string contains U+0000".into());
        }
        Ok(text.to_string())
    }
}

pub(crate) fn write_varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = u8::try_from(value & 0x7F).unwrap_or(0);
        value >>= 7;
        if value > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

pub(crate) fn write_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// Write a length-prefixed string. Every caller's input is validated to
/// at most 65,535 bytes before a packet is built (topics, filters, client
/// id, credentials, will, properties), so the clamp in [`write_binary`]
/// is unreachable; it only guarantees the frame stays well-formed.
pub(crate) fn write_string(out: &mut Vec<u8>, text: &str) {
    write_binary(out, text.as_bytes());
}

pub(crate) fn write_binary(out: &mut Vec<u8>, data: &[u8]) {
    let n = data.len().min(usize::from(u16::MAX));
    write_u16(out, u16::try_from(n).unwrap_or(u16::MAX));
    out.extend_from_slice(&data[..n]);
}

/// The result of looking for one packet at the start of a buffer.
#[derive(Debug)]
pub(crate) enum Frame {
    /// More bytes are needed.
    Incomplete,
    /// A packet's first byte and body, and the bytes used.
    Packet { first: u8, start: usize, end: usize },
}

/// Find the packet at the start of `data` without decoding its body.
/// `max_packet` bounds the whole packet (fixed header included).
pub(crate) fn frame(data: &[u8], max_packet: usize) -> Result<Frame, String> {
    let Some(&first) = data.first() else {
        return Ok(Frame::Incomplete);
    };
    let mut length: usize = 0;
    let mut i = 1;
    loop {
        let Some(&byte) = data.get(i) else {
            return Ok(Frame::Incomplete);
        };
        length |= usize::from(byte & 0x7F) << (7 * (i - 1));
        i += 1;
        if byte & 0x80 == 0 {
            if i > 2 && byte == 0 {
                return Err("remaining length not minimally encoded".into());
            }
            break;
        }
        if i > 4 {
            return Err("remaining length longer than four bytes".into());
        }
    }
    let end = i
        .checked_add(length)
        .ok_or_else(|| "packet length overflows".to_string())?;
    if end > max_packet {
        return Err(format!(
            "packet of {end} bytes exceeds the maximum of {max_packet}"
        ));
    }
    if data.len() < end {
        return Ok(Frame::Incomplete);
    }
    Ok(Frame::Packet {
        first,
        start: i,
        end,
    })
}

/// The protocol version a packet is encoded for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Version {
    V311,
    V5,
}

impl Version {
    pub(crate) fn is_v5(self) -> bool {
        self == Self::V5
    }
}

/// Decode the packet at the start of `data`: the packet and the bytes it
/// used, or `None` if more bytes are needed.
pub(crate) fn decode(
    data: &[u8],
    version: Version,
    max_packet: usize,
) -> Result<Option<(Packet, usize)>, String> {
    match frame(data, max_packet)? {
        Frame::Incomplete => Ok(None),
        Frame::Packet { first, start, end } => {
            let packet = Packet::decode(first, &data[start..end], version)?;
            Ok(Some((packet, end)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn variable_byte_integers() -> Result<(), String> {
        for (value, bytes) in [
            (0_u32, &[0x00][..]),
            (127, &[0x7F]),
            (128, &[0x80, 0x01]),
            (16_383, &[0xFF, 0x7F]),
            (16_384, &[0x80, 0x80, 0x01]),
            (2_097_151, &[0xFF, 0xFF, 0x7F]),
            (2_097_152, &[0x80, 0x80, 0x80, 0x01]),
            (MAX_REMAINING, &[0xFF, 0xFF, 0xFF, 0x7F]),
        ] {
            let mut out = Vec::new();
            write_varint(&mut out, value);
            assert_eq!(out, bytes, "{value}");
            assert_eq!(Reader::new(bytes).varint()?, value);
        }
        assert!(
            Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x7F])
                .varint()
                .is_err()
        );
        assert!(Reader::new(&[0x80, 0x00]).varint().is_err());
        assert!(frame(&[0x30, 0x80, 0x00], 100).is_err());
        assert!(frame(&[0x30, 0xFF, 0xFF, 0xFF, 0xFF], 1 << 30).is_err());
        assert!(matches!(
            frame(&[0x30, 0x05, 1, 2], 100),
            Ok(Frame::Incomplete)
        ));
        assert!(frame(&[0x30, 0x7F], 50).is_err());
        Ok(())
    }

    #[test]
    fn strings_are_strict() {
        assert!(Reader::new(&[0, 2, 0xC3, 0x28]).string().is_err());
        assert!(Reader::new(&[0, 1, 0]).string().is_err());
        assert!(Reader::new(&[0, 5, b'a']).string().is_err());
        assert_eq!(Reader::new(&[0, 2, b'h', b'i']).string(), Ok("hi".into()));
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
            let _ = decode(&data, Version::V5, 1024);
            let _ = decode(&data, Version::V311, 1024);
        }

        #[test]
        fn arbitrary_bodies_never_panic(first in any::<u8>(), body in proptest::collection::vec(any::<u8>(), 0..200)) {
            let _ = Packet::decode(first, &body, Version::V5);
            let _ = Packet::decode(first, &body, Version::V311);
        }
    }
}
