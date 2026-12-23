//! The exact decimal number type.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use super::{MoneyError, RoundingMode, div_round, pow10};

/// The largest number of decimal places a [`Decimal`] can carry.
pub const MAX_SCALE: u32 = 30;

/// Longest string [`Decimal::from_str`] accepts (sign, digits, point).
const MAX_PARSE_LEN: usize = 128;

/// A signed decimal number: `units / 10^scale`, exactly.
///
/// `|units| <= i128::MAX` always holds: `i128::MIN` units, which have no
/// negation, are rejected by every constructor and operation with
/// [`MoneyError::Overflow`], so [`Decimal::abs`] and
/// [`Decimal::checked_neg`] are exact for every value.
///
/// Equality, ordering and hashing compare values, so `1.50 == 1.5`.
/// [`fmt::Display`] prints all `scale` decimal places (`1.50`).
#[derive(Debug, Clone, Copy)]
pub struct Decimal {
    units: i128,
    scale: u32,
}

impl Decimal {
    /// Zero.
    pub const ZERO: Self = Self { units: 0, scale: 0 };

    /// One.
    pub const ONE: Self = Self { units: 1, scale: 0 };

    /// `units / 10^scale`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::ScaleTooLarge`] if `scale > MAX_SCALE`;
    /// [`MoneyError::Overflow`] for `i128::MIN` units (see the type's
    /// documentation).
    pub fn new(units: i128, scale: u32) -> Result<Self, MoneyError> {
        if scale > MAX_SCALE {
            return Err(MoneyError::ScaleTooLarge(scale));
        }
        checked(units, scale, || format!("{units} units"))
    }

    /// The integer `value`.
    #[must_use]
    pub fn from_int(value: i64) -> Self {
        Self {
            units: i128::from(value),
            scale: 0,
        }
    }

    /// The shortest decimal that converts back to the same `f64`: the
    /// number a literal such as `0.1` in source code stood for (not the
    /// binary value `0.1000000000000000055511151231257827...` that the
    /// `f64` holds). Use this at the boundary with code that still
    /// computes in `f64`, then compute exactly.
    ///
    /// # Errors
    ///
    /// [`MoneyError::NotFinite`] for NaN and infinities,
    /// [`MoneyError::Overflow`] when the value has more than about 38
    /// significant digits or more than [`MAX_SCALE`] decimal places.
    pub fn from_f64_shortest(value: f64) -> Result<Self, MoneyError> {
        if !value.is_finite() {
            return Err(MoneyError::NotFinite(value.to_string()));
        }
        // `Display` for f64 prints the shortest round-trip representation
        // in positional notation.
        value
            .to_string()
            .parse()
            .map_err(|_| MoneyError::Overflow(format!("{value} as a decimal")))
    }

    /// The nearest `f64` (lossy; for display and statistics only).
    #[must_use]
    pub fn to_f64_lossy(&self) -> f64 {
        self.to_string()
            .parse()
            .unwrap_or_else(|_| self.units as f64 / 10f64.powi(self.scale as i32))
    }

    /// The integer units (`value * 10^scale`).
    #[must_use]
    pub fn units(&self) -> i128 {
        self.units
    }

    /// The number of decimal places.
    #[must_use]
    pub fn scale(&self) -> u32 {
        self.scale
    }

