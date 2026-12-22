//! Attribute values and how they become scalars.

use std::fmt;

use curve25519_dalek::scalar::Scalar;
use zeroize::Zeroize;

use super::group::{hash_to_scalar, scalar_from_i64};
use crate::codec::Reader;
use crate::error::{CryptoError, Result};

/// Domain of the hash that turns a text attribute into a scalar.
pub(crate) const TEXT_DOMAIN: &str = "legalis-crypto/zk/attribute-text/v1";

/// Longest text attribute value, in bytes of UTF-8.
pub const MAX_TEXT_LEN: usize = 1024;

/// Largest number of decimal places of an [`AttributeValue::Amount`].
pub const MAX_AMOUNT_SCALE: u8 = 18;

const TAG_UNSIGNED: u8 = 0x01;
const TAG_SIGNED: u8 = 0x02;
const TAG_AMOUNT: u8 = 0x03;
const TAG_BOOLEAN: u8 = 0x04;
const TAG_DATE: u8 = 0x05;
const TAG_TEXT: u8 = 0x06;

/// The type of an attribute. It is public: it travels next to the
/// commitment and is bound into every proof about the attribute.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{AttributeKind, AttributeValue};
///
/// assert_eq!(AttributeValue::from(18u64).kind(), AttributeKind::Unsigned);
/// assert!(AttributeKind::Signed.is_ordered());
/// assert!(!AttributeKind::Text.is_ordered());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum AttributeKind {
    /// An unsigned 64-bit integer.
    Unsigned,
    /// A signed 64-bit integer.
    Signed,
    /// A signed 64-bit count of minor units with `scale` decimal places
    /// (scale 2: cents).
    Amount {
        /// Number of decimal places, at most [`MAX_AMOUNT_SCALE`].
        scale: u8,
    },
    /// `true` or `false`.
    Boolean,
    /// A calendar date as a signed day number (day 0 is 1970-01-01).
    Date,
    /// A string or an enumeration value. Only equality and set membership
    /// can be proven about it.
    Text,
}

impl AttributeKind {
    /// `true` for the kinds that have an order (`<`, `<=`, ranges).
    #[must_use]
    pub fn is_ordered(&self) -> bool {
        self.integer_domain().is_some()
    }

    /// The smallest and largest integer of an ordered kind.
    pub(crate) fn integer_domain(&self) -> Option<(i128, i128)> {
        match self {
            Self::Unsigned => Some((0, i128::from(u64::MAX))),
            Self::Signed | Self::Amount { .. } | Self::Date => {
                Some((i128::from(i64::MIN), i128::from(i64::MAX)))
            }
            Self::Boolean | Self::Text => None,
        }
    }

    /// Checks the parameters of the kind.
    pub(crate) fn validate(&self) -> Result<()> {
        if let Self::Amount { scale } = self
            && *scale > MAX_AMOUNT_SCALE
        {
            return Err(CryptoError::malformed(
                "zk attribute",
                format!("an amount has at most {MAX_AMOUNT_SCALE} decimal places, found {scale}"),
            ));
        }
        Ok(())
    }

    /// Appends the canonical encoding: a tag byte, then the scale for an
    /// amount.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Unsigned => out.push(TAG_UNSIGNED),
            Self::Signed => out.push(TAG_SIGNED),
            Self::Amount { scale } => {
                out.push(TAG_AMOUNT);
                out.push(*scale);
            }
            Self::Boolean => out.push(TAG_BOOLEAN),
            Self::Date => out.push(TAG_DATE),
            Self::Text => out.push(TAG_TEXT),
        }
    }

    /// Reads the canonical encoding.
    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self> {
        let kind = match r.u8()? {
            TAG_UNSIGNED => Self::Unsigned,
            TAG_SIGNED => Self::Signed,
            TAG_AMOUNT => Self::Amount { scale: r.u8()? },
            TAG_BOOLEAN => Self::Boolean,
            TAG_DATE => Self::Date,
            TAG_TEXT => Self::Text,
            other => {
                return Err(CryptoError::malformed(
                    "zk attribute",
                    format!("unknown attribute kind {other:#04x}"),
                ));
            }
        };
        kind.validate()?;
        Ok(kind)
    }
}

