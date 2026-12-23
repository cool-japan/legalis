//! Exact fractions for shares.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use super::decimal::scaled_quotient;
use super::{Decimal, MoneyError, RoundingMode};

/// An exact fraction `numerator / denominator`, kept in lowest terms with a
/// positive denominator.
///
/// ```
/// use legalis_core::money::Ratio;
///
/// // Japanese Civil Code art. 900(1): spouse 1/2, children share 1/2.
/// let spouse = Ratio::new(1, 2)?;
/// let child = Ratio::new(1, 2)?.checked_div(Ratio::from_int(3))?;
/// assert_eq!(child, Ratio::new(1, 6)?);
/// let total = spouse.checked_add(child)?.checked_add(child)?.checked_add(child)?;
/// assert_eq!(total, Ratio::ONE);
/// # Ok::<(), legalis_core::money::MoneyError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ratio {
    numerator: i128,
    denominator: i128,
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.saturating_abs();
    b = b.saturating_abs();
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

impl Ratio {
    /// Zero.
    pub const ZERO: Self = Self {
        numerator: 0,
        denominator: 1,
    };

    /// One.
    pub const ONE: Self = Self {
        numerator: 1,
        denominator: 1,
    };

    /// `numerator / denominator` in lowest terms.
    ///
    /// # Errors
    ///
    /// [`MoneyError::DivisionByZero`] for a zero denominator,
    /// [`MoneyError::Overflow`] for `i128::MIN` operands.
    pub fn new(numerator: i128, denominator: i128) -> Result<Self, MoneyError> {
        if denominator == 0 {
            return Err(MoneyError::DivisionByZero);
        }
        if numerator == i128::MIN || denominator == i128::MIN {
            return Err(MoneyError::Overflow(format!("{numerator}/{denominator}")));
        }
        let divisor = gcd(numerator, denominator).max(1);
        let sign = if denominator < 0 { -1 } else { 1 };
        Ok(Self {
            numerator: sign * numerator / divisor,
            denominator: sign * denominator / divisor,
        })
    }

    /// The integer `value`.
    #[must_use]
    pub fn from_int(value: i64) -> Self {
        Self {
            numerator: i128::from(value),
            denominator: 1,
        }
    }

    /// The exact value of a decimal.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`].
    pub fn from_decimal(value: Decimal) -> Result<Self, MoneyError> {
        Self::new(value.units(), super::pow10(value.scale())?)
    }

    /// The numerator (in lowest terms; carries the sign).
    #[must_use]
    pub fn numerator(&self) -> i128 {
        self.numerator
    }

    /// The denominator (in lowest terms; positive).
    #[must_use]
    pub fn denominator(&self) -> i128 {
        self.denominator
    }

