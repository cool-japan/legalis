//! Bech32 (BIP-173) and Bech32m (BIP-350), with segwit addresses.

use crate::error::{CryptoError, Result};

const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const GEN: [u32; 5] = [
    0x3b6a_57b2,
    0x2650_8e6d,
    0x1ea1_19fa,
    0x3d42_33dd,
    0x2a14_62b3,
];

/// Longest bech32 string accepted (BIP-173: 90 characters).
pub const MAX_BECH32_LEN: usize = 90;

/// The checksum constant: bech32 (BIP-173) or bech32m (BIP-350).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Bech32Variant {
    /// BIP-173 bech32 (checksum constant 1); segwit version 0.
    Bech32,
    /// BIP-350 bech32m (checksum constant 0x2bc830a3); segwit versions 1-16.
    Bech32m,
}

impl Bech32Variant {
    const fn constant(self) -> u32 {
        match self {
            Bech32Variant::Bech32 => 1,
            Bech32Variant::Bech32m => 0x2bc8_30a3,
        }
    }
}

fn polymod(values: impl Iterator<Item = u8>) -> u32 {
    let mut chk: u32 = 1;
    for v in values {
        let top = chk >> 25;
        chk = ((chk & 0x01ff_ffff) << 5) ^ u32::from(v);
        for (i, g) in GEN.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                chk ^= g;
            }
        }
    }
    chk
}

fn hrp_expand(hrp: &[u8]) -> impl Iterator<Item = u8> + '_ {
    hrp.iter()
        .map(|c| c >> 5)
        .chain(std::iter::once(0))
        .chain(hrp.iter().map(|c| c & 31))
}

fn check_hrp(hrp: &str) -> Result<()> {
    if hrp.is_empty() || hrp.len() > 83 {
        return Err(CryptoError::malformed(
            "bech32",
            "human-readable part must be 1 to 83 characters",
        ));
    }
    if !hrp.bytes().all(|c| (33..=126).contains(&c)) {
        return Err(CryptoError::malformed(
            "bech32",
            "human-readable part has a character outside 33..=126",
        ));
    }
    Ok(())
}

/// Encodes `data` (5-bit values) under `hrp`. The output is lower case;
/// `hrp` is lower-cased first.
///
/// # Example
///
/// ```
/// use legalis_crypto::encoding::{Bech32Variant, bech32_decode, bech32_encode};
///
/// let text = bech32_encode("a", &[], Bech32Variant::Bech32)?;
/// assert_eq!(text, "a12uel5l");
/// let decoded = bech32_decode(&text)?;
/// assert_eq!(decoded.hrp(), "a");
/// assert_eq!(decoded.variant(), Bech32Variant::Bech32);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an invalid `hrp` or a data value above
/// 31; [`CryptoError::LimitExceeded`] when the result would exceed
/// [`MAX_BECH32_LEN`].
pub fn bech32_encode(hrp: &str, data: &[u8], variant: Bech32Variant) -> Result<String> {
    check_hrp(hrp)?;
    if data.iter().any(|&v| v > 31) {
        return Err(CryptoError::malformed(
            "bech32",
            "data values must be 5-bit",
        ));
    }
    if hrp.len() + 1 + data.len() + 6 > MAX_BECH32_LEN {
        return Err(CryptoError::limit(format!(
            "bech32 string longer than {MAX_BECH32_LEN} characters"
        )));
    }
    let hrp = hrp.to_ascii_lowercase();
    let pm = polymod(
        hrp_expand(hrp.as_bytes())
            .chain(data.iter().copied())
            .chain([0u8; 6]),
    ) ^ variant.constant();
    let mut out = String::with_capacity(hrp.len() + 1 + data.len() + 6);
    out.push_str(&hrp);
    out.push('1');
    for &v in data {
        out.push(char::from(CHARSET[usize::from(v)]));
    }
    for i in 0..6 {
        out.push(char::from(CHARSET[((pm >> (5 * (5 - i))) & 31) as usize]));
    }
    Ok(out)
}

/// A decoded bech32 / bech32m string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bech32Decoded {
    hrp: String,
    data: Vec<u8>,
    variant: Bech32Variant,
}

impl Bech32Decoded {
    /// The human-readable part, lower case.
    #[must_use]
    pub fn hrp(&self) -> &str {
        &self.hrp
    }

    /// The data part as 5-bit values, without the checksum.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Which checksum constant matched.
    #[must_use]
    pub fn variant(&self) -> Bech32Variant {
        self.variant
    }
}