    /// Whether the value is zero.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.units == 0
    }

    /// Whether the value is below zero.
    #[must_use]
    pub fn is_negative(&self) -> bool {
        self.units < 0
    }

    /// The same value with trailing zero decimal places removed.
    #[must_use]
    pub fn normalized(&self) -> Self {
        let mut units = self.units;
        let mut scale = self.scale;
        while scale > 0 && units % 10 == 0 {
            units /= 10;
            scale -= 1;
        }
        Self { units, scale }
    }

    /// The same value with `scale` decimal places, which must not be fewer
    /// than the value needs (use [`Decimal::round`] to drop places).
    ///
    /// # Errors
    ///
    /// [`MoneyError::ScaleTooLarge`], [`MoneyError::Overflow`], or
    /// [`MoneyError::Inexact`] when places with non-zero digits would be
    /// dropped.
    pub fn rescale(&self, scale: u32) -> Result<Self, MoneyError> {
        if scale > MAX_SCALE {
            return Err(MoneyError::ScaleTooLarge(scale));
        }
        if scale >= self.scale {
            let factor = pow10(scale - self.scale)?;
            let units = self
                .units
                .checked_mul(factor)
                .ok_or_else(|| MoneyError::Overflow(format!("{self} at scale {scale}")))?;
            return checked(units, scale, || format!("{self} at scale {scale}"));
        }
        let factor = pow10(self.scale - scale)?;
        if self.units % factor != 0 {
            return Err(MoneyError::Inexact(format!(
                "{self} has more than {scale} decimal places"
            )));
        }
        Ok(Self {
            units: self.units / factor,
            scale,
        })
    }

    fn aligned(&self, other: &Self) -> Result<(i128, i128, u32), MoneyError> {
        let scale = self.scale.max(other.scale);
        Ok((
            self.rescale(scale)?.units,
            other.rescale(scale)?.units,
            scale,
        ))
    }

    /// `self + other`, exactly.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`].
    pub fn checked_add(&self, other: Self) -> Result<Self, MoneyError> {
        let (a, b, scale) = self.aligned(&other)?;
        let units = a
            .checked_add(b)
            .ok_or_else(|| MoneyError::Overflow(format!("{self} + {other}")))?;
        checked(units, scale, || format!("{self} + {other}"))
    }

    /// `self - other`, exactly.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`].
    pub fn checked_sub(&self, other: Self) -> Result<Self, MoneyError> {
        let (a, b, scale) = self.aligned(&other)?;
        let units = a
            .checked_sub(b)
            .ok_or_else(|| MoneyError::Overflow(format!("{self} - {other}")))?;
        checked(units, scale, || format!("{self} - {other}"))
    }

    /// `self * other`, exactly (the scales add up).
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`], [`MoneyError::ScaleTooLarge`] when the
    /// exact product has more than [`MAX_SCALE`] places (use
    /// [`Decimal::mul_rounded`]).
    pub fn checked_mul(&self, other: Self) -> Result<Self, MoneyError> {
        let units = self
            .units
            .checked_mul(other.units)
            .ok_or_else(|| MoneyError::Overflow(format!("{self} * {other}")))?;
        let exact = checked(units, self.scale + other.scale, || {
            format!("{self} * {other}")
        })?
        .normalized_to(self.scale.max(other.scale));
        if exact.scale > MAX_SCALE {
            return Err(MoneyError::ScaleTooLarge(exact.scale));
        }
        Ok(exact)
    }

    /// Strips trailing zeros down to (not below) `min_scale`.
    fn normalized_to(self, min_scale: u32) -> Self {
        let mut units = self.units;
        let mut scale = self.scale;
        while scale > min_scale && units % 10 == 0 {
            units /= 10;
            scale -= 1;
        }
        Self { units, scale }
    }

    /// `self * other` rounded to `scale` places with `mode`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`], [`MoneyError::ScaleTooLarge`].
    pub fn mul_rounded(
        &self,
        other: Self,
        scale: u32,
        mode: RoundingMode,
    ) -> Result<Self, MoneyError> {
        let units = self
            .units
            .checked_mul(other.units)
            .ok_or_else(|| MoneyError::Overflow(format!("{self} * {other}")))?;
        scaled_quotient(units, 1, self.scale + other.scale, scale, mode)
    }

    /// `self / other` rounded to `scale` places with `mode`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::DivisionByZero`], [`MoneyError::Overflow`],
    /// [`MoneyError::ScaleTooLarge`].
    pub fn div_rounded(
        &self,
        other: Self,
        scale: u32,
        mode: RoundingMode,
    ) -> Result<Self, MoneyError> {
        if other.units == 0 {
            return Err(MoneyError::DivisionByZero);
        }
        // self / other = (a / 10^sa) / (b / 10^sb) = a * 10^sb / (b * 10^sa).
        let numerator = self
            .units
            .checked_mul(pow10(other.scale)?)
            .ok_or_else(|| MoneyError::Overflow(format!("{self} / {other}")))?;
        scaled_quotient(numerator, other.units, self.scale, scale, mode)
    }

    /// The value rounded to `scale` decimal places with `mode` (exact if it
    /// already has no more places).
    ///
    /// # Errors
    ///
    /// [`MoneyError::ScaleTooLarge`], [`MoneyError::Overflow`].
    pub fn round(&self, scale: u32, mode: RoundingMode) -> Result<Self, MoneyError> {
        scaled_quotient(self.units, 1, self.scale, scale, mode)
    }

    /// The multiple of `increment` nearest to the value under `mode`, e.g.
    /// truncation to whole 1,000 yen (国税通則法 art. 118(1)) with
    /// `increment = 1000` and [`RoundingMode::Down`].
    ///
    /// # Errors
    ///
    /// [`MoneyError::DivisionByZero`] for a zero increment,
    /// [`MoneyError::Overflow`].
    pub fn round_to_increment(
        &self,
        increment: Self,
        mode: RoundingMode,
    ) -> Result<Self, MoneyError> {
        let count = self.div_rounded(increment.abs(), 0, mode)?;
        count.checked_mul(increment.abs())
    }

    /// The absolute value (exact: no value has `i128::MIN` units).
    #[must_use]
    pub fn abs(&self) -> Self {
        Self {
            // Never saturates: `units != i128::MIN` is an invariant.
            units: self.units.saturating_abs(),
            scale: self.scale,
        }
    }

    /// `-self`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`] for `i128::MIN` units.
    pub fn checked_neg(&self) -> Result<Self, MoneyError> {
        let units = self
            .units
            .checked_neg()
            .ok_or_else(|| MoneyError::Overflow(format!("-{self}")))?;
        Ok(Self {
            units,
            scale: self.scale,
        })
    }
}

