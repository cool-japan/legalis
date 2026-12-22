//! Exact privacy parameters: ε, δ and ρ as integer multiples of a fixed
//! grid.
//!
//! A parameter is stored as an integer count of units: ε and ρ in units of
//! 10⁻¹⁸ ([`EPSILON_SCALE`]), δ in units of 10⁻³⁶ ([`DELTA_SCALE`]). The
//! value on the grid *is* the parameter: a mechanism calibrates its noise
//! from exactly that value and the accountant charges exactly that value,
//! so `0.1` charged ten times is exactly `1`. A double is converted
//! through its shortest round-trip decimal text (`0.1_f64` becomes exactly
//! one tenth, although the double itself is 0.1000000000000000055…), then
//! rounded half to even to the grid; the converted value is what is used.

use std::fmt;
use std::str::FromStr;

use num_bigint::BigUint;

use crate::error::{CryptoError, Result};

/// Units per 1 of ε and ρ (10¹⁸).
pub const EPSILON_SCALE: u128 = 1_000_000_000_000_000_000;
/// Units per 1 of δ (10³⁶).
pub const DELTA_SCALE: u128 = EPSILON_SCALE * EPSILON_SCALE;
/// Largest ε or ρ accepted anywhere (10⁶); larger values protect nothing.
pub const MAX_EPSILON: u128 = 1_000_000;

const EPSILON_DIGITS: usize = 18;
const DELTA_DIGITS: usize = 36;

/// Rounding direction of a conversion to the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rounding {
    /// Round half to even (conversions of caller-given values).
    Nearest,
    /// Toward zero (quantities that must not be overestimated).
    Down,
    /// Away from zero (quantities that must not be underestimated).
    Up,
}

/// Exact conversion of a finite, non-negative double to a count of units
/// of `scale`, with the given rounding.
pub(crate) fn f64_to_units(
    what: &'static str,
    value: f64,
    scale: u128,
    rounding: Rounding,
) -> Result<u128> {
    if !value.is_finite() || value < 0.0 {
        return Err(CryptoError::malformed(
            what,
            "must be a finite, non-negative number",
        ));
    }
    if value == 0.0 {
        return Ok(0);
    }
    // value = mantissa · 2^exponent exactly.
    let bits = value.to_bits();
    let raw_exponent =
        i32::try_from((bits >> 52) & 0x7ff).map_err(|_| CryptoError::Internal { context: what })?;
    let fraction = bits & ((1u64 << 52) - 1);
    let (mantissa, exponent) = if raw_exponent == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1u64 << 52), raw_exponent - 1075)
    };
    let numerator = BigUint::from(mantissa) * BigUint::from(scale);
    let units = if exponent >= 0 {
        let shift = usize::try_from(exponent).map_err(|_| CryptoError::limit(what))?;
        if shift > 256 {
            return Err(CryptoError::limit(what));
        }
        numerator << shift
    } else {
        let shift = usize::try_from(-exponent).map_err(|_| CryptoError::limit(what))?;
        let quotient = &numerator >> shift;
        let remainder = &numerator - (&quotient << shift);
        let half = BigUint::from(1u8) << (shift - 1);
        let round_up = match rounding {
            Rounding::Down => false,
            Rounding::Up => remainder != BigUint::ZERO,
            Rounding::Nearest => remainder > half || (remainder == half && quotient.bit(0)),
        };
        if round_up { quotient + 1u8 } else { quotient }
    };
    u128::try_from(&units).map_err(|_| CryptoError::limit(what))
}

/// The value of `units / scale` as a double (correctly rounded up to the
/// two roundings of the division; used only for the irrational bounds of
/// the accountant, which inflate the result).
pub(crate) fn units_to_f64(units: u128, scale: u128) -> f64 {
    let whole = units / scale;
    let rest = units % scale;
    #[allow(clippy::cast_precision_loss)]
    let out = whole as f64 + rest as f64 / scale as f64;
    out
}

/// The shortest decimal text that reads back as `value`, on the grid of
/// `digits` fractional digits (rounded half to even if longer).
fn f64_via_decimal(what: &'static str, value: f64, digits: usize) -> Result<u128> {
    if !value.is_finite() || value < 0.0 {
        return Err(CryptoError::malformed(
            what,
            "must be a finite, non-negative number",
        ));
    }
    // `Display` for f64 prints the shortest round-trip decimal, never in
    // exponent notation.
    let text = format!("{value}");
    let (int_part, frac) = text.split_once('.').unwrap_or((&text, ""));
    if int_part.len() > 7 {
        return Err(CryptoError::limit(what));
    }
    let (kept, dropped) = frac.split_at(frac.len().min(digits));
    let mut units = parse_decimal(
        what,
        &if kept.is_empty() {
            int_part.to_owned()
        } else {
            format!("{int_part}.{kept}")
        },
        digits,
    )?;
    // Half to even on the dropped digits.
    let first = dropped.bytes().next().unwrap_or(b'0');
    let rest_nonzero = dropped.bytes().skip(1).any(|b| b != b'0');
    if first > b'5' || (first == b'5' && (rest_nonzero || units % 2 == 1)) {
        units = units
            .checked_add(1)
            .ok_or_else(|| CryptoError::limit(what))?;
    }
    Ok(units)
}