/// Decodes a bech32 or bech32m string and reports which checksum matched.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for mixed case, a character outside 33..=126,
/// a missing separator, an empty human-readable part, a data part shorter
/// than the checksum or a character outside the bech32 alphabet;
/// [`CryptoError::LimitExceeded`] above [`MAX_BECH32_LEN`];
/// [`CryptoError::VerificationFailed`] when neither checksum matches.
pub fn bech32_decode(text: &str) -> Result<Bech32Decoded> {
    const WHAT: &str = "bech32";
    if text.len() > MAX_BECH32_LEN {
        return Err(CryptoError::limit(format!(
            "bech32 string longer than {MAX_BECH32_LEN} characters"
        )));
    }
    if !text.bytes().all(|c| (33..=126).contains(&c)) {
        return Err(CryptoError::malformed(WHAT, "character outside 33..=126"));
    }
    let has_lower = text.bytes().any(|c| c.is_ascii_lowercase());
    let has_upper = text.bytes().any(|c| c.is_ascii_uppercase());
    if has_lower && has_upper {
        return Err(CryptoError::malformed(WHAT, "mixed case"));
    }
    let lower = text.to_ascii_lowercase();
    let Some(sep) = lower.rfind('1') else {
        return Err(CryptoError::malformed(WHAT, "no separator"));
    };
    let (hrp, rest) = lower.split_at(sep);
    let rest = &rest[1..];
    check_hrp(hrp)?;
    if rest.len() < 6 {
        return Err(CryptoError::malformed(
            WHAT,
            "data part shorter than the checksum",
        ));
    }
    let mut values = Vec::with_capacity(rest.len());
    for (i, c) in rest.bytes().enumerate() {
        let Some(v) = CHARSET.iter().position(|&a| a == c) else {
            return Err(CryptoError::malformed(
                WHAT,
                format!("invalid data character at position {}", sep + 1 + i),
            ));
        };
        values.push(v as u8);
    }
    let pm = polymod(hrp_expand(hrp.as_bytes()).chain(values.iter().copied()));
    let variant = if pm == Bech32Variant::Bech32.constant() {
        Bech32Variant::Bech32
    } else if pm == Bech32Variant::Bech32m.constant() {
        Bech32Variant::Bech32m
    } else {
        return Err(CryptoError::verification("bech32 checksum"));
    };
    values.truncate(values.len() - 6);
    Ok(Bech32Decoded {
        hrp: hrp.to_owned(),
        data: values,
        variant,
    })
}

/// Regroups 8-bit bytes into 5-bit values, padding the last group with
/// zero bits.
#[must_use]
pub fn bytes_to_u5(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() * 8 / 5 + 1);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(((acc >> bits) & 31) as u8);
        }
        acc &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(((acc << (5 - bits)) & 31) as u8);
    }
    out
}

/// Regroups 5-bit values into bytes. Strict, as BIP-173 requires: at most
/// four padding bits, and they must be zero.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a value above 31, five or more padding
/// bits or non-zero padding.
pub fn u5_to_bytes(values: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(values.len() * 5 / 8);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for &v in values {
        if v > 31 {
            return Err(CryptoError::malformed("bech32", "value is not 5-bit"));
        }
        acc = (acc << 5) | u32::from(v);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
        acc &= (1 << bits) - 1;
    }
    if bits >= 5 || acc != 0 {
        return Err(CryptoError::malformed("bech32", "invalid padding"));
    }
    Ok(out)
}

/// Encodes a segwit address (BIP-173 for version 0, BIP-350 for 1 to 16).
///
/// # Example
///
/// ```
/// use legalis_crypto::encoding::{segwit_address_decode, segwit_address_encode};
///
/// let program = legalis_crypto::encoding::hex_decode("751e76e8199196d454941c45d1b3a323f1433bd6")?;
/// let addr = segwit_address_encode("bc", 0, &program)?;
/// assert_eq!(addr, "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4");
/// assert_eq!(segwit_address_decode("bc", &addr)?, (0, program));
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a version above 16, a program shorter
/// than 2 or longer than 40 bytes, or a version-0 program that is not 20
/// or 32 bytes.
pub fn segwit_address_encode(hrp: &str, version: u8, program: &[u8]) -> Result<String> {
    check_program(version, program)?;
    let variant = if version == 0 {
        Bech32Variant::Bech32
    } else {
        Bech32Variant::Bech32m
    };
    let mut data = vec![version];
    data.extend(bytes_to_u5(program));
    bech32_encode(hrp, &data, variant)
}

fn check_program(version: u8, program: &[u8]) -> Result<()> {
    if version > 16 {
        return Err(CryptoError::malformed(
            "segwit address",
            "witness version above 16",
        ));
    }
    if !(2..=40).contains(&program.len()) {
        return Err(CryptoError::malformed(
            "segwit address",
            "witness program must be 2 to 40 bytes",
        ));
    }
    if version == 0 && !matches!(program.len(), 20 | 32) {
        return Err(CryptoError::malformed(
            "segwit address",
            "version 0 program must be 20 or 32 bytes",
        ));
    }
    Ok(())
}