impl fmt::Display for AttributeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsigned => f.write_str("unsigned"),
            Self::Signed => f.write_str("signed"),
            Self::Amount { scale } => write!(f, "amount(scale {scale})"),
            Self::Boolean => f.write_str("boolean"),
            Self::Date => f.write_str("date"),
            Self::Text => f.write_str("text"),
        }
    }
}

/// The value of an attribute: what a commitment hides, and what a predicate
/// compares it with.
///
/// # How a value becomes a scalar
///
/// A Pedersen commitment commits to an element of the scalar field of
/// ristretto255 (integers modulo the prime `l` just above 2^252):
///
/// | Kind | Scalar |
/// |---|---|
/// | `Unsigned(n)` | `n` |
/// | `Signed(n)`, `Date(n)` | `n` for `n >= 0`, `l - |n|` for `n < 0` |
/// | `Amount { minor_units, .. }` | as `Signed(minor_units)`; the scale is part of the kind |
/// | `Boolean(b)` | `0` or `1` |
/// | `Text(s)` | SHA-512 transcript `legalis-crypto/zk/attribute-text/v1`, field `text` = the UTF-8 bytes, reduced modulo `l` |
///
/// Text is compared byte for byte: normalise (Unicode NFC, case) before
/// committing if two spellings must count as equal.
///
/// The type is not secret by itself (predicates hold public constants of
/// this type), so it has an ordinary `Debug`. The secret copy of a value
/// lives in an [`super::Opening`], which is redacted and zeroised.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{AttributeKind, AttributeValue};
///
/// let age = AttributeValue::from(34u64);
/// let balance = AttributeValue::Amount { minor_units: -1250, scale: 2 }; // -12.50
/// let born = AttributeValue::date(1990, 2, 28)?;
/// assert_eq!(born, AttributeValue::Date(7363));
/// assert_eq!(balance.kind(), AttributeKind::Amount { scale: 2 });
/// assert_eq!(AttributeValue::from("JP").kind(), AttributeKind::Text);
/// # let _ = age;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AttributeValue {
    /// An unsigned 64-bit integer (an age, a count, a number of months).
    Unsigned(u64),
    /// A signed 64-bit integer.
    Signed(i64),
    /// An amount of money or another fixed-point quantity.
    Amount {
        /// The amount in minor units (`1250` with scale 2 is 12.50).
        minor_units: i64,
        /// Number of decimal places, at most [`MAX_AMOUNT_SCALE`].
        scale: u8,
    },
    /// A boolean.
    Boolean(bool),
    /// A date as a day number: days since 1970-01-01 in the proleptic
    /// Gregorian calendar, negative before it. See
    /// [`AttributeValue::date`].
    Date(i64),
    /// A string or enumeration value, at most [`MAX_TEXT_LEN`] bytes.
    Text(String),
}

