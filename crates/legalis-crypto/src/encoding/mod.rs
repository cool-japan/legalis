//! Strict text encodings: hex, base64 / base64url, base32, base58,
//! bech32 / bech32m and PEM.
//!
//! * Hex: [`hex_encode`] writes lowercase; [`hex_decode`] accepts upper and
//!   lower case but nothing else (no `0x` prefix, no whitespace, even length).
//! * Base64url ([RFC 4648 §5], no padding): [`base64url_encode`] /
//!   [`base64url_decode`]. Decoding is canonical: padding characters,
//!   characters outside the URL-safe alphabet, impossible lengths and
//!   non-zero trailing bits are all rejected, so every byte string has
//!   exactly one accepted encoding.
//!
//! * Base64 (standard alphabet, [`base64_encode`] padded, as in PEM, and
//!   [`base64_encode_unpadded`]), with the same canonical decoding.
//! * Base32 ([`base32_encode`] / [`base32_decode`]): RFC 4648 §6 in upper or
//!   lower case, padded or unpadded, canonical decoding only.
//! * Base58 ([`base58btc_encode`], [`base58check_encode`]): the Bitcoin
//!   alphabet, and Base58Check with its double-SHA-256 checksum.
//! * Bech32 and Bech32m ([`bech32_encode`], [`segwit_address_encode`]):
//!   BIP-173 / BIP-350, including segwit addresses.
//! * PEM ([`pem_encode`] / [`pem_decode`]): RFC 7468 textual encoding with
//!   an exact label.
//!
//! Every decoder accepts exactly one text per byte string (or, for the
//! case-insensitive bech32, one per case), refuses input above a stated
//! size with [`CryptoError::LimitExceeded`] where the cost is more than
//! linear, and never panics (property-tested on arbitrary input).
//!
//! [RFC 4648 §5]: https://www.rfc-editor.org/rfc/rfc4648#section-5
//!
//! # Example
//!
//! ```
//! use legalis_crypto::encoding::{base64url_decode, base64url_encode, hex_decode, hex_encode};
//!
//! assert_eq!(hex_encode(&[0xde, 0xad]), "dead");
//! assert_eq!(hex_decode("DEad")?, vec![0xde, 0xad]);
//! assert_eq!(base64url_encode(b"\xfb\xff"), "-_8");
//! assert_eq!(base64url_decode("-_8")?, b"\xfb\xff".to_vec());
//! assert!(base64url_decode("-_9").is_err()); // non-zero trailing bits
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

use crate::error::{CryptoError, Result};

mod base32;
mod base58;
mod bech32;
mod pem;

pub use base32::{Base32Style, base32_decode, base32_encode};
pub use base58::{
    MAX_BASE58_INPUT_LEN, base58btc_decode, base58btc_encode, base58check_decode,
    base58check_encode,
};
pub use bech32::{
    Bech32Decoded, Bech32Variant, MAX_BECH32_LEN, bech32_decode, bech32_encode, bytes_to_u5,
    segwit_address_decode, segwit_address_encode, u5_to_bytes,
};
pub use pem::{MAX_PEM_LEN, pem_decode, pem_decode_labelled, pem_encode};

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes `bytes` as lowercase hex.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX_LOWER[usize::from(b >> 4)]));
        out.push(char::from(HEX_LOWER[usize::from(b & 0x0f)]));
    }
    out
}

fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Decodes hex (either case). Rejects odd lengths and any other character.
///
/// # Errors
///
/// [`CryptoError::Malformed`] on odd length or a non-hex character.
pub fn hex_decode(text: &str) -> Result<Vec<u8>> {
    let raw = text.as_bytes();
    if !raw.len().is_multiple_of(2) {
        return Err(CryptoError::malformed("hex", "odd number of digits"));
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    for (i, pair) in raw.chunks_exact(2).enumerate() {
        let (Some(hi), Some(lo)) = (hex_nibble(pair[0]), hex_nibble(pair[1])) else {
            return Err(CryptoError::malformed(
                "hex",
                format!("invalid digit in byte {i}"),
            ));
        };
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

/// Decodes hex into exactly `N` bytes.
///
/// # Errors
///
/// [`CryptoError::Malformed`] on a bad digit or when the decoded length is
/// not `N`.
pub fn hex_decode_array<const N: usize>(text: &str) -> Result<[u8; N]> {
    if text.len() != N * 2 {
        return Err(CryptoError::malformed(
            "hex",
            format!("expected {} digits, found {}", N * 2, text.len()),
        ));
    }
    let v = hex_decode(text)?;
    let mut out = [0u8; N];
    out.copy_from_slice(&v);
    Ok(out)
}

/// `true` when `text` is non-empty-or-empty lowercase hex of even length.
pub(crate) fn is_lower_hex(text: &str) -> bool {
    text.len().is_multiple_of(2)
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn b64_encode(bytes: &[u8], alphabet: &[u8; 64]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        let symbols = chunk.len() + 1;
        for k in 0..symbols {
            let idx = (n >> (18 - 6 * k)) & 0x3f;
            out.push(char::from(alphabet[idx as usize]));
        }
    }
    out
}

fn b64_value(c: u8, alphabet: &[u8; 64]) -> Option<u32> {
    alphabet.iter().position(|&a| a == c).map(|p| p as u32)
}

fn b64_decode(text: &str, alphabet: &[u8; 64], what: &'static str) -> Result<Vec<u8>> {
    let raw = text.as_bytes();
    if raw.len() % 4 == 1 {
        return Err(CryptoError::malformed(what, "impossible length"));
    }
    let mut out = Vec::with_capacity(raw.len() / 4 * 3 + 2);
    for (ci, chunk) in raw.chunks(4).enumerate() {
        let mut n: u32 = 0;
        for (k, &c) in chunk.iter().enumerate() {
            let Some(v) = b64_value(c, alphabet) else {
                return Err(CryptoError::malformed(
                    what,
                    format!("invalid character at position {}", ci * 4 + k),
                ));
            };
            n |= v << (18 - 6 * k);
        }
        let produced = chunk.len() - 1; // 4 symbols -> 3 bytes, 3 -> 2, 2 -> 1
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        // Canonical form: the bits below the last produced byte must be zero.
        let unused_mask: u32 = match produced {
            1 => 0xffff,
            2 => 0xff,
            _ => 0,
        };
        if n & unused_mask != 0 {
            return Err(CryptoError::malformed(what, "non-zero trailing bits"));
        }
        out.extend_from_slice(&bytes[..produced]);
    }
    Ok(out)
}

/// Encodes `bytes` as base64url without padding.
#[must_use]
pub fn base64url_encode(bytes: &[u8]) -> String {
    b64_encode(bytes, B64_URL)
}

/// Decodes base64url without padding, canonically.
///
/// # Errors
///
/// [`CryptoError::Malformed`] on `=` padding, a character outside the
/// URL-safe alphabet, a length that is 1 modulo 4, or non-zero trailing bits.
pub fn base64url_decode(text: &str) -> Result<Vec<u8>> {
    b64_decode(text, B64_URL, "base64url")
}

/// Encodes `bytes` as standard-alphabet base64 with `=` padding (RFC 4648
/// §4), the form of PEM bodies and of multibase `M`.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = b64_encode(bytes, B64_STD);
    while !out.len().is_multiple_of(4) {
        out.push('=');
    }
    out
}

/// Decodes standard-alphabet base64 with `=` padding (RFC 4648 §4),
/// canonically: the length must be a multiple of four, padding appears only
/// as the last one or two characters and exactly as needed, and the unused
/// trailing bits must be zero. No whitespace.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for anything else.
pub fn base64_decode(text: &str) -> Result<Vec<u8>> {
    if !text.len().is_multiple_of(4) {
        return Err(CryptoError::malformed(
            "base64",
            "length is not a multiple of 4",
        ));
    }
    let body = text
        .strip_suffix("==")
        .or_else(|| text.strip_suffix('='))
        .unwrap_or(text);
    let pad = text.len() - body.len();
    if body.contains('=') || (pad > 0 && !matches!(body.len() % 4, 2 | 3)) {
        return Err(CryptoError::malformed("base64", "misplaced padding"));
    }
    if pad == 0 && !body.len().is_multiple_of(4) {
        return Err(CryptoError::malformed("base64", "missing padding"));
    }
    b64_decode(body, B64_STD, "base64")
}

/// Encodes `bytes` as standard-alphabet base64 without padding (multibase
/// `m`).
#[must_use]
pub fn base64_encode_unpadded(bytes: &[u8]) -> String {
    b64_encode(bytes, B64_STD)
}

/// Decodes standard-alphabet base64 without padding, canonically.
///
/// # Errors
///
/// [`CryptoError::Malformed`] as for [`base64url_decode`].
pub fn base64_decode_unpadded(text: &str) -> Result<Vec<u8>> {
    b64_decode(text, B64_STD, "base64")
}

/// Standard-alphabet base64 without padding (the PHC string "B64" form).
pub(crate) fn base64_std_nopad_encode(bytes: &[u8]) -> String {
    b64_encode(bytes, B64_STD)
}

/// Strict decoding of standard-alphabet base64 without padding.
pub(crate) fn base64_std_nopad_decode(text: &str) -> Result<Vec<u8>> {
    b64_decode(text, B64_STD, "base64")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // RFC 4648 §10 test vectors (the padding is stripped for the no-pad form).
    const RFC4648: &[(&str, &str)] = &[
        ("", ""),
        ("f", "Zg"),
        ("fo", "Zm8"),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg"),
        ("fooba", "Zm9vYmE"),
        ("foobar", "Zm9vYmFy"),
    ];

    #[test]
    fn rfc4648_vectors() {
        for (plain, enc) in RFC4648 {
            assert_eq!(base64url_encode(plain.as_bytes()), *enc);
            assert_eq!(base64url_decode(enc).unwrap(), plain.as_bytes());
            assert_eq!(base64_std_nopad_encode(plain.as_bytes()), *enc);
        }
    }

    #[test]
    fn url_and_std_alphabets_differ() {
        assert_eq!(base64url_encode(&[0xfb, 0xff, 0xbf]), "-_-_");
        assert_eq!(base64_std_nopad_encode(&[0xfb, 0xff, 0xbf]), "+/+/");
        assert!(base64url_decode("+/+/").is_err());
        assert!(base64_std_nopad_decode("-_-_").is_err());
    }

    #[test]
    fn rejects_padding_bad_length_and_trailing_bits() {
        assert!(base64url_decode("Zg==").is_err());
        assert!(base64url_decode("Z").is_err());
        assert!(base64url_decode("Zh").is_err()); // 'h' leaves non-zero bits
        assert!(base64url_decode("Zm9").is_err());
        assert!(base64url_decode("Zm 9v").is_err());
    }

    #[test]
    fn hex_is_strict() {
        assert_eq!(hex_encode(&[0x00, 0xff, 0x10]), "00ff10");
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("0x00").is_err());
        assert!(hex_decode("0g").is_err());
        assert!(hex_decode(" 00").is_err());
        assert_eq!(hex_decode_array::<2>("ABcd").unwrap(), [0xab, 0xcd]);
        assert!(hex_decode_array::<2>("abcdef").is_err());
        assert!(is_lower_hex("00af"));
        assert!(!is_lower_hex("00AF"));
    }

    proptest! {
        #[test]
        fn base64url_round_trip(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            let enc = base64url_encode(&bytes);
            prop_assert_eq!(base64url_decode(&enc).unwrap(), bytes);
        }

        #[test]
        fn base64url_decode_is_canonical(text in "[A-Za-z0-9_-]{0,40}") {
            // Whatever decodes must re-encode to exactly the same text.
            if let Ok(bytes) = base64url_decode(&text) {
                prop_assert_eq!(base64url_encode(&bytes), text);
            }
        }

        #[test]
        fn hex_round_trip(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            prop_assert_eq!(hex_decode(&hex_encode(&bytes)).unwrap(), bytes);
        }

        #[test]
        fn decoders_never_panic(text in "\\PC{0,64}") {
            let _ = base64url_decode(&text);
            let _ = hex_decode(&text);
            let _ = base64_std_nopad_decode(&text);
        }
    }
}
