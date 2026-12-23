//! Exact arithmetic for legal amounts: decimals, rational shares, money
//! with explicit rounding.
//!
//! A legal amount is a decimal number and the law says how to round it.
//! Binary floating point cannot represent 0.1, so `f64` money drifts
//! (`0.1 + 0.2 != 0.3`) and its rounding is whatever the last operation
//! happened to produce. This module computes exactly and rounds only where
//! the caller says, with a [`RoundingMode`] named after the rule:
//!
//! * [`Decimal`]: a signed decimal number (`i128` units at a scale of up to
//!   [`MAX_SCALE`] decimal places). Addition, subtraction and
//!   multiplication are exact or fail with [`MoneyError::Overflow`];
//!   division and rescaling round with an explicit mode.
//! * [`Ratio`]: an exact fraction for shares (statutory shares of an
//!   estate, ownership shares, apportionment keys).
//! * [`Currency`] and [`Money`]: an amount in a currency with the ISO 4217
//!   minor unit, rounding to that unit, and allocation that splits an
//!   amount into parts summing exactly to it ([`Money::allocate`]).
//!
//! # Example: Regulation (EC) No 1103/97
//!
//! ```
//! use legalis_core::money::{Currency, Decimal, Money, RoundingMode};
//!
//! // Art. 4: conversion through the rate with six significant figures
//! // (1 EUR = 1.95583 DEM); art. 5: rounding to the nearest cent, half up.
//! let dem: Decimal = "100".parse()?;
//! let rate: Decimal = "1.95583".parse()?;
//! let eur = dem.div_rounded(rate, 2, RoundingMode::EURO_CONVERSION)?;
//! assert_eq!(eur.to_string(), "51.13");
//! let amount = Money::new(eur, Currency::EUR);
//! assert!(amount.is_in_minor_units());
//! # Ok::<(), legalis_core::money::MoneyError>(())
//! ```

mod currency;
mod decimal;
mod ratio;

#[cfg(test)]
mod tests;

pub use currency::{Currency, Money};
pub use decimal::{Decimal, MAX_SCALE};
pub use ratio::Ratio;

/// How a value is rounded to fewer decimal places.
///
/// The associated constants name the legal rules that prescribe a mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum RoundingMode {
    /// Toward zero (truncation, 切捨て).
    Down,
    /// Away from zero (切上げ).
    Up,
    /// Toward negative infinity.
    Floor,
    /// Toward positive infinity.
    Ceiling,
    /// To the nearest; ties away from zero (四捨五入 for positive values).
    HalfUp,
    /// To the nearest; ties toward zero.
    HalfDown,
    /// To the nearest; ties to the even neighbour (banker's rounding).
    HalfEven,
}

impl RoundingMode {
    /// Regulation (EC) No 1103/97 art. 5: amounts converted into or from
    /// euro are rounded to the nearest cent; a result exactly half-way is
    /// rounded up.
    pub const EURO_CONVERSION: Self = Self::HalfUp;

    /// Japan, Act on the Unit of Currency and the Issuance of Coins (通貨の
    /// 単位及び貨幣の発行等に関する法律) art. 3(1): in a cash payment, a
    /// fraction below 50 sen is dropped and a fraction of 50 sen or more
    /// counts as one yen.
    pub const JP_CASH_PAYMENT: Self = Self::HalfUp;

    /// Japan, Act on the Calculation of Fractions of Amounts of Claims and
    /// Obligations of the State (国等の債権債務等の金額の端数計算に関する法律)
    /// art. 2(1): a fraction of less than one yen is dropped. Also the
    /// truncation of the Act on General Rules for National Taxes (国税通則法)
    /// arts. 118(1) (tax base, below 1,000 yen) and 119(1) (tax amount,
    /// below 100 yen); use [`Decimal::round_to_increment`] for those.
    pub const JP_NATIONAL_CLAIMS: Self = Self::Down;

    /// IEEE 754-2019 roundTiesToEven, the default rounding of binary and
    /// decimal floating point.
    pub const IEEE_754_DEFAULT: Self = Self::HalfEven;
}

/// Why an exact computation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MoneyError {
    /// The result does not fit (more than about 38 significant digits).
    #[error("arithmetic overflow: {0}")]
    Overflow(String),
    /// The exact result has more decimal places than allowed.
    #[error("inexact: {0}")]
    Inexact(String),
    /// Division by zero.
    #[error("division by zero")]
    DivisionByZero,
    /// A scale above [`MAX_SCALE`] was requested.
    #[error("scale {0} exceeds the maximum of {max}", max = MAX_SCALE)]
    ScaleTooLarge(u32),
    /// A string is not a decimal number or a ratio.
    #[error("cannot parse {0:?}")]
    Parse(String),
    /// A value is not finite (NaN or infinite `f64`).
    #[error("not a finite number: {0}")]
    NotFinite(String),
    /// An operation combined amounts in different currencies.
    #[error("currency mismatch: {left} and {right}")]
    CurrencyMismatch {
        /// Currency code of the left operand.
        left: String,
        /// Currency code of the right operand.
        right: String,
    },
    /// A currency code is not three upper-case ASCII letters, or its minor
    /// unit is out of range.
    #[error("invalid currency: {0}")]
    InvalidCurrency(String),
    /// An amount that must be in whole minor units is not.
    #[error("{amount} is not a whole number of minor units of {currency}")]
    NotInMinorUnits {
        /// The amount.
        amount: String,
        /// The currency code.
        currency: String,
    },
    /// Allocation weights are empty, all zero, or negative.
    #[error("invalid allocation weights: {0}")]
    InvalidWeights(String),
}

/// `num / den` rounded to an integer with `mode`.
pub(crate) fn div_round(num: i128, den: i128, mode: RoundingMode) -> Result<i128, MoneyError> {
    if den == 0 {
        return Err(MoneyError::DivisionByZero);
    }
    let overflow = || MoneyError::Overflow(format!("{num} / {den}"));
    let quotient = num.checked_div(den).ok_or_else(overflow)?;
    let remainder = num.checked_rem(den).ok_or_else(overflow)?;
    if remainder == 0 {
        return Ok(quotient);
    }
    let negative = (num < 0) != (den < 0);
    let away = if negative {
        quotient.checked_sub(1)
    } else {
        quotient.checked_add(1)
    }
    .ok_or_else(overflow)?;
    // |remainder| < |den| <= 2^127, so twice it fits in u128.
    let twice = remainder
        .unsigned_abs()
        .checked_mul(2)
        .ok_or_else(overflow)?;
    let half = twice.cmp(&den.unsigned_abs());
    use std::cmp::Ordering::{Equal, Greater};
    Ok(match mode {
        RoundingMode::Down => quotient,
        RoundingMode::Up => away,
        RoundingMode::Floor => {
            if negative {
                away
            } else {
                quotient
            }
        }
        RoundingMode::Ceiling => {
            if negative {
                quotient
            } else {
                away
            }
        }
        RoundingMode::HalfUp => {
            if half == Greater || half == Equal {
                away
            } else {
                quotient
            }
        }
        RoundingMode::HalfDown => {
            if half == Greater {
                away
            } else {
                quotient
            }
        }
        RoundingMode::HalfEven => match half {
            Greater => away,
            Equal if quotient % 2 != 0 => away,
            _ => quotient,
        },
    })
}

/// `10^exp` as `i128`.
pub(crate) fn pow10(exp: u32) -> Result<i128, MoneyError> {
    10i128
        .checked_pow(exp)
        .ok_or_else(|| MoneyError::Overflow(format!("10^{exp}")))
}