impl AttributeValue {
    /// The date `year-month-day` of the proleptic Gregorian calendar.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the date does not exist (month 13,
    /// 30 February).
    pub fn date(year: i32, month: u8, day: u8) -> Result<Self> {
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let days_in_month = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => 0,
        };
        if day == 0 || day > days_in_month {
            return Err(CryptoError::malformed(
                "zk attribute",
                format!("{year}-{month:02}-{day:02} is not a calendar date"),
            ));
        }
        // Days from the civil date (Howard Hinnant's algorithm), in i64.
        let y = i64::from(year) - i64::from(month <= 2);
        let era = y.div_euclid(400);
        let year_of_era = y.rem_euclid(400);
        let month_shifted = (i64::from(month) + 9) % 12;
        let day_of_year = (153 * month_shifted + 2) / 5 + i64::from(day) - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        Ok(Self::Date(era * 146_097 + day_of_era - 719_468))
    }

    /// The kind of the value.
    #[must_use]
    pub fn kind(&self) -> AttributeKind {
        match self {
            Self::Unsigned(_) => AttributeKind::Unsigned,
            Self::Signed(_) => AttributeKind::Signed,
            Self::Amount { scale, .. } => AttributeKind::Amount { scale: *scale },
            Self::Boolean(_) => AttributeKind::Boolean,
            Self::Date(_) => AttributeKind::Date,
            Self::Text(_) => AttributeKind::Text,
        }
    }

    /// Checks the limits (text length, amount scale).
    pub(crate) fn validate(&self) -> Result<()> {
        self.kind().validate()?;
        if let Self::Text(text) = self
            && text.len() > MAX_TEXT_LEN
        {
            return Err(CryptoError::limit(format!(
                "a text attribute of {} bytes exceeds the limit of {MAX_TEXT_LEN}",
                text.len()
            )));
        }
        Ok(())
    }

    /// The integer of an ordered value.
    pub(crate) fn integer(&self) -> Option<i128> {
        match self {
            Self::Unsigned(n) => Some(i128::from(*n)),
            Self::Signed(n) | Self::Date(n) => Some(i128::from(*n)),
            Self::Amount { minor_units, .. } => Some(i128::from(*minor_units)),
            Self::Boolean(_) | Self::Text(_) => None,
        }
    }

    /// The scalar a commitment to this value commits to (see the type
    /// documentation).
    pub(crate) fn to_scalar(&self) -> Result<Scalar> {
        self.validate()?;
        Ok(match self {
            Self::Unsigned(n) => Scalar::from(*n),
            Self::Signed(n) | Self::Date(n) => scalar_from_i64(*n),
            Self::Amount { minor_units, .. } => scalar_from_i64(*minor_units),
            Self::Boolean(b) => Scalar::from(u64::from(*b)),
            Self::Text(text) => hash_to_scalar(TEXT_DOMAIN, &[("text", text.as_bytes())])?,
        })
    }

    /// Appends the canonical encoding: the kind, then the value (integers
    /// big-endian, text with a `u16` length).
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.validate()?;
        self.kind().encode(out);
        match self {
            Self::Unsigned(n) => out.extend_from_slice(&n.to_be_bytes()),
            Self::Signed(n) | Self::Date(n) => out.extend_from_slice(&n.to_be_bytes()),
            Self::Amount { minor_units, .. } => out.extend_from_slice(&minor_units.to_be_bytes()),
            Self::Boolean(b) => out.push(u8::from(*b)),
            Self::Text(text) => {
                let len = u16::try_from(text.len())
                    .map_err(|_| CryptoError::limit("text attribute too long"))?;
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(text.as_bytes());
            }
        }
        Ok(())
    }

    /// The canonical encoding as a new vector.
    pub(crate) fn to_canonical_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(16);
        self.encode(&mut out)?;
        Ok(out)
    }

    /// Reads the canonical encoding.
    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self> {
        let value = match AttributeKind::decode(r)? {
            AttributeKind::Unsigned => Self::Unsigned(r.u64()?),
            AttributeKind::Signed => Self::Signed(i64::from_be_bytes(r.array()?)),
            AttributeKind::Amount { scale } => Self::Amount {
                minor_units: i64::from_be_bytes(r.array()?),
                scale,
            },
            AttributeKind::Boolean => match r.u8()? {
                0 => Self::Boolean(false),
                1 => Self::Boolean(true),
                other => {
                    return Err(CryptoError::malformed(
                        "zk attribute",
                        format!("a boolean is 0 or 1, found {other}"),
                    ));
                }
            },
            AttributeKind::Date => Self::Date(i64::from_be_bytes(r.array()?)),
            AttributeKind::Text => {
                let len = usize::from(r.u16()?);
                if len > MAX_TEXT_LEN {
                    return Err(CryptoError::malformed(
                        "zk attribute",
                        "text longer than the limit",
                    ));
                }
                let text = std::str::from_utf8(r.take(len)?)
                    .map_err(|_| CryptoError::malformed("zk attribute", "text is not UTF-8"))?;
                Self::Text(text.to_owned())
            }
        };
        Ok(value)
    }
}

impl Zeroize for AttributeValue {
    fn zeroize(&mut self) {
        match self {
            Self::Unsigned(n) => n.zeroize(),
            Self::Signed(n) | Self::Date(n) => n.zeroize(),
            Self::Amount { minor_units, .. } => minor_units.zeroize(),
            Self::Boolean(b) => b.zeroize(),
            Self::Text(text) => text.zeroize(),
        }
    }
}

