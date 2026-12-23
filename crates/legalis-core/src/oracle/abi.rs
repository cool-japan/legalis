//! Calldata and strict result decoding for on-chain price feeds, per the
//! Solidity contract ABI specification (every value is one 32-byte
//! big-endian word; `uintN` / `intN` results must be canonical, i.e.
//! zero- or sign-extended from N bits).
//!
//! * Chainlink `AggregatorV3Interface`: `decimals()` and
//!   `latestRoundData()` returning `(uint80 roundId, int256 answer,
//!   uint256 startedAt, uint256 updatedAt, uint80 answeredInRound)`.
//! * API3 `IApi3ReaderProxy`: `read()` returning `(int224 value, uint32
//!   timestamp)`; values carry 18 decimals.
//! * Band Protocol `IStdReference`: `getReferenceData(string,string)`
//!   returning `(uint256 rate, uint256 lastUpdatedBase, uint256
//!   lastUpdatedQuote)`; rates carry 18 decimals.
//!
//! Function selectors are the first four bytes of the Keccak-256 hash of
//! the canonical signature (legalis-crypto's `keccak256`). A result of the
//! wrong length, a non-canonical word, or a number outside the range this
//! crate represents (answers as `i128` for [`Decimal`], times as `i64`) is
//! [`AbiError`]; nothing is truncated.

use crate::money::{Decimal, MAX_SCALE};

/// Why a result could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {what}: {reason}")]
pub struct AbiError {
    /// What was being decoded.
    pub what: &'static str,
    /// What is wrong.
    pub reason: String,
}

fn err(what: &'static str, reason: impl Into<String>) -> AbiError {
    AbiError {
        what,
        reason: reason.into(),
    }
}

/// The 4-byte selector of a canonical function signature.
#[must_use]
pub fn selector(signature: &str) -> [u8; 4] {
    let digest = legalis_crypto::hash::keccak256(signature.as_bytes());
    let bytes: &[u8] = digest.as_ref();
    [bytes[0], bytes[1], bytes[2], bytes[3]]
}

/// Calldata of Chainlink `decimals()`.
#[must_use]
pub fn chainlink_decimals_call() -> Vec<u8> {
    selector("decimals()").to_vec()
}

/// Calldata of Chainlink `latestRoundData()`.
#[must_use]
pub fn chainlink_latest_round_call() -> Vec<u8> {
    selector("latestRoundData()").to_vec()
}

/// Calldata of API3 `read()`.
#[must_use]
pub fn api3_read_call() -> Vec<u8> {
    selector("read()").to_vec()
}

/// Calldata of Band `getReferenceData(base, quote)`: the selector, two head
/// words with the offsets of the strings, then each string as its length
/// word and its bytes padded to a multiple of 32.
#[must_use]
pub fn band_reference_call(base: &str, quote: &str) -> Vec<u8> {
    let padded = |s: &str| s.len().div_ceil(32) * 32;
    let mut out = selector("getReferenceData(string,string)").to_vec();
    let first = 64usize;
    let second = first + 32 + padded(base);
    out.extend(word_from_usize(first));
    out.extend(word_from_usize(second));
    for s in [base, quote] {
        out.extend(word_from_usize(s.len()));
        out.extend(s.as_bytes());
        out.resize(out.len() + (padded(s) - s.len()), 0);
    }
    out
}

fn word_from_usize(v: usize) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[24..].copy_from_slice(&u64::try_from(v).unwrap_or(u64::MAX).to_be_bytes());
    w
}

fn words<'a, const N: usize>(
    data: &'a [u8],
    what: &'static str,
) -> Result<[&'a [u8]; N], AbiError> {
    if data.len() != 32 * N {
        return Err(err(
            what,
            format!("expected {} bytes, got {}", 32 * N, data.len()),
        ));
    }
    let mut out: [&[u8]; N] = [&[]; N];
    for (i, w) in data.chunks_exact(32).enumerate() {
        out[i] = w;
    }
    Ok(out)
}

/// An unsigned word of at most `bits` bits, as u128.
fn uint(word: &[u8], bits: u32, what: &'static str) -> Result<u128, AbiError> {
    let high_zero_bytes = 32 - (bits.div_ceil(8) as usize);
    if word[..high_zero_bytes].iter().any(|&b| b != 0) {
        return Err(err(what, format!("not a canonical uint{bits}")));
    }
    if bits > 128 && word[..16].iter().any(|&b| b != 0) {
        return Err(err(what, "value does not fit 128 bits"));
    }
    let mut low = [0u8; 16];
    low.copy_from_slice(&word[16..]);
    let v = u128::from_be_bytes(low);
    if bits < 128 && v >> bits != 0 {
        return Err(err(what, format!("not a canonical uint{bits}")));
    }
    Ok(v)
}

