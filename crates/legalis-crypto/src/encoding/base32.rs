//! RFC 4648 §6 base32 (the `A`–`Z`, `2`–`7` alphabet).

use crate::error::{CryptoError, Result};

const UPPER: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const LOWER: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// The text form of base32: letter case and padding.
///
/// Decoding is canonical for the chosen style: the other case, missing or
/// superfluous padding and non-zero trailing bits are refused, so each byte
/// string has exactly one accepted text per style. Multibase `b` (CIDv1,
/// did:key is base58) is [`Base32Style::LowerUnpadded`]; RFC 4648's
/// examples are [`Base32Style::UpperPadded`].
///
/// # Example
///
/// ```
/// use legalis_crypto::encoding::{Base32Style, base32_decode, base32_encode};
///
/// assert_eq!(base32_encode(b"foobar", Base32Style::UpperPadded), "MZXW6YTBOI======");
/// assert_eq!(base32_encode(b"foobar", Base32Style::LowerUnpadded), "mzxw6ytboi");
/// assert_eq!(base32_decode("mzxw6ytboi", Base32Style::LowerUnpadded)?, b"foobar");
/// assert!(base32_decode("MZXW6YTBOI", Base32Style::LowerUnpadded).is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Base32Style {
    /// Lower case, no padding (multibase `b`).
    LowerUnpadded,
    /// Upper case, no padding (multibase `B`).
    UpperUnpadded,
    /// Lower case with `=` padding to a multiple of 8 (multibase `c`).
    LowerPadded,
    /// Upper case with `=` padding to a multiple of 8 (RFC 4648; multibase
    /// `C`).
    UpperPadded,
}

impl Base32Style {
    fn alphabet(self) -> &'static [u8; 32] {
        match self {
            Base32Style::LowerUnpadded | Base32Style::LowerPadded => LOWER,
            Base32Style::UpperUnpadded | Base32Style::UpperPadded => UPPER,
        }
    }

    fn padded(self) -> bool {
        matches!(self, Base32Style::LowerPadded | Base32Style::UpperPadded)
    }
}

/// Number of symbols that carry data for a final group of `n` bytes.
const fn symbols_for(n: usize) -> usize {
    match n {
        1 => 2,
        2 => 4,
        3 => 5,
        4 => 7,
        _ => 8,
    }
}

/// Encodes `bytes` as base32 in `style`.
#[must_use]
pub fn base32_encode(bytes: &[u8], style: Base32Style) -> String {
    let alphabet = style.alphabet();
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    for chunk in bytes.chunks(5) {
        let mut block = [0u8; 8];
        block[..chunk.len()].copy_from_slice(chunk);
        let n = u64::from_be_bytes(block) >> 24; // 40 significant bits
        let used = symbols_for(chunk.len());
        for k in 0..8 {
            if k < used {
                let idx = ((n >> (35 - 5 * k)) & 0x1f) as usize;
                out.push(char::from(alphabet[idx]));
            } else if style.padded() {
                out.push('=');
            }
        }
    }
    out
}