impl fmt::Display for AttributeValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsigned(n) => write!(f, "{n}"),
            Self::Signed(n) => write!(f, "{n}"),
            Self::Amount { minor_units, scale } => {
                let divisor = 10u128.pow(u32::from(*scale));
                let magnitude = u128::from(minor_units.unsigned_abs());
                let sign = if *minor_units < 0 { "-" } else { "" };
                if *scale == 0 {
                    write!(f, "{sign}{magnitude}")
                } else {
                    write!(
                        f,
                        "{sign}{}.{:0width$}",
                        magnitude / divisor,
                        magnitude % divisor,
                        width = usize::from(*scale)
                    )
                }
            }
            Self::Boolean(b) => write!(f, "{b}"),
            Self::Date(days) => match civil_from_days(*days) {
                Some((year, month, day)) => write!(f, "{year:04}-{month:02}-{day:02}"),
                None => write!(f, "day {days}"),
            },
            Self::Text(text) => write!(f, "{text:?}"),
        }
    }
}

/// The calendar date of a day number (the inverse of
/// [`AttributeValue::date`]), for day numbers within a few million years of
/// 1970; `None` beyond, where the arithmetic would overflow.
fn civil_from_days(days: i64) -> Option<(i64, i64, i64)> {
    const LIMIT: i64 = 1_000_000_000_000;
    if !(-LIMIT..=LIMIT).contains(&days) {
        return None;
    }
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_shifted + 2) / 5 + 1;
    let month = if month_shifted < 10 {
        month_shifted + 3
    } else {
        month_shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    Some((year, month, day))
}

impl From<u64> for AttributeValue {
    fn from(n: u64) -> Self {
        Self::Unsigned(n)
    }
}

impl From<u32> for AttributeValue {
    fn from(n: u32) -> Self {
        Self::Unsigned(u64::from(n))
    }
}

impl From<i64> for AttributeValue {
    fn from(n: i64) -> Self {
        Self::Signed(n)
    }
}

impl From<i32> for AttributeValue {
    fn from(n: i32) -> Self {
        Self::Signed(i64::from(n))
    }
}

impl From<bool> for AttributeValue {
    fn from(b: bool) -> Self {
        Self::Boolean(b)
    }
}

