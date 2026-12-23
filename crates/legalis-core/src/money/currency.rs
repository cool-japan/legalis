//! Currencies with their minor units, and amounts of money.

use std::fmt;

use super::{Decimal, MoneyError, Ratio, RoundingMode};

/// A currency: an ISO 4217 alphabetic code and the number of decimal places
/// of its minor unit (the ISO 4217 "minor unit" column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Currency {
    code: [u8; 3],
    minor_unit: u32,
}

/// Highest minor unit accepted (ISO 4217 lists none above 4).
const MAX_MINOR_UNIT: u32 = 4;

impl Currency {
    /// Japanese yen (ISO 4217 minor unit 0).
    pub const JPY: Self = Self::known(*b"JPY", 0);
    /// Korean won (0).
    pub const KRW: Self = Self::known(*b"KRW", 0);
    /// Euro (2).
    pub const EUR: Self = Self::known(*b"EUR", 2);
    /// US dollar (2).
    pub const USD: Self = Self::known(*b"USD", 2);
    /// Pound sterling (2).
    pub const GBP: Self = Self::known(*b"GBP", 2);
    /// Swiss franc (2).
    pub const CHF: Self = Self::known(*b"CHF", 2);
    /// Yuan renminbi (2).
    pub const CNY: Self = Self::known(*b"CNY", 2);
    /// Singapore dollar (2).
    pub const SGD: Self = Self::known(*b"SGD", 2);
    /// Indian rupee (2).
    pub const INR: Self = Self::known(*b"INR", 2);
    /// Bahraini dinar (3).
    pub const BHD: Self = Self::known(*b"BHD", 3);
    /// Kuwaiti dinar (3).
    pub const KWD: Self = Self::known(*b"KWD", 3);

    const fn known(code: [u8; 3], minor_unit: u32) -> Self {
        Self { code, minor_unit }
    }

    /// A currency with alphabetic `code` (three upper-case ASCII letters)
    /// and `minor_unit` decimal places (0 to 4).
    ///
    /// # Errors
    ///
    /// [`MoneyError::InvalidCurrency`].
    pub fn new(code: &str, minor_unit: u32) -> Result<Self, MoneyError> {
        let bytes: [u8; 3] = code
            .as_bytes()
            .try_into()
            .map_err(|_| MoneyError::InvalidCurrency(code.chars().take(16).collect()))?;
        if !bytes.iter().all(u8::is_ascii_uppercase) {
            return Err(MoneyError::InvalidCurrency(code.to_string()));
        }
        if minor_unit > MAX_MINOR_UNIT {
            return Err(MoneyError::InvalidCurrency(format!(
                "{code} with minor unit {minor_unit}"
            )));
        }
        Ok(Self {
            code: bytes,
            minor_unit,
        })
    }

    /// The alphabetic code.
    #[must_use]
    pub fn code(&self) -> &str {
        // Construction admits ASCII upper-case letters only.
        std::str::from_utf8(&self.code).unwrap_or("???")
    }

    /// Decimal places of the minor unit.
    #[must_use]
    pub fn minor_unit(&self) -> u32 {
        self.minor_unit
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// An amount of money in a currency.
///
/// Arithmetic is exact; [`Money::round_to_minor_unit`] rounds where a rule
/// says so. Amounts in different currencies never combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Money {
    amount: Decimal,
    currency: Currency,
}

impl Money {
    /// `amount` of `currency`.
    #[must_use]
    pub fn new(amount: Decimal, currency: Currency) -> Self {
        Self { amount, currency }
    }

    /// `minor_units` of the minor unit of `currency` (e.g. cents).
    ///
    /// # Errors
    ///
    /// [`MoneyError::ScaleTooLarge`] from the scale check of
    /// [`Decimal::new`]; minor units of [`Currency`] are at most 4, so it
    /// does not occur.
    pub fn from_minor_units(minor_units: i128, currency: Currency) -> Result<Self, MoneyError> {
        Ok(Self {
            amount: Decimal::new(minor_units, currency.minor_unit)?,
            currency,
        })
    }

    /// The amount.
    #[must_use]
    pub fn amount(&self) -> Decimal {
        self.amount
    }

    /// The currency.
    #[must_use]
    pub fn currency(&self) -> Currency {
        self.currency
    }

    fn same_currency(&self, other: &Self) -> Result<(), MoneyError> {
        if self.currency == other.currency {
            Ok(())
        } else {
            Err(MoneyError::CurrencyMismatch {
                left: self.currency.to_string(),
                right: other.currency.to_string(),
            })
        }
    }

    /// `self + other` (same currency).
    ///
    /// # Errors
    ///
    /// [`MoneyError::CurrencyMismatch`], [`MoneyError::Overflow`].
    pub fn checked_add(&self, other: Self) -> Result<Self, MoneyError> {
        self.same_currency(&other)?;
        Ok(Self::new(
            self.amount.checked_add(other.amount)?,
            self.currency,
        ))
    }

    /// `self - other` (same currency).
    ///
    /// # Errors
    ///
    /// [`MoneyError::CurrencyMismatch`], [`MoneyError::Overflow`].
    pub fn checked_sub(&self, other: Self) -> Result<Self, MoneyError> {
        self.same_currency(&other)?;
        Ok(Self::new(
            self.amount.checked_sub(other.amount)?,
            self.currency,
        ))
    }

    /// The amount multiplied by `factor` (a rate, a quantity), exactly.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`], [`MoneyError::ScaleTooLarge`].
    pub fn checked_mul(&self, factor: Decimal) -> Result<Self, MoneyError> {
        Ok(Self::new(self.amount.checked_mul(factor)?, self.currency))
    }