fn parse_decimal(what: &'static str, text: &str, digits: usize) -> Result<u128> {
    let (int_part, frac_part) = match text.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (text, None),
    };
    let valid_int = !int_part.is_empty()
        && int_part.bytes().all(|b| b.is_ascii_digit())
        && (int_part == "0" || !int_part.starts_with('0'));
    if !valid_int {
        return Err(CryptoError::malformed(
            what,
            "expected a plain decimal such as 0.5 (no sign, exponent or leading zeros)",
        ));
    }
    let frac = frac_part.unwrap_or("");
    if frac_part.is_some() && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit())) {
        return Err(CryptoError::malformed(what, "bad fractional part"));
    }
    if frac.len() > digits {
        return Err(CryptoError::malformed(
            what,
            format!("at most {digits} fractional digits are representable"),
        ));
    }
    if int_part.len() > 7 {
        return Err(CryptoError::limit(what));
    }
    let scale = 10u128.pow(u32::try_from(digits).map_err(|_| CryptoError::limit(what))?);
    let int_value: u128 = int_part
        .parse()
        .map_err(|_| CryptoError::malformed(what, "bad integer part"))?;
    let mut frac_value: u128 = 0;
    for b in frac
        .bytes()
        .chain(std::iter::repeat_n(b'0', digits - frac.len()))
    {
        frac_value = frac_value * 10 + u128::from(b - b'0');
    }
    int_value
        .checked_mul(scale)
        .and_then(|v| v.checked_add(frac_value))
        .ok_or_else(|| CryptoError::limit(what))
}

fn format_decimal(f: &mut fmt::Formatter<'_>, units: u128, digits: usize) -> fmt::Result {
    let scale = 10u128.pow(u32::try_from(digits).map_err(|_| fmt::Error)?);
    let whole = units / scale;
    let rest = units % scale;
    if rest == 0 {
        write!(f, "{whole}")
    } else {
        let frac = format!("{rest:0digits$}");
        write!(f, "{whole}.{}", frac.trim_end_matches('0'))
    }
}

macro_rules! parameter {
    ($name:ident, $what:literal, $symbol:literal, $scale:expr, $digits:expr, $max_units:expr, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u128);

        impl $name {
            /// Zero (only meaningful as an amount left in a budget).
            pub const ZERO: Self = Self(0);

            /// The parameter of `units` grid units.
            ///
            /// # Errors
            ///
            /// [`CryptoError::LimitExceeded`] above the largest accepted value.
            pub fn from_units(units: u128) -> Result<Self> {
                if units > $max_units {
                    return Err(CryptoError::limit(concat!($what, " too large")));
                }
                Ok(Self(units))
            }

            /// The value of the double's shortest round-trip decimal text
            /// (so `0.1` is exactly one tenth), rounded half to even to the
            /// grid. NaN, infinities and negative values are refused.
            ///
            /// # Errors
            ///
            /// [`CryptoError::Malformed`] for a value that is not finite or
            /// negative; [`CryptoError::LimitExceeded`] above the largest
            /// accepted value.
            pub fn from_f64(value: f64) -> Result<Self> {
                Self::from_units(f64_via_decimal($what, value, $digits)?)
            }

            /// Parses a plain decimal (`"0.5"`, `"2"`, `"0.000001"`), exactly.
            ///
            /// # Errors
            ///
            /// [`CryptoError::Malformed`] for anything else, including more
            /// fractional digits than the grid holds.
            pub fn parse(text: &str) -> Result<Self> {
                Self::from_units(parse_decimal($what, text, $digits)?)
            }

            /// The count of grid units.
            #[must_use]
            pub const fn units(self) -> u128 {
                self.0
            }

            /// Whether the value is zero.
            #[must_use]
            pub const fn is_zero(self) -> bool {
                self.0 == 0
            }

            /// An approximation as a double, for display and plotting only.
            #[must_use]
            pub fn to_f64(self) -> f64 {
                units_to_f64(self.0, $scale)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                format_decimal(f, self.0, $digits)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($symbol, "={}"), self)
            }
        }

        impl FromStr for $name {
            type Err = CryptoError;

            fn from_str(s: &str) -> Result<Self> {
                Self::parse(s)
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
                Self::parse(&text).map_err(serde::de::Error::custom)
            }
        }
    };
}

