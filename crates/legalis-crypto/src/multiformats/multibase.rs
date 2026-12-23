//! Multibase: a one-character prefix naming the base of the text after it.

use crate::encoding::{
    Base32Style, base32_decode, base32_encode, base58btc_decode, base58btc_encode, base64_decode,
    base64_decode_unpadded, base64_encode, base64_encode_unpadded, base64url_decode,
    base64url_encode, hex_encode,
};
use crate::error::{CryptoError, Result};

/// Largest multibase text accepted, in bytes (64 KiB): CIDs, keys and DIDs
/// are far shorter, and base58 decoding is quadratic.
pub const MAX_MULTIBASE_LEN: usize = 64 * 1024;

/// The bases this crate reads and writes. Every other prefix of the
/// multibase table (base2, base8, base10, base32hex, base32z, base36,
/// base58flickr, base256emoji, ...) is refused with
/// [`CryptoError::Unsupported`].
///
/// Decoding is canonical: the case of the body must match the prefix
/// (`b` lower, `B` upper; `f` lower hex, `F` upper hex), padding must be
/// present exactly for the padded bases. The multibase specification lets
/// decoders accept mixed case for the case-insensitive bases; this crate
/// does not, so that one byte string has one accepted text per base.
///
/// # Example
///
/// ```
/// use legalis_crypto::multiformats::{Multibase, multibase_decode};
///
/// assert_eq!(Multibase::Base32Lower.encode(b"yes mani !"), "bpfsxgidnmfxgsibb");
/// assert_eq!(Multibase::Base58Btc.encode(b"yes mani !"), "z7paNL19xttacUY");
/// assert_eq!(multibase_decode("MeWVzIG1hbmkgIQ==")?, (Multibase::Base64Pad, b"yes mani !".to_vec()));
/// assert!(multibase_decode("k2lcpzo5yikidynfl").unwrap_err().is_unsupported()); // base36
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Multibase {
    /// `f`: lowercase hexadecimal.
    Base16Lower,
    /// `F`: uppercase hexadecimal.
    Base16Upper,
    /// `b`: RFC 4648 base32, lower case, no padding (CIDv1 default).
    Base32Lower,
    /// `B`: RFC 4648 base32, upper case, no padding.
    Base32Upper,
    /// `c`: RFC 4648 base32, lower case, padded.
    Base32PadLower,
    /// `C`: RFC 4648 base32, upper case, padded.
    Base32PadUpper,
    /// `z`: base58 with the Bitcoin alphabet (did:key).
    Base58Btc,
    /// `m`: RFC 4648 base64, no padding.
    Base64,
    /// `M`: RFC 4648 base64, padded.
    Base64Pad,
    /// `u`: RFC 4648 base64url, no padding.
    Base64Url,
    /// `U`: RFC 4648 base64url, padded.
    Base64UrlPad,
}