    /// Whether the value is zero.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.numerator == 0
    }

    fn overflow(&self, op: &str, other: &Self) -> MoneyError {
        MoneyError::Overflow(format!("{self} {op} {other}"))
    }

    /// `self + other`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`].
    pub fn checked_add(&self, other: Self) -> Result<Self, MoneyError> {
        let divisor = gcd(self.denominator, other.denominator).max(1);
        let left = other.denominator / divisor;
        let right = self.denominator / divisor;
        let numerator = self
            .numerator
            .checked_mul(left)
            .and_then(|a| {
                other
                    .numerator
                    .checked_mul(right)
                    .and_then(|b| a.checked_add(b))
            })
            .ok_or_else(|| self.overflow("+", &other))?;
        let denominator = self
            .denominator
            .checked_mul(left)
            .ok_or_else(|| self.overflow("+", &other))?;
        Self::new(numerator, denominator)
    }

    /// `self - other`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`].
    pub fn checked_sub(&self, other: Self) -> Result<Self, MoneyError> {
        let negated = Self {
            numerator: other
                .numerator
                .checked_neg()
                .ok_or_else(|| self.overflow("-", &other))?,
            denominator: other.denominator,
        };
        self.checked_add(negated)
    }

    /// `self * other`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`].
    pub fn checked_mul(&self, other: Self) -> Result<Self, MoneyError> {
        let a = gcd(self.numerator, other.denominator).max(1);
        let b = gcd(other.numerator, self.denominator).max(1);
        let numerator = (self.numerator / a)
            .checked_mul(other.numerator / b)
            .ok_or_else(|| self.overflow("*", &other))?;
        let denominator = (self.denominator / b)
            .checked_mul(other.denominator / a)
            .ok_or_else(|| self.overflow("*", &other))?;
        Self::new(numerator, denominator)
    }

    /// `self / other`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::DivisionByZero`], [`MoneyError::Overflow`].
    pub fn checked_div(&self, other: Self) -> Result<Self, MoneyError> {
        if other.numerator == 0 {
            return Err(MoneyError::DivisionByZero);
        }
        let inverse = Self::new(other.denominator, other.numerator)?;
        self.checked_mul(inverse)
    }

    /// `value * self`, rounded to `scale` places with `mode`: the share of
    /// an amount.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`], [`MoneyError::ScaleTooLarge`].
    pub fn of(
        &self,
        value: Decimal,
        scale: u32,
        mode: RoundingMode,
    ) -> Result<Decimal, MoneyError> {
        let numerator = value
            .units()
            .checked_mul(self.numerator)
            .ok_or_else(|| MoneyError::Overflow(format!("{value} * {self}")))?;
        scaled_quotient(numerator, self.denominator, value.scale(), scale, mode)
    }

    /// The value as a decimal with `scale` places, rounded with `mode`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`], [`MoneyError::ScaleTooLarge`].
    pub fn to_decimal(&self, scale: u32, mode: RoundingMode) -> Result<Decimal, MoneyError> {
        scaled_quotient(self.numerator, self.denominator, 0, scale, mode)
    }

    /// The sum of `shares`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`].
    pub fn sum(shares: &[Self]) -> Result<Self, MoneyError> {
        shares
            .iter()
            .try_fold(Self::ZERO, |total, share| total.checked_add(*share))
    }
}

/// Compares `a/b` with `c/d` for positive `b`, `d` without overflow, by
/// comparing continued-fraction expansions.
fn compare_fractions(a: i128, b: i128, c: i128, d: i128) -> Ordering {
    let (mut a, mut b, mut c, mut d) = (a, b, c, d);
    let mut flipped = false;
    loop {
        let (q1, r1) = (a.div_euclid(b), a.rem_euclid(b));
        let (q2, r2) = (c.div_euclid(d), c.rem_euclid(d));
        if q1 != q2 {
            let order = q1.cmp(&q2);
            return if flipped { order.reverse() } else { order };
        }
        let order = match (r1 == 0, r2 == 0) {
            (true, true) => return Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => {
                // a/b = q + r1/b, compare r1/b with r2/d, i.e. d/r2 with b/r1.
                (a, b, c, d) = (b, r1, d, r2);
                flipped = !flipped;
                continue;
            }
        };
        return if flipped { order.reverse() } else { order };
    }
}

impl PartialOrd for Ratio {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Ratio {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_fractions(
            self.numerator,
            self.denominator,
            other.numerator,
            other.denominator,
        )
    }
}

impl fmt::Display for Ratio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.numerator, self.denominator)
    }
}

impl FromStr for Ratio {
    type Err = MoneyError;

    /// Parses `n/d` or an integer `n`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || MoneyError::Parse(text.chars().take(64).collect());
        if text.len() > 96 {
            return Err(error());
        }
        let (num, den) = text.split_once('/').unwrap_or((text, "1"));
        let num: i128 = num.trim().parse().map_err(|_| error())?;
        let den: i128 = den.trim().parse().map_err(|_| error())?;
        Self::new(num, den)
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Ratio {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Ratio {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}