/// A signed word of `bits` bits (sign-extended to 256), as i128.
fn int(word: &[u8], bits: u32, what: &'static str) -> Result<i128, AbiError> {
    let negative = word[0] & 0x80 != 0;
    let fill = if negative { 0xff } else { 0x00 };
    // Canonical: the 256 - bits high bits all equal the sign.
    let full_bytes = (256 - bits) / 8;
    if word[..full_bytes as usize].iter().any(|&b| b != fill) {
        return Err(err(what, format!("not a canonical int{bits}")));
    }
    // Representable here: the high 16 bytes are pure sign extension of
    // the low 16.
    if word[..16].iter().any(|&b| b != fill) {
        return Err(err(what, "value does not fit 128 bits"));
    }
    let mut low = [0u8; 16];
    low.copy_from_slice(&word[16..]);
    let v = i128::from_be_bytes(low);
    if (v < 0) != negative {
        return Err(err(what, "value does not fit 128 bits"));
    }
    Ok(v)
}

fn time(word: &[u8], bits: u32, what: &'static str) -> Result<i64, AbiError> {
    let v = uint(word, bits, what)?;
    i64::try_from(v).map_err(|_| err(what, "timestamp out of range"))
}

fn decimal(units: i128, scale: u32, what: &'static str) -> Result<Decimal, AbiError> {
    Decimal::new(units, scale).map_err(|e| err(what, e.to_string()))
}

/// Decodes the result of Chainlink `decimals()`.
///
/// # Errors
///
/// [`AbiError`] for a result that is not one canonical `uint8` word, or
/// more than [`MAX_SCALE`] decimals.
pub fn decode_chainlink_decimals(data: &[u8]) -> Result<u32, AbiError> {
    let [w] = words::<1>(data, "decimals() result")?;
    let d = uint(w, 8, "decimals() result")?;
    let d = u32::try_from(d).map_err(|_| err("decimals() result", "out of range"))?;
    if d > MAX_SCALE {
        return Err(err(
            "decimals() result",
            format!("{d} decimals exceed the supported {MAX_SCALE}"),
        ));
    }
    Ok(d)
}

/// One Chainlink round as reported by `latestRoundData()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainlinkRound {
    /// The round id (uint80).
    pub round_id: u128,
    /// The answer, scaled by the feed's decimals.
    pub answer: Decimal,
    /// When the round started (Unix seconds).
    pub started_at: i64,
    /// When the answer was last updated (Unix seconds); 0 means the round
    /// is not complete.
    pub updated_at: i64,
    /// The round in which the answer was computed (uint80).
    pub answered_in_round: u128,
}

/// Decodes the result of Chainlink `latestRoundData()` for a feed with
/// `decimals` decimals.
///
/// # Errors
///
/// [`AbiError`] for anything but five canonical words, an answer outside
/// `i128` or a time outside `i64`.
pub fn decode_chainlink_round(data: &[u8], decimals: u32) -> Result<ChainlinkRound, AbiError> {
    const WHAT: &str = "latestRoundData() result";
    let [round, answer, started, updated, answered] = words::<5>(data, WHAT)?;
    Ok(ChainlinkRound {
        round_id: uint(round, 80, WHAT)?,
        answer: decimal(int(answer, 256, WHAT)?, decimals, WHAT)?,
        started_at: time(started, 256, WHAT)?,
        updated_at: time(updated, 256, WHAT)?,
        answered_in_round: uint(answered, 80, WHAT)?,
    })
}

/// Decodes the result of API3 `read()`: `(value with 18 decimals, Unix
/// timestamp)`.
///
/// # Errors
///
/// [`AbiError`] for anything but a canonical `int224` and `uint32` word,
/// or a value outside `i128`.
pub fn decode_api3_read(data: &[u8]) -> Result<(Decimal, i64), AbiError> {
    const WHAT: &str = "read() result";
    let [value, timestamp] = words::<2>(data, WHAT)?;
    Ok((
        decimal(int(value, 224, WHAT)?, 18, WHAT)?,
        time(timestamp, 32, WHAT)?,
    ))
}

/// Decodes the result of Band `getReferenceData`: `(rate with 18
/// decimals, lastUpdatedBase, lastUpdatedQuote)`.
///
/// # Errors
///
/// [`AbiError`] for anything but three canonical words, a rate above
/// `i128::MAX` or times outside `i64`.
pub fn decode_band_reference(data: &[u8]) -> Result<(Decimal, i64, i64), AbiError> {
    const WHAT: &str = "getReferenceData() result";
    let [rate, base, quote] = words::<3>(data, WHAT)?;
    let rate =
        i128::try_from(uint(rate, 256, WHAT)?).map_err(|_| err(WHAT, "rate out of range"))?;
    Ok((
        decimal(rate, 18, WHAT)?,
        time(base, 256, WHAT)?,
        time(quote, 256, WHAT)?,
    ))
}
