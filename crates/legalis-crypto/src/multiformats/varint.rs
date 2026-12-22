//! Unsigned varint (multiformats/unsigned-varint): LEB128, minimal only.

use crate::error::{CryptoError, Result};

/// Most bytes an unsigned varint may take (the specification caps values
/// at 2^63 - 1, nine bytes of seven bits).
pub const MAX_VARINT_LEN: usize = 9;

/// Largest value an unsigned varint may carry (2^63 - 1).
pub const MAX_VARINT_VALUE: u64 = (1 << 63) - 1;

/// Appends the varint encoding of `value` to `out`.
///
/// # Errors
///
/// [`CryptoError::LimitExceeded`] for a value above [`MAX_VARINT_VALUE`].
pub fn encode_varint(value: u64, out: &mut Vec<u8>) -> Result<()> {
    if value > MAX_VARINT_VALUE {
        return Err(CryptoError::limit("varint value above 2^63 - 1"));
    }
    let mut v = value;
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return Ok(());
        }
        out.push(byte | 0x80);
    }
}

/// The varint encoding of `value` as a new vector.
///
/// # Example
///
/// ```
/// use legalis_crypto::multiformats::{decode_varint, varint};
///
/// assert_eq!(varint(300)?, [0xac, 0x02]);
/// assert_eq!(decode_varint(&[0xac, 0x02, 0xff])?, (300, 2));
/// assert!(decode_varint(&[0x81, 0x00]).is_err()); // not minimal
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
///
/// # Errors
///
/// As for [`encode_varint`].
pub fn varint(value: u64) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(MAX_VARINT_LEN);
    encode_varint(value, &mut out)?;
    Ok(out)
}

/// Decodes the varint at the start of `bytes` and returns the value and the
/// number of bytes it took.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a truncated varint, a non-minimal
/// encoding (a final byte of zero after the first), or one longer than
/// [`MAX_VARINT_LEN`] bytes.
pub fn decode_varint(bytes: &[u8]) -> Result<(u64, usize)> {
    let mut value: u64 = 0;
    for (i, &byte) in bytes.iter().enumerate().take(MAX_VARINT_LEN) {
        value |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            if i > 0 && byte == 0 {
                return Err(CryptoError::malformed("varint", "not minimally encoded"));
            }
            return Ok((value, i + 1));
        }
    }
    if bytes.len() >= MAX_VARINT_LEN {
        Err(CryptoError::malformed("varint", "longer than 9 bytes"))
    } else {
        Err(CryptoError::malformed("varint", "truncated"))
    }
}

/// Reads a varint from `bytes` at `*pos` and advances `*pos`.
pub(crate) fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64> {
    let rest = bytes
        .get(*pos..)
        .ok_or_else(|| CryptoError::malformed("varint", "truncated"))?;
    let (value, used) = decode_varint(rest)?;
    *pos += used;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The examples of the unsigned-varint specification.
    #[test]
    fn specification_examples() {
        let cases: [(u64, &[u8]); 6] = [
            (1, &[0x01]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (255, &[0xff, 0x01]),
            (300, &[0xac, 0x02]),
            (16384, &[0x80, 0x80, 0x01]),
        ];
        for (v, enc) in cases {
            assert_eq!(varint(v).unwrap(), enc);
            assert_eq!(decode_varint(enc).unwrap(), (v, enc.len()));
        }
        assert_eq!(varint(0).unwrap(), [0]);
        assert_eq!(varint(MAX_VARINT_VALUE).unwrap().len(), 9);
        assert!(varint(MAX_VARINT_VALUE + 1).is_err());
        assert!(decode_varint(&[]).is_err());
        assert!(decode_varint(&[0x80]).is_err());
        assert!(decode_varint(&[0x80, 0x00]).is_err());
        assert!(decode_varint(&[0xff; 9]).is_err());
        assert!(decode_varint(&[0xff; 10]).is_err());
    }

    proptest! {
        #[test]
        fn round_trip(v in 0..=MAX_VARINT_VALUE) {
            let enc = varint(v).unwrap();
            prop_assert_eq!(decode_varint(&enc).unwrap(), (v, enc.len()));
        }

        #[test]
        fn never_panics_and_is_canonical(raw in proptest::collection::vec(any::<u8>(), 0..12)) {
            if let Ok((v, n)) = decode_varint(&raw) {
                prop_assert_eq!(varint(v).unwrap(), raw[..n].to_vec());
            }
        }
    }
}