/// `numerator / denominator / 10^from_scale` as a decimal with `to_scale`
/// places, rounded with `mode`.
pub(crate) fn scaled_quotient(
    numerator: i128,
    denominator: i128,
    from_scale: u32,
    to_scale: u32,
    mode: RoundingMode,
) -> Result<Decimal, MoneyError> {
    if to_scale > MAX_SCALE {
        return Err(MoneyError::ScaleTooLarge(to_scale));
    }
    let overflow =
        || MoneyError::Overflow(format!("{numerator} / {denominator} at scale {to_scale}"));
    let (num, den) = if to_scale >= from_scale {
        let factor = pow10(to_scale - from_scale)?;
        (
            numerator.checked_mul(factor).ok_or_else(overflow)?,
            denominator,
        )
    } else {
        let factor = pow10(from_scale - to_scale)?;
        (
            numerator,
            denominator.checked_mul(factor).ok_or_else(overflow)?,
        )
    };
    let units = div_round(num, den, mode)?;
    checked(units, to_scale, || {
        format!("{numerator} / {denominator} at scale {to_scale}")
    })
}

/// `units / 10^scale`, or [`MoneyError::Overflow`] for `i128::MIN` units,
/// whose absolute value and negation do not exist.
fn checked(units: i128, scale: u32, what: impl FnOnce() -> String) -> Result<Decimal, MoneyError> {
    if units == i128::MIN {
        return Err(MoneyError::Overflow(what()));
    }
    Ok(Decimal { units, scale })
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Decimal {}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.aligned(other) {
            Ok((a, b, _)) => a.cmp(&b),
            // Rescaling one side overflowed: its magnitude exceeds
            // anything the other side (which fits at the larger scale)
            // can hold, so its sign decides.
            Err(_) => {
                if self.scale < other.scale {
                    if self.units < 0 {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    }
                } else if other.units < 0 {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
        }
    }
}

impl Hash for Decimal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let normalized = self.normalized();
        normalized.units.hash(state);
        normalized.scale.hash(state);
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = self.units.unsigned_abs().to_string();
        let sign = if self.units < 0 { "-" } else { "" };
        let scale = self.scale as usize;
        if scale == 0 {
            return write!(f, "{sign}{digits}");
        }
        let padded = if digits.len() <= scale {
            format!("{}{digits}", "0".repeat(scale + 1 - digits.len()))
        } else {
            digits
        };
        let (int_part, frac_part) = padded.split_at(padded.len() - scale);
        write!(f, "{sign}{int_part}.{frac_part}")
    }
}

impl FromStr for Decimal {
    type Err = MoneyError;

    /// Parses `[+-]digits[.digits]` (at least one digit, no exponent, no
    /// separators).
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || MoneyError::Parse(text.chars().take(64).collect());
        if text.len() > MAX_PARSE_LEN {
            return Err(error());
        }
        let (negative, body) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        let (int_part, frac_part) = match body.split_once('.') {
            Some((i, f)) => (i, f),
            None => (body, ""),
        };
        if int_part.is_empty() && frac_part.is_empty() {
            return Err(error());
        }
        if !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(error());
        }
        let scale = u32::try_from(frac_part.len()).map_err(|_| error())?;
        if scale > MAX_SCALE {
            return Err(MoneyError::ScaleTooLarge(scale));
        }
        let mut units: i128 = 0;
        for byte in int_part.bytes().chain(frac_part.bytes()) {
            units = units
                .checked_mul(10)
                .and_then(|u| u.checked_add(i128::from(byte - b'0')))
                .ok_or_else(|| MoneyError::Overflow(text.chars().take(64).collect()))?;
        }
        if negative {
            units = -units;
        }
        Ok(Self { units, scale })
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Decimal {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Decimal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}