impl Multibase {
    /// Every supported base.
    pub const ALL: &'static [Multibase] = &[
        Multibase::Base16Lower,
        Multibase::Base16Upper,
        Multibase::Base32Lower,
        Multibase::Base32Upper,
        Multibase::Base32PadLower,
        Multibase::Base32PadUpper,
        Multibase::Base58Btc,
        Multibase::Base64,
        Multibase::Base64Pad,
        Multibase::Base64Url,
        Multibase::Base64UrlPad,
    ];

    /// The prefix character.
    #[must_use]
    pub const fn prefix(self) -> char {
        match self {
            Multibase::Base16Lower => 'f',
            Multibase::Base16Upper => 'F',
            Multibase::Base32Lower => 'b',
            Multibase::Base32Upper => 'B',
            Multibase::Base32PadLower => 'c',
            Multibase::Base32PadUpper => 'C',
            Multibase::Base58Btc => 'z',
            Multibase::Base64 => 'm',
            Multibase::Base64Pad => 'M',
            Multibase::Base64Url => 'u',
            Multibase::Base64UrlPad => 'U',
        }
    }

    /// The name in the multibase table.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Multibase::Base16Lower => "base16",
            Multibase::Base16Upper => "base16upper",
            Multibase::Base32Lower => "base32",
            Multibase::Base32Upper => "base32upper",
            Multibase::Base32PadLower => "base32pad",
            Multibase::Base32PadUpper => "base32padupper",
            Multibase::Base58Btc => "base58btc",
            Multibase::Base64 => "base64",
            Multibase::Base64Pad => "base64pad",
            Multibase::Base64Url => "base64url",
            Multibase::Base64UrlPad => "base64urlpad",
        }
    }

    /// The base for a prefix character.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for a prefix this crate does not
    /// implement.
    pub fn from_prefix(prefix: char) -> Result<Self> {
        Multibase::ALL
            .iter()
            .copied()
            .find(|b| b.prefix() == prefix)
            .ok_or_else(|| {
                CryptoError::unsupported_of(
                    crate::error::UnsupportedKind::MultibasePrefix,
                    format!("multibase prefix {prefix:?}"),
                )
            })
    }

    /// Encodes `bytes` with the prefix.
    #[must_use]
    pub fn encode(self, bytes: &[u8]) -> String {
        let body = match self {
            Multibase::Base16Lower => hex_encode(bytes),
            Multibase::Base16Upper => hex_encode(bytes).to_ascii_uppercase(),
            Multibase::Base32Lower => base32_encode(bytes, Base32Style::LowerUnpadded),
            Multibase::Base32Upper => base32_encode(bytes, Base32Style::UpperUnpadded),
            Multibase::Base32PadLower => base32_encode(bytes, Base32Style::LowerPadded),
            Multibase::Base32PadUpper => base32_encode(bytes, Base32Style::UpperPadded),
            Multibase::Base58Btc => base58btc_encode(bytes),
            Multibase::Base64 => base64_encode_unpadded(bytes),
            Multibase::Base64Pad => base64_encode(bytes),
            Multibase::Base64Url => base64url_encode(bytes),
            Multibase::Base64UrlPad => {
                let mut s = base64url_encode(bytes);
                while !s.len().is_multiple_of(4) {
                    s.push('=');
                }
                s
            }
        };
        let mut out = String::with_capacity(body.len() + 1);
        out.push(self.prefix());
        out.push_str(&body);
        out
    }

    /// Decodes a body (without the prefix) written in this base.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for text that is not the canonical form.
    pub fn decode_body(self, body: &str) -> Result<Vec<u8>> {
        match self {
            Multibase::Base16Lower | Multibase::Base16Upper => {
                let lower = matches!(self, Multibase::Base16Lower);
                let ok = body.len().is_multiple_of(2)
                    && body.bytes().all(|c| {
                        c.is_ascii_digit()
                            || if lower {
                                (b'a'..=b'f').contains(&c)
                            } else {
                                (b'A'..=b'F').contains(&c)
                            }
                    });
                if !ok {
                    return Err(CryptoError::malformed(
                        "multibase base16",
                        "not hex of the prefix's letter case",
                    ));
                }
                crate::encoding::hex_decode(body)
            }
            Multibase::Base32Lower => base32_decode(body, Base32Style::LowerUnpadded),
            Multibase::Base32Upper => base32_decode(body, Base32Style::UpperUnpadded),
            Multibase::Base32PadLower => base32_decode(body, Base32Style::LowerPadded),
            Multibase::Base32PadUpper => base32_decode(body, Base32Style::UpperPadded),
            Multibase::Base58Btc => base58btc_decode(body),
            Multibase::Base64 => base64_decode_unpadded(body),
            Multibase::Base64Pad => base64_decode(body),
            Multibase::Base64Url => base64url_decode(body),
            Multibase::Base64UrlPad => {
                if !body.len().is_multiple_of(4) {
                    return Err(CryptoError::malformed(
                        "multibase base64urlpad",
                        "length is not a multiple of 4",
                    ));
                }
                let trimmed = body
                    .strip_suffix("==")
                    .or_else(|| body.strip_suffix('='))
                    .unwrap_or(body);
                let bytes = base64url_decode(trimmed)?;
                // Re-encoding must give back exactly the padded text.
                if self.encode(&bytes)[1..] != *body {
                    return Err(CryptoError::malformed(
                        "multibase base64urlpad",
                        "wrong padding",
                    ));
                }
                Ok(bytes)
            }
        }
    }
}

