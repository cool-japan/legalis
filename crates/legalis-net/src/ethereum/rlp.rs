//! Recursive Length Prefix encoding (Ethereum Yellow Paper, appendix B).
//!
//! [`encode`] produces the canonical encoding; [`decode`] accepts only the
//! canonical encoding of exactly one item: a single byte below `0x80`
//! wrapped in a string header, long-form headers for short payloads,
//! lengths with leading zero bytes, truncated input and trailing bytes are
//! all rejected, so every item has exactly one accepted byte form.
//! Integers are big-endian byte strings without leading zeros
//! ([`Item::uint`], [`Item::to_u64`]).
//!
//! ```
//! use legalis_net::ethereum::rlp::{self, Item};
//!
//! let item = Item::list(vec![Item::bytes(b"cat"), Item::bytes(b"dog")]);
//! let encoded = rlp::encode(&item);
//! assert_eq!(hex::encode(&encoded), "c88363617483646f67");
//! assert_eq!(rlp::decode(&encoded)?, item);
//! assert_eq!(rlp::encode(&Item::uint(1024)), [0x82, 0x04, 0x00]);
//! # Ok::<(), legalis_net::NetError>(())
//! ```

use super::error::EthereumError;
use crate::error::NetError;

/// Deepest list nesting [`decode`] accepts.
pub const MAX_DEPTH: usize = 64;

/// One RLP item: a byte string or a list of items.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Item {
    /// A byte string.
    Bytes(Vec<u8>),
    /// A list of items.
    List(Vec<Item>),
}

impl Item {
    /// A byte string.
    pub fn bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self::Bytes(bytes.into())
    }

    /// A list.
    pub fn list(items: Vec<Item>) -> Self {
        Self::List(items)
    }

    /// An unsigned integer: its big-endian bytes without leading zeros
    /// (zero is the empty string).
    pub fn uint(value: u128) -> Self {
        Self::uint_be(&value.to_be_bytes())
    }

    /// An unsigned integer given as big-endian bytes of any width; leading
    /// zero bytes are removed.
    pub fn uint_be(bytes: &[u8]) -> Self {
        let start = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
        Self::Bytes(bytes[start..].to_vec())
    }

    /// The bytes of a string item.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::List(_) => None,
        }
    }

    /// The items of a list item.
    pub fn as_list(&self) -> Option<&[Item]> {
        match self {
            Self::List(items) => Some(items),
            Self::Bytes(_) => None,
        }
    }

    /// The canonical integer of a string item, at most 16 bytes.
    ///
    /// # Errors
    ///
    /// [`NetError::Ethereum`] for a list, a leading zero byte or a value
    /// above `u128::MAX`.
    pub fn to_u128(&self) -> Result<u128, NetError> {
        let bytes = self
            .as_bytes()
            .ok_or_else(|| rlp_error("expected an integer, found a list"))?;
        if bytes.first() == Some(&0) {
            return Err(rlp_error("integer with a leading zero byte"));
        }
        if bytes.len() > 16 {
            return Err(rlp_error("integer wider than 128 bits"));
        }
        let mut buf = [0u8; 16];
        buf[16 - bytes.len()..].copy_from_slice(bytes);
        Ok(u128::from_be_bytes(buf))
    }

    /// As [`Self::to_u128`], limited to 64 bits.
    ///
    /// # Errors
    ///
    /// As [`Self::to_u128`], and for values above `u64::MAX`.
    pub fn to_u64(&self) -> Result<u64, NetError> {
        u64::try_from(self.to_u128()?).map_err(|_| rlp_error("integer wider than 64 bits"))
    }
}

pub(crate) fn rlp_error(reason: impl Into<String>) -> NetError {
    EthereumError::Rlp {
        reason: reason.into(),
    }
    .into()
}

/// The canonical encoding of `item`.
pub fn encode(item: &Item) -> Vec<u8> {
    let mut out = Vec::new();
    encode_into(item, &mut out);
    out
}

fn encode_into(item: &Item, out: &mut Vec<u8>) {
    match item {
        Item::Bytes(bytes) => {
            if bytes.len() == 1 && bytes[0] < 0x80 {
                out.push(bytes[0]);
            } else {
                push_header(0x80, bytes.len(), out);
                out.extend_from_slice(bytes);
            }
        }
        Item::List(items) => {
            let mut payload = Vec::new();
            for item in items {
                encode_into(item, &mut payload);
            }
            push_header(0xc0, payload.len(), out);
            out.extend_from_slice(&payload);
        }
    }
}