/// Decodes a segwit address for the network `hrp` (for example `bc` or
/// `tb`) and returns the witness version and program. Version 0 must use
/// bech32 and versions 1 to 16 bech32m (BIP-350).
///
/// # Errors
///
/// As for [`bech32_decode`]; [`CryptoError::Malformed`] for another
/// human-readable part, an empty data part, the wrong checksum variant for
/// the version, invalid padding or an invalid program length.
pub fn segwit_address_decode(hrp: &str, address: &str) -> Result<(u8, Vec<u8>)> {
    let decoded = bech32_decode(address)?;
    if decoded.hrp != hrp.to_ascii_lowercase() {
        return Err(CryptoError::malformed(
            "segwit address",
            "human-readable part does not match the network",
        ));
    }
    let Some((&version, rest)) = decoded.data.split_first() else {
        return Err(CryptoError::malformed("segwit address", "empty data part"));
    };
    let expected = if version == 0 {
        Bech32Variant::Bech32
    } else {
        Bech32Variant::Bech32m
    };
    if decoded.variant != expected {
        return Err(CryptoError::malformed(
            "segwit address",
            "checksum variant does not match the witness version",
        ));
    }
    let program = u5_to_bytes(rest)?;
    check_program(version, &program)?;
    Ok((version, program))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The BIP-173 / BIP-350 vectors, extracted from the BIP texts by
    /// `tests/data/bech32_extract.py`.
    const VECTORS: &str = include_str!("../../tests/data/bech32_bip.txt");

    fn unescape(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(pos) = rest.find("\\x") {
            out.push_str(&rest[..pos]);
            let code = u32::from_str_radix(&rest[pos + 2..pos + 4], 16).unwrap();
            out.push(char::from_u32(code).unwrap());
            rest = &rest[pos + 4..];
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn bip173_and_bip350_vectors() {
        let mut counts = std::collections::BTreeMap::new();
        for line in VECTORS.lines().filter(|l| !l.starts_with('#')) {
            let fields: Vec<&str> = line.split('\t').collect();
            let text = unescape(fields[1]);
            *counts.entry(fields[0]).or_insert(0) += 1;
            match fields[0] {
                "valid-bech32" | "valid-bech32m" => {
                    let want = if fields[0] == "valid-bech32" {
                        Bech32Variant::Bech32
                    } else {
                        Bech32Variant::Bech32m
                    };
                    let d = bech32_decode(&text).unwrap();
                    assert_eq!(d.variant(), want, "{text}");
                    let again = bech32_encode(d.hrp(), d.data(), want).unwrap();
                    assert_eq!(again, text.to_ascii_lowercase());
                }
                "invalid-bech32" => {
                    let r = bech32_decode(&text);
                    assert!(
                        r.map_or(true, |d| d.variant() != Bech32Variant::Bech32),
                        "{text:?}"
                    );
                }
                "invalid-bech32m" => {
                    let r = bech32_decode(&text);
                    assert!(
                        r.map_or(true, |d| d.variant() != Bech32Variant::Bech32m),
                        "{text:?}"
                    );
                }
                "valid-address" => {
                    let hrp = text[..2].to_ascii_lowercase();
                    let (version, program) = segwit_address_decode(&hrp, &text).unwrap();
                    // scriptPubKey = OP_n (0x00 or 0x50 + n), push length, program.
                    let op = if version == 0 { 0 } else { 0x50 + version };
                    let mut spk = vec![op, program.len() as u8];
                    spk.extend_from_slice(&program);
                    assert_eq!(crate::encoding::hex_encode(&spk), fields[2], "{text}");
                    assert_eq!(
                        segwit_address_encode(&hrp, version, &program).unwrap(),
                        text.to_ascii_lowercase()
                    );
                }
                "invalid-address" => {
                    for hrp in ["bc", "tb"] {
                        assert!(
                            segwit_address_decode(hrp, &text).is_err(),
                            "{text} accepted"
                        );
                    }
                }
                other => panic!("unknown vector kind {other}"),
            }
        }
        // Every list of both BIPs is present.
        assert_eq!(counts.len(), 6, "{counts:?}");
        assert!(counts.values().all(|&n| n >= 7), "{counts:?}");
    }

    proptest! {
        #[test]
        fn decode_never_panics(raw in proptest::collection::vec(any::<u8>(), 0..100)) {
            let text = String::from_utf8_lossy(&raw);
            let _ = bech32_decode(&text);
            let _ = segwit_address_decode("bc", &text);
        }

        #[test]
        fn u5_round_trip(data in proptest::collection::vec(any::<u8>(), 0..50)) {
            prop_assert_eq!(u5_to_bytes(&bytes_to_u5(&data)).unwrap(), data);
        }

        #[test]
        fn encode_decode(hrp in "[a-z]{1,10}", data in proptest::collection::vec(0u8..32, 0..60)) {
            for variant in [Bech32Variant::Bech32, Bech32Variant::Bech32m] {
                let s = bech32_encode(&hrp, &data, variant).unwrap();
                let d = bech32_decode(&s).unwrap();
                prop_assert_eq!(d.hrp(), hrp.as_str());
                prop_assert_eq!(d.data(), &data[..]);
                prop_assert_eq!(d.variant(), variant);
            }
        }
    }
}