/// Decodes base32 written in exactly `style`.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a character outside the style's alphabet
/// (including the other letter case), wrong or missing padding, an
/// impossible length (1, 3 or 6 symbols in the last group) or non-zero
/// trailing bits.
pub fn base32_decode(text: &str, style: Base32Style) -> Result<Vec<u8>> {
    const WHAT: &str = "base32";
    let raw = text.as_bytes();
    let body: &[u8] = if style.padded() {
        if !raw.len().is_multiple_of(8) {
            return Err(CryptoError::malformed(
                WHAT,
                "padded base32 length must be a multiple of 8",
            ));
        }
        let pad = raw.iter().rev().take_while(|&&c| c == b'=').count();
        let body = &raw[..raw.len() - pad];
        let expected_pad = match body.len() % 8 {
            0 => 0,
            2 => 6,
            4 => 4,
            5 => 3,
            7 => 1,
            _ => return Err(CryptoError::malformed(WHAT, "impossible length")),
        };
        if pad != expected_pad {
            return Err(CryptoError::malformed(WHAT, "wrong padding"));
        }
        body
    } else {
        raw
    };
    let alphabet = style.alphabet();
    let mut out = Vec::with_capacity(body.len() / 8 * 5 + 4);
    for (ci, chunk) in body.chunks(8).enumerate() {
        let produced = match chunk.len() {
            2 => 1,
            4 => 2,
            5 => 3,
            7 => 4,
            8 => 5,
            _ => return Err(CryptoError::malformed(WHAT, "impossible length")),
        };
        let mut n: u64 = 0;
        for (k, &c) in chunk.iter().enumerate() {
            let Some(v) = alphabet.iter().position(|&a| a == c) else {
                return Err(CryptoError::malformed(
                    WHAT,
                    format!("invalid character at position {}", ci * 8 + k),
                ));
            };
            n |= (v as u64) << (35 - 5 * k);
        }
        // Bits below the last produced byte must be zero.
        let unused_bits = 40 - 8 * produced;
        if unused_bits > 0 && n & ((1u64 << unused_bits) - 1) != 0 {
            return Err(CryptoError::malformed(WHAT, "non-zero trailing bits"));
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[3..3 + produced]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// RFC 4648 §10 test vectors.
    #[test]
    fn rfc4648_section_10() {
        let cases = [
            ("", ""),
            ("f", "MY======"),
            ("fo", "MZXQ===="),
            ("foo", "MZXW6==="),
            ("foob", "MZXW6YQ="),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI======"),
        ];
        for (plain, enc) in cases {
            assert_eq!(
                base32_encode(plain.as_bytes(), Base32Style::UpperPadded),
                enc
            );
            assert_eq!(
                base32_decode(enc, Base32Style::UpperPadded).unwrap(),
                plain.as_bytes()
            );
            let unpadded = enc.trim_end_matches('=');
            assert_eq!(
                base32_encode(plain.as_bytes(), Base32Style::UpperUnpadded),
                unpadded
            );
            let lower = unpadded.to_ascii_lowercase();
            assert_eq!(
                base32_decode(&lower, Base32Style::LowerUnpadded).unwrap(),
                plain.as_bytes()
            );
            assert_eq!(
                base32_encode(plain.as_bytes(), Base32Style::LowerPadded),
                enc.to_ascii_lowercase()
            );
        }
    }

    #[test]
    fn non_canonical_forms_are_refused() {
        let s = Base32Style::UpperPadded;
        assert!(base32_decode("MY=====", s).is_err()); // length
        assert!(base32_decode("MZ======", s).is_err()); // trailing bits ('Z' = 25)
        assert!(base32_decode("MY======MY======", s).is_err()); // padding inside
        assert!(base32_decode("MY=======", s).is_err());
        assert!(base32_decode("M=======", s).is_err()); // impossible length
        assert!(base32_decode("MZXW6===", Base32Style::UpperPadded).is_ok());
        assert!(base32_decode("MZXW6=", Base32Style::UpperPadded).is_err());
        assert!(base32_decode("MZXW6", Base32Style::UpperPadded).is_err());
        assert!(base32_decode("MZXW6===", Base32Style::UpperUnpadded).is_err());
        assert!(base32_decode("mzxw6", Base32Style::UpperUnpadded).is_err());
        assert!(base32_decode("MZX", Base32Style::UpperUnpadded).is_err());
        assert!(base32_decode("MZXW6Y1B", Base32Style::UpperUnpadded).is_err());
        assert!(base32_decode("MZXW6YTB\n", Base32Style::UpperUnpadded).is_err());
    }

    proptest! {
        #[test]
        fn round_trip(data in proptest::collection::vec(any::<u8>(), 0..64)) {
            for style in [Base32Style::LowerUnpadded, Base32Style::UpperUnpadded,
                          Base32Style::LowerPadded, Base32Style::UpperPadded] {
                let text = base32_encode(&data, style);
                prop_assert_eq!(base32_decode(&text, style).unwrap(), data.clone());
            }
        }

        #[test]
        fn decoding_never_panics_and_is_canonical(text in "[A-Za-z2-9=]{0,40}") {
            for style in [Base32Style::LowerUnpadded, Base32Style::UpperPadded] {
                if let Ok(bytes) = base32_decode(&text, style) {
                    prop_assert_eq!(base32_encode(&bytes, style), text.clone());
                }
            }
        }

        #[test]
        fn arbitrary_bytes_never_panic(raw in proptest::collection::vec(any::<u8>(), 0..48)) {
            let text = String::from_utf8_lossy(&raw);
            let _ = base32_decode(&text, Base32Style::UpperPadded);
            let _ = base32_decode(&text, Base32Style::LowerUnpadded);
        }
    }
}