fn push_header(offset: u8, len: usize, out: &mut Vec<u8>) {
    if len <= 55 {
        // len <= 55 fits in the byte.
        out.push(offset + len as u8);
    } else {
        let be = (len as u64).to_be_bytes();
        let start = be.iter().position(|b| *b != 0).unwrap_or(7);
        let len_bytes = &be[start..];
        out.push(offset + 55 + len_bytes.len() as u8);
        out.extend_from_slice(len_bytes);
    }
}

/// Decode exactly one canonically encoded item.
///
/// # Errors
///
/// [`NetError::Ethereum`] (an RLP error) for empty, truncated or
/// non-canonical input, trailing bytes, or nesting deeper than
/// [`MAX_DEPTH`].
pub fn decode(input: &[u8]) -> Result<Item, NetError> {
    let (item, used) = decode_at(input, 0)?;
    if used != input.len() {
        return Err(rlp_error(format!(
            "{} trailing bytes after the item",
            input.len() - used
        )));
    }
    Ok(item)
}

/// Decode one item from the start of `input`; returns it and its length.
fn decode_at(input: &[u8], depth: usize) -> Result<(Item, usize), NetError> {
    if depth > MAX_DEPTH {
        return Err(rlp_error("nesting too deep"));
    }
    let Some(&first) = input.first() else {
        return Err(rlp_error("unexpected end of input"));
    };
    match first {
        0x00..=0x7f => Ok((Item::Bytes(vec![first]), 1)),
        0x80..=0xbf => {
            let (start, len) = header(input, first, 0x80)?;
            let payload = &input[start..start + len];
            if len == 1 && payload[0] < 0x80 {
                return Err(rlp_error("single byte below 0x80 must not be wrapped"));
            }
            Ok((Item::Bytes(payload.to_vec()), start + len))
        }
        0xc0..=0xff => {
            let (start, len) = header(input, first, 0xc0)?;
            let mut items = Vec::new();
            let mut offset = start;
            while offset < start + len {
                let (item, used) = decode_at(&input[offset..start + len], depth + 1)?;
                items.push(item);
                offset += used;
            }
            Ok((Item::List(items), start + len))
        }
    }
}

/// Parse a string (`offset` 0x80) or list (0xc0) header; returns the
/// payload start and length, checked against the input.
fn header(input: &[u8], first: u8, offset: u8) -> Result<(usize, usize), NetError> {
    let short = first - offset;
    let (start, len) = if short <= 55 {
        (1, usize::from(short))
    } else {
        let len_len = usize::from(short - 55);
        let len_bytes = input
            .get(1..1 + len_len)
            .ok_or_else(|| rlp_error("truncated length"))?;
        if len_bytes[0] == 0 {
            return Err(rlp_error("length with a leading zero byte"));
        }
        if len_len > 8 {
            return Err(rlp_error("length wider than 64 bits"));
        }
        let mut buf = [0u8; 8];
        buf[8 - len_len..].copy_from_slice(len_bytes);
        let len = usize::try_from(u64::from_be_bytes(buf))
            .map_err(|_| rlp_error("length does not fit in memory"))?;
        if len <= 55 {
            return Err(rlp_error("long-form header for a short payload"));
        }
        (1 + len_len, len)
    };
    let end = start
        .checked_add(len)
        .ok_or_else(|| rlp_error("length overflow"))?;
    if end > input.len() {
        return Err(rlp_error("truncated payload"));
    }
    Ok((start, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_round_trip() -> Result<(), NetError> {
        for value in [
            0u128,
            1,
            0x7f,
            0x80,
            0xff,
            0x100,
            u128::from(u64::MAX),
            u128::MAX,
        ] {
            let item = Item::uint(value);
            assert_eq!(decode(&encode(&item))?.to_u128()?, value);
        }
        assert!(Item::uint(u128::from(u64::MAX) + 1).to_u64().is_err());
        Ok(())
    }

    #[test]
    fn deep_nesting_is_bounded() {
        let mut bytes = vec![0xc0];
        for _ in 0..(MAX_DEPTH + 2) {
            let mut wrapped = Vec::new();
            push_header(0xc0, bytes.len(), &mut wrapped);
            wrapped.extend_from_slice(&bytes);
            bytes = wrapped;
        }
        assert!(decode(&bytes).is_err());
    }
}
