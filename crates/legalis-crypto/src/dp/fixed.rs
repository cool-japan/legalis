//! Fixed-point resolution: the only way real-valued data enters the
//! mechanisms of [`crate::dp`].

use super::param::{Rounding, f64_to_units};
use crate::error::{CryptoError, Result};

/// Largest number of decimal digits of a [`Resolution`].
pub const MAX_RESOLUTION_DIGITS: u8 = 15;

/// A decimal fixed-point resolution: a real value `x` is represented by
/// the integer `round(x · 10^digits)` (half to even, computed exactly from
/// the double). Sensitivities and clamping bounds are then given in the
/// same units, so the mechanisms work on integers only.
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::Resolution;
///
/// let cents = Resolution::new(2)?;
/// assert_eq!(cents.encode(2.675)?, 267); // 2.675 is 2.67499999... as a double
/// assert_eq!(cents.encode(12.345)?, 1235); // 12.345 is 12.34500000...06 as a double
/// assert_eq!(cents.encode(-0.5)?, -50);
/// assert_eq!(cents.decode(1234), 12.34);
/// assert!(cents.encode(f64::NAN).is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Resolution {
    digits: u8,
}

impl Resolution {
    /// `10^-digits`, for `digits` in `0..=15`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] above [`MAX_RESOLUTION_DIGITS`].
    pub fn new(digits: u8) -> Result<Self> {
        if digits > MAX_RESOLUTION_DIGITS {
            return Err(CryptoError::malformed(
                "fixed-point resolution",
                format!("at most {MAX_RESOLUTION_DIGITS} decimal digits"),
            ));
        }
        Ok(Self { digits })
    }

    /// The number of decimal digits.
    #[must_use]
    pub const fn digits(&self) -> u8 {
        self.digits
    }

    fn scale(&self) -> u128 {
        10u128.pow(u32::from(self.digits))
    }

    /// The integer representing `value`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for NaN or an infinity;
    /// [`CryptoError::LimitExceeded`] when the result leaves `i64`.
    pub fn encode(&self, value: f64) -> Result<i64> {
        if !value.is_finite() {
            return Err(CryptoError::malformed(
                "fixed-point value",
                "must be finite",
            ));
        }
        let magnitude = f64_to_units(
            "fixed-point value",
            value.abs(),
            self.scale(),
            Rounding::Nearest,
        )
        .map_err(|_| CryptoError::limit("fixed-point value out of range"))?;
        let m = i64::try_from(magnitude)
            .map_err(|_| CryptoError::limit("fixed-point value out of range"))?;
        Ok(if value.is_sign_negative() { -m } else { m })
    }

    /// Encodes every value.
    ///
    /// # Errors
    ///
    /// As for [`Self::encode`].
    pub fn encode_all(&self, values: &[f64]) -> Result<Vec<i64>> {
        values.iter().map(|&v| self.encode(v)).collect()
    }

    /// The real value of `units` (rounded to the nearest double).
    #[must_use]
    pub fn decode(&self, units: i64) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        let v = units as f64 / 10f64.powi(i32::from(self.digits));
        v
    }

    /// Decodes every value.
    #[must_use]
    pub fn decode_all(&self, units: &[i64]) -> Vec<f64> {
        units.iter().map(|&u| self.decode(u)).collect()
    }
}