parameter!(
    Epsilon,
    "epsilon",
    "ε",
    EPSILON_SCALE,
    EPSILON_DIGITS,
    MAX_EPSILON * EPSILON_SCALE,
    "A pure differential-privacy parameter ε (a multiple of 10⁻¹⁸, at most 10⁶).\n\n```\nuse legalis_crypto::dp::Epsilon;\nlet e = Epsilon::parse(\"0.1\")?;\nassert_eq!(e.to_string(), \"0.1\");\nassert_eq!(Epsilon::from_f64(0.1)?, e); // rounded to the grid\n# Ok::<(), legalis_crypto::CryptoError>(())\n```"
);
parameter!(
    Delta,
    "delta",
    "δ",
    DELTA_SCALE,
    DELTA_DIGITS,
    DELTA_SCALE - 1,
    "The failure probability δ of approximate differential privacy (a multiple of 10⁻³⁶, below 1).\n\n```\nuse legalis_crypto::dp::Delta;\nassert_eq!(Delta::parse(\"0.000001\")?.to_string(), \"0.000001\");\nassert!(Delta::parse(\"1\").is_err());\n# Ok::<(), legalis_crypto::CryptoError>(())\n```"
);
parameter!(
    Rho,
    "rho",
    "ρ",
    EPSILON_SCALE,
    EPSILON_DIGITS,
    MAX_EPSILON * EPSILON_SCALE,
    "A zero-concentrated differential-privacy parameter ρ (Bun and Steinke 2016; a multiple of 10⁻¹⁸, at most 10⁶).\n\n```\nuse legalis_crypto::dp::Rho;\nassert_eq!(Rho::parse(\"0.125\")?.units(), 125_000_000_000_000_000);\n# Ok::<(), legalis_crypto::CryptoError>(())\n```"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_round_trip_and_strictness() {
        let e = Epsilon::parse("1.25").unwrap();
        assert_eq!(e.units(), 1_250_000_000_000_000_000);
        assert_eq!(e.to_string(), "1.25");
        assert_eq!(Epsilon::parse("3").unwrap().to_string(), "3");
        assert_eq!(Epsilon::parse("0.50").unwrap().to_string(), "0.5");
        for bad in [
            "",
            ".5",
            "5.",
            "-1",
            "+1",
            "1e3",
            "01",
            "0.1234567890123456789",
            " 1",
            "NaN",
        ] {
            assert!(Epsilon::parse(bad).is_err(), "{bad}");
        }
        assert!(Epsilon::parse("1000001").is_err());
        assert!(Delta::parse("1").is_err());
        assert_eq!(
            Delta::parse("0.000000000000000000000000000000000001")
                .unwrap()
                .units(),
            1
        );
    }

    #[test]
    fn doubles_round_to_the_nearest_grid_point() {
        assert_eq!(
            Epsilon::from_f64(0.1).unwrap(),
            Epsilon::parse("0.1").unwrap()
        );
        assert_eq!(Epsilon::from_f64(1.0).unwrap().units(), EPSILON_SCALE);
        assert_eq!(
            Delta::from_f64(1e-6).unwrap(),
            Delta::parse("0.000001").unwrap()
        );
        assert_eq!(
            Epsilon::from_f64(1.0 / 3.0).unwrap().units(),
            333_333_333_333_333_300
        );
        assert_eq!(
            Epsilon::from_f64(2.0 / 3.0).unwrap().units(),
            666_666_666_666_666_600
        );
        assert_eq!(Epsilon::from_f64(1e-19).unwrap().units(), 0);
        assert_eq!(Epsilon::from_f64(5e-19).unwrap().units(), 0); // tie to even
        assert_eq!(Epsilon::from_f64(1.5e-18).unwrap().units(), 2); // tie to even
        assert_eq!(Epsilon::from_f64(12.0).unwrap().units(), 12 * EPSILON_SCALE);
        assert!(Epsilon::from_f64(f64::NAN).is_err());
        assert!(Epsilon::from_f64(f64::INFINITY).is_err());
        assert!(Epsilon::from_f64(-0.5).is_err());
        assert!(Epsilon::from_f64(2e6).unwrap_err().is_limit_exceeded());
        // Directed rounding of a subnormal and of 1/3.
        assert_eq!(
            f64_to_units("x", 5e-324, EPSILON_SCALE, Rounding::Up).unwrap(),
            1
        );
        assert_eq!(
            f64_to_units("x", 5e-324, EPSILON_SCALE, Rounding::Down).unwrap(),
            0
        );
        let third = 1.0 / 3.0;
        let down = f64_to_units("x", third, EPSILON_SCALE, Rounding::Down).unwrap();
        let up = f64_to_units("x", third, EPSILON_SCALE, Rounding::Up).unwrap();
        assert_eq!(down, 333_333_333_333_333_314);
        assert_eq!(up, down + 1);
    }

    #[test]
    fn serde_uses_the_decimal_text() {
        let e = Epsilon::parse("0.75").unwrap();
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(json, "\"0.75\"");
        assert_eq!(serde_json::from_str::<Epsilon>(&json).unwrap(), e);
        assert!(serde_json::from_str::<Epsilon>("\"-1\"").is_err());
        assert_eq!(format!("{e:?}"), "ε=0.75");
    }
}