impl From<&str> for AttributeValue {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<String> for AttributeValue {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

/// Largest number of values in the public set of a membership statement.
pub const MAX_SET_SIZE: usize = 256;

/// The canonical form of a public set: every value valid, all of one kind,
/// sorted by canonical encoding, duplicates removed, 1 to [`MAX_SET_SIZE`]
/// values. Two lists that describe the same set give the same result.
pub(crate) fn canonical_set(values: &[AttributeValue]) -> Result<Vec<AttributeValue>> {
    let Some(first) = values.first() else {
        return Err(CryptoError::malformed(
            "zk set",
            "membership in an empty set can never hold",
        ));
    };
    let kind = first.kind();
    let mut keyed = Vec::with_capacity(values.len().min(MAX_SET_SIZE + 1));
    for value in values {
        if value.kind() != kind {
            return Err(CryptoError::malformed(
                "zk set",
                "the values of a set must all be of one kind",
            ));
        }
        keyed.push((value.to_canonical_bytes()?, value));
    }
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.dedup_by(|a, b| a.0 == b.0);
    if keyed.len() > MAX_SET_SIZE {
        return Err(CryptoError::limit(format!(
            "a set of {} values exceeds the limit of {MAX_SET_SIZE}",
            keyed.len()
        )));
    }
    Ok(keyed.into_iter().map(|(_, value)| value.clone()).collect())
}

/// Checks an attribute name: 1 to [`MAX_ATTRIBUTE_NAME_LEN`] bytes of UTF-8
/// without control characters.
pub(crate) fn validate_attribute_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_ATTRIBUTE_NAME_LEN {
        return Err(CryptoError::malformed(
            "zk attribute name",
            format!(
                "must be 1..={MAX_ATTRIBUTE_NAME_LEN} bytes, found {}",
                name.len()
            ),
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(CryptoError::malformed(
            "zk attribute name",
            "must not contain control characters",
        ));
    }
    Ok(())
}

/// Longest attribute name, in bytes of UTF-8.
pub const MAX_ATTRIBUTE_NAME_LEN: usize = 128;

/// Appends an attribute name with its one-byte length.
pub(crate) fn encode_attribute_name(out: &mut Vec<u8>, name: &str) -> Result<()> {
    validate_attribute_name(name)?;
    let len = u8::try_from(name.len())
        .map_err(|_| CryptoError::malformed("zk attribute name", "too long"))?;
    out.push(len);
    out.extend_from_slice(name.as_bytes());
    Ok(())
}

/// Reads an attribute name written by [`encode_attribute_name`].
pub(crate) fn decode_attribute_name(r: &mut Reader<'_>) -> Result<String> {
    let len = usize::from(r.u8()?);
    let name = std::str::from_utf8(r.take(len)?)
        .map_err(|_| CryptoError::malformed("zk attribute name", "not UTF-8"))?;
    validate_attribute_name(name)?;
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::{hex_decode, hex_encode};

    fn round_trip(value: &AttributeValue) -> AttributeValue {
        let bytes = value.to_canonical_bytes().unwrap();
        let mut r = Reader::new("test", &bytes);
        let back = AttributeValue::decode(&mut r).unwrap();
        r.finish().unwrap();
        back
    }

    #[test]
    fn canonical_encoding_round_trips_every_kind() {
        let values = [
            AttributeValue::Unsigned(0),
            AttributeValue::Unsigned(u64::MAX),
            AttributeValue::Signed(i64::MIN),
            AttributeValue::Signed(-1),
            AttributeValue::Signed(i64::MAX),
            AttributeValue::Amount {
                minor_units: -1250,
                scale: 2,
            },
            AttributeValue::Amount {
                minor_units: 3_000_000,
                scale: 0,
            },
            AttributeValue::Boolean(false),
            AttributeValue::Boolean(true),
            AttributeValue::Date(-719_468),
            AttributeValue::Date(20_000),
            AttributeValue::Text(String::new()),
            AttributeValue::Text("日本".into()),
            AttributeValue::Text("x".repeat(MAX_TEXT_LEN)),
        ];
        let mut encodings = Vec::new();
        for value in &values {
            assert_eq!(&round_trip(value), value);
            encodings.push(value.to_canonical_bytes().unwrap());
        }
        encodings.sort();
        encodings.dedup();
        assert_eq!(encodings.len(), values.len());
        assert_eq!(
            AttributeValue::Unsigned(258).to_canonical_bytes().unwrap(),
            [1, 0, 0, 0, 0, 0, 0, 1, 2]
        );
        assert_eq!(
            AttributeValue::Text("JP".into())
                .to_canonical_bytes()
                .unwrap(),
            [6, 0, 2, b'J', b'P']
        );
    }

    #[test]
    fn decoding_is_strict() {
        let decode = |bytes: &[u8]| {
            let mut r = Reader::new("test", bytes);
            AttributeValue::decode(&mut r).and_then(|v| r.finish().map(|()| v))
        };
        assert!(decode(&[]).is_err());
        assert!(decode(&[0x00]).is_err());
        assert!(decode(&[0x07, 0]).is_err());
        assert!(decode(&[TAG_UNSIGNED, 0, 0, 0]).is_err());
        assert!(decode(&[TAG_BOOLEAN, 2]).is_err());
        assert!(decode(&[TAG_AMOUNT, 19, 0, 0, 0, 0, 0, 0, 0, 1]).is_err());
        assert!(decode(&[TAG_TEXT, 0, 2, 0xff, 0xfe]).is_err());
        assert!(decode(&[TAG_TEXT, 0, 3, b'a']).is_err());
        assert!(decode(&[TAG_TEXT, 0xff, 0xff]).is_err());
        assert!(decode(&[TAG_BOOLEAN, 1, 0]).is_err());
        assert!(
            AttributeValue::Text("x".repeat(MAX_TEXT_LEN + 1))
                .to_canonical_bytes()
                .unwrap_err()
                .is_limit_exceeded()
        );
        assert!(
            AttributeValue::Amount {
                minor_units: 1,
                scale: 19
            }
            .to_scalar()
            .is_err()
        );
    }

    #[test]
    fn scalars_follow_the_documented_table() {
        assert_eq!(
            AttributeValue::Unsigned(18).to_scalar().unwrap(),
            Scalar::from(18u64)
        );
        assert_eq!(
            AttributeValue::Signed(-18).to_scalar().unwrap(),
            -Scalar::from(18u64)
        );
        assert_eq!(AttributeValue::Date(-1).to_scalar().unwrap(), -Scalar::ONE);
        assert_eq!(
            AttributeValue::Amount {
                minor_units: -1250,
                scale: 2
            }
            .to_scalar()
            .unwrap(),
            -Scalar::from(1250u64)
        );
        assert_eq!(
            AttributeValue::Boolean(true).to_scalar().unwrap(),
            Scalar::ONE
        );
        assert_eq!(
            AttributeValue::Boolean(false).to_scalar().unwrap(),
            Scalar::ZERO
        );
        // The same integer under two integer kinds is the same scalar; the
        // kind is carried next to the commitment, not inside it.
        assert_eq!(
            AttributeValue::Unsigned(5).to_scalar().unwrap(),
            AttributeValue::Signed(5).to_scalar().unwrap()
        );
    }

    #[test]
    fn text_hash_matches_the_reference_script() {
        let data = include_str!("../../tests/data/zk_ristretto255.txt");
        let mut seen = 0;
        for line in data.lines().filter(|l| l.starts_with("text ")) {
            let f: Vec<&str> = line.split(' ').collect();
            let utf8 = if f[1] == "-" {
                Vec::new()
            } else {
                hex_decode(f[1]).unwrap()
            };
            let text = String::from_utf8(utf8).unwrap();
            let scalar = AttributeValue::Text(text).to_scalar().unwrap();
            assert_eq!(hex_encode(scalar.as_bytes()), f[2]);
            seen += 1;
        }
        assert_eq!(seen, 5);
        assert_ne!(
            AttributeValue::from("JP").to_scalar().unwrap(),
            AttributeValue::from("jp").to_scalar().unwrap()
        );
    }

    #[test]
    fn dates_are_day_numbers() {
        assert_eq!(
            AttributeValue::date(1970, 1, 1).unwrap(),
            AttributeValue::Date(0)
        );
        assert_eq!(
            AttributeValue::date(1969, 12, 31).unwrap(),
            AttributeValue::Date(-1)
        );
        assert_eq!(
            AttributeValue::date(2000, 3, 1).unwrap(),
            AttributeValue::Date(11_017)
        );
        assert_eq!(
            AttributeValue::date(2026, 12, 22).unwrap(),
            AttributeValue::Date(20_809)
        );
        assert_eq!(
            AttributeValue::date(1, 1, 1).unwrap(),
            AttributeValue::Date(-719_162)
        );
        assert_eq!(
            AttributeValue::date(2024, 2, 29).unwrap(),
            AttributeValue::Date(19_782)
        );
        for (y, m, d) in [
            (2023, 2, 29),
            (1900, 2, 29),
            (2024, 13, 1),
            (2024, 0, 1),
            (2024, 4, 31),
            (2024, 1, 0),
        ] {
            assert!(AttributeValue::date(y, m, d).is_err(), "{y}-{m}-{d}");
        }
        // Consecutive days differ by one across month and year ends.
        let mut previous = AttributeValue::date(1999, 12, 30)
            .unwrap()
            .integer()
            .unwrap();
        for (y, m, d) in [(1999, 12, 31), (2000, 1, 1), (2000, 1, 2)] {
            let day = AttributeValue::date(y, m, d).unwrap().integer().unwrap();
            assert_eq!(day, previous + 1);
            previous = day;
        }
    }

    #[test]
    fn kinds_display_and_domains() {
        assert_eq!(
            AttributeKind::Unsigned.integer_domain(),
            Some((0, i128::from(u64::MAX)))
        );
        assert_eq!(
            AttributeKind::Date.integer_domain(),
            Some((i128::from(i64::MIN), i128::from(i64::MAX)))
        );
        assert!(AttributeKind::Boolean.integer_domain().is_none());
        assert_eq!(
            AttributeValue::Amount {
                minor_units: -1250,
                scale: 2
            }
            .to_string(),
            "-12.50"
        );
        assert_eq!(
            AttributeValue::Amount {
                minor_units: 7,
                scale: 0
            }
            .to_string(),
            "7"
        );
        assert_eq!(AttributeValue::from("JP").to_string(), "\"JP\"");
        assert_eq!(
            AttributeKind::Amount { scale: 2 }.to_string(),
            "amount(scale 2)"
        );
        let mut secret = AttributeValue::Text("secret".into());
        secret.zeroize();
        assert_eq!(secret, AttributeValue::Text(String::new()));
    }

    #[test]
    fn dates_display_as_calendar_dates() {
        for (year, month, day) in [
            (1970, 1, 1),
            (1969, 12, 31),
            (2000, 2, 29),
            (2024, 2, 29),
            (2026, 12, 22),
            (1900, 3, 1),
            (1, 1, 1),
            (9999, 12, 31),
        ] {
            let date = AttributeValue::date(year, month, day).unwrap();
            assert_eq!(date.to_string(), format!("{year:04}-{month:02}-{day:02}"));
        }
        // Every day of four centuries maps back to itself.
        let start = match AttributeValue::date(1800, 1, 1).unwrap() {
            AttributeValue::Date(n) => n,
            _ => unreachable!(),
        };
        let mut previous = (1799, 12, 31);
        for days in start..start + 146_097 {
            let (y, m, d) = civil_from_days(days).unwrap();
            assert_eq!(
                AttributeValue::date(y as i32, m as u8, d as u8).unwrap(),
                AttributeValue::Date(days)
            );
            assert!((y, m, d) > previous);
            previous = (y, m, d);
        }
        // Far outside the calendar the day number is shown as it is.
        assert_eq!(
            AttributeValue::Date(i64::MAX).to_string(),
            format!("day {}", i64::MAX)
        );
        assert_eq!(
            AttributeValue::Date(i64::MIN).to_string(),
            format!("day {}", i64::MIN)
        );
    }

    #[test]
    fn sets_are_canonicalised() {
        let a = canonical_set(&["b".into(), "a".into(), "b".into(), "c".into()]).unwrap();
        let b = canonical_set(&["c".into(), "b".into(), "a".into()]).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 3);
        assert!(canonical_set(&[]).unwrap_err().is_malformed());
        assert!(
            canonical_set(&["a".into(), 1u64.into()])
                .unwrap_err()
                .is_malformed()
        );
        let many: Vec<AttributeValue> = (0..=MAX_SET_SIZE as u64).map(Into::into).collect();
        assert!(canonical_set(&many).unwrap_err().is_limit_exceeded());
        assert_eq!(
            canonical_set(&many[..MAX_SET_SIZE]).unwrap().len(),
            MAX_SET_SIZE
        );
        // Integers sort numerically because the encoding is big-endian.
        let numbers = canonical_set(&[300u64.into(), 2u64.into(), 70_000u64.into()]).unwrap();
        assert_eq!(numbers, vec![2u64.into(), 300u64.into(), 70_000u64.into()]);
    }

    #[test]
    fn attribute_names_are_validated() {
        assert!(validate_attribute_name("age").is_ok());
        assert!(validate_attribute_name("年齢").is_ok());
        assert!(validate_attribute_name("").is_err());
        assert!(validate_attribute_name("a\nb").is_err());
        assert!(validate_attribute_name(&"x".repeat(129)).is_err());
        let mut out = Vec::new();
        encode_attribute_name(&mut out, "age").unwrap();
        assert_eq!(out, [3, b'a', b'g', b'e']);
        let mut r = Reader::new("test", &out);
        assert_eq!(decode_attribute_name(&mut r).unwrap(), "age");
        let mut r = Reader::new("test", &[0]);
        assert!(decode_attribute_name(&mut r).is_err());
    }
}