/// Decodes multibase text and reports the base it was written in.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for empty text or a body that is not the
/// canonical form of its base; [`CryptoError::Unsupported`] for a base this
/// crate does not implement; [`CryptoError::LimitExceeded`] above
/// [`MAX_MULTIBASE_LEN`].
pub fn multibase_decode(text: &str) -> Result<(Multibase, Vec<u8>)> {
    if text.len() > MAX_MULTIBASE_LEN {
        return Err(CryptoError::limit(format!(
            "multibase text longer than {MAX_MULTIBASE_LEN} bytes"
        )));
    }
    let mut chars = text.chars();
    let prefix = chars
        .next()
        .ok_or_else(|| CryptoError::malformed("multibase", "empty text"))?;
    let base = Multibase::from_prefix(prefix)?;
    Ok((base, base.decode_body(chars.as_str())?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn csv_rows(text: &str) -> (Vec<u8>, Vec<(String, String)>) {
        let mut lines = text.lines();
        let header = lines.next().unwrap();
        let input = header.split_once(", ").unwrap().1.trim_matches('"');
        let input = input.replace("\\x00", "\0");
        let rows = lines
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let (name, value) = l.split_once(", ").unwrap();
                (name.to_owned(), value.trim_matches('"').to_owned())
            })
            .collect();
        (input.into_bytes(), rows)
    }

    /// The multibase repository's test vectors (`tests/*.csv`).
    #[test]
    fn multibase_repository_vectors() {
        for file in [
            include_str!("../../tests/data/multibase_basic.csv"),
            include_str!("../../tests/data/multibase_leading_zero.csv"),
            include_str!("../../tests/data/multibase_two_leading_zeros.csv"),
        ] {
            let (input, rows) = csv_rows(file);
            let mut checked = 0;
            for (name, text) in rows {
                match Multibase::ALL.iter().find(|b| b.name() == name) {
                    Some(base) => {
                        assert_eq!(base.encode(&input), text, "{name}");
                        assert_eq!(multibase_decode(&text).unwrap(), (*base, input.clone()));
                        checked += 1;
                    }
                    None => assert!(
                        multibase_decode(&text).unwrap_err().is_unsupported(),
                        "{name}"
                    ),
                }
            }
            assert_eq!(checked, Multibase::ALL.len());
        }
    }

    /// The case-insensitivity vectors are mixed-case texts; this crate's
    /// canonical decoding refuses them (or the base is unsupported).
    #[test]
    fn mixed_case_is_refused() {
        let (_, rows) = csv_rows(include_str!(
            "../../tests/data/multibase_case_insensitivity.csv"
        ));
        assert!(!rows.is_empty());
        for (name, text) in rows {
            assert!(multibase_decode(&text).is_err(), "{name}");
        }
    }

    proptest! {
        #[test]
        fn round_trip(data in proptest::collection::vec(any::<u8>(), 0..64)) {
            for &base in Multibase::ALL {
                let text = base.encode(&data);
                prop_assert_eq!(multibase_decode(&text).unwrap(), (base, data.clone()));
            }
        }

        #[test]
        fn never_panics(raw in proptest::collection::vec(any::<u8>(), 0..64)) {
            let text = String::from_utf8_lossy(&raw);
            if let Ok((base, bytes)) = multibase_decode(&text) {
                prop_assert_eq!(base.encode(&bytes), text.to_string());
            }
        }
    }
}