    /// The amount rounded to the currency's minor unit with `mode`.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`].
    pub fn round_to_minor_unit(&self, mode: RoundingMode) -> Result<Self, MoneyError> {
        Ok(Self::new(
            self.amount.round(self.currency.minor_unit, mode)?,
            self.currency,
        ))
    }

    /// Whether the amount is a whole number of minor units.
    #[must_use]
    pub fn is_in_minor_units(&self) -> bool {
        self.amount.rescale(self.currency.minor_unit).is_ok()
    }

    /// The amount in minor units.
    ///
    /// # Errors
    ///
    /// [`MoneyError::NotInMinorUnits`] if the amount has finer digits.
    pub fn minor_units(&self) -> Result<i128, MoneyError> {
        self.amount
            .rescale(self.currency.minor_unit)
            .map(|value| value.units())
            .map_err(|_| MoneyError::NotInMinorUnits {
                amount: self.amount.to_string(),
                currency: self.currency.to_string(),
            })
    }

    /// Splits the amount into parts proportional to `weights` that sum
    /// exactly to it, by the largest-remainder (Hamilton) method: each part
    /// gets the proportional amount rounded down to the minor unit, and the
    /// minor units left over go one each to the parts with the largest
    /// remainders (the earlier part on a tie). A negative amount is split
    /// as its absolute value and negated.
    ///
    /// # Errors
    ///
    /// [`MoneyError::NotInMinorUnits`] if the amount is not a whole number
    /// of minor units (round it first), [`MoneyError::InvalidWeights`] for
    /// no weights or all zero, [`MoneyError::Overflow`].
    pub fn allocate(&self, weights: &[u64]) -> Result<Vec<Self>, MoneyError> {
        let total = self.minor_units()?;
        let weight_sum: i128 = weights.iter().map(|w| i128::from(*w)).sum();
        if weights.is_empty() || weight_sum == 0 {
            return Err(MoneyError::InvalidWeights(
                "no weight is positive".to_string(),
            ));
        }
        let negative = total < 0;
        let magnitude = total
            .checked_abs()
            .ok_or_else(|| MoneyError::Overflow(format!("|{total}|")))?;
        let mut parts = Vec::with_capacity(weights.len());
        let mut remainders = Vec::with_capacity(weights.len());
        let mut allocated: i128 = 0;
        for (index, weight) in weights.iter().enumerate() {
            let product = magnitude
                .checked_mul(i128::from(*weight))
                .ok_or_else(|| MoneyError::Overflow(format!("{magnitude} * {weight}")))?;
            let base = product / weight_sum;
            parts.push(base);
            remainders.push((product % weight_sum, index));
            allocated += base;
        }
        let leftover = magnitude - allocated;
        // Largest remainder first; ties to the earlier index.
        remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        for (_, index) in remainders
            .iter()
            .take(usize::try_from(leftover).unwrap_or(0))
        {
            if let Some(part) = parts.get_mut(*index) {
                *part += 1;
            }
        }
        parts
            .into_iter()
            .map(|units| {
                Self::from_minor_units(if negative { -units } else { units }, self.currency)
            })
            .collect()
    }

    /// Splits the amount by exact `shares` (which need not sum to one) with
    /// [`Money::allocate`]'s largest-remainder method.
    ///
    /// # Errors
    ///
    /// As for [`Money::allocate`]; [`MoneyError::InvalidWeights`] for a
    /// negative share.
    pub fn allocate_by_shares(&self, shares: &[Ratio]) -> Result<Vec<Self>, MoneyError> {
        if shares.iter().any(|share| share.numerator() < 0) {
            return Err(MoneyError::InvalidWeights("negative share".to_string()));
        }
        // Common denominator: the least common multiple of the denominators.
        let mut lcm: i128 = 1;
        for share in shares {
            let d = share.denominator();
            let g = gcd_i128(lcm, d);
            lcm = (lcm / g)
                .checked_mul(d)
                .ok_or_else(|| MoneyError::Overflow("common denominator of shares".to_string()))?;
        }
        let weights = shares
            .iter()
            .map(|share| {
                share
                    .numerator()
                    .checked_mul(lcm / share.denominator())
                    .and_then(|w| u64::try_from(w).ok())
                    .ok_or_else(|| MoneyError::Overflow(format!("weight of share {share}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.allocate(&weights)
    }
}

fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.abs().max(1)
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.amount, self.currency)
    }
}

#[cfg(feature = "serde")]
mod serde_impl {
    use super::{Currency, Decimal, Money};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CurrencyRepr {
        code: String,
        minor_unit: u32,
    }

    impl Serialize for Currency {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            CurrencyRepr {
                code: self.code().to_string(),
                minor_unit: self.minor_unit(),
            }
            .serialize(serializer)
        }
    }

    impl<'de> Deserialize<'de> for Currency {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let repr = CurrencyRepr::deserialize(deserializer)?;
            Currency::new(&repr.code, repr.minor_unit).map_err(serde::de::Error::custom)
        }
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct MoneyRepr {
        amount: Decimal,
        currency: Currency,
    }

    impl Serialize for Money {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            MoneyRepr {
                amount: self.amount(),
                currency: self.currency(),
            }
            .serialize(serializer)
        }
    }

    impl<'de> Deserialize<'de> for Money {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let repr = MoneyRepr::deserialize(deserializer)?;
            Ok(Money::new(repr.amount, repr.currency))
        }
    }
}
