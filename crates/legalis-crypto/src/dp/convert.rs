//! Conversions between privacy notions whose results are irrational
//! (square roots, logarithms, exponentials).
//!
//! They are evaluated in double precision and then moved to the safe side
//! of the grid: a result that bounds a privacy loss from above is inflated
//! by a relative 2⁻⁴⁰ and rounded up; a result that must not exceed the
//! true value (the ρ that calibrates Gaussian noise) is deflated by 2⁻⁴⁰
//! and rounded down. The few double-precision operations involved err by
//! a few units in the last place (about 2⁻⁵⁰ relative), far inside that
//! margin. Formulas:
//!
//! * pure → zCDP: ε-DP implies ½ε²-zCDP (Bun and Steinke 2016,
//!   Proposition 1.4); computed exactly.
//! * zCDP → approximate: ρ-zCDP implies (ρ + 2√(ρ·ln(1/δ)), δ)-DP for
//!   every δ > 0 (Bun and Steinke 2016, Proposition 1.3).
//! * the inverse used to calibrate a Gaussian for a target (ε, δ):
//!   ρ = (√(ε + L) − √L)² = (ε / (√(ε + L) + √L))², L = ln(1/δ).
//! * advanced composition: k mechanisms, each (ε₀, δ₀)-DP, compose
//!   adaptively to (√(2k·ln(1/δ'))·ε₀ + k·ε₀(e^ε₀ − 1), k·δ₀ + δ')-DP
//!   (Dwork, Rothblum and Vadhan 2010; Dwork and Roth 2014, Theorem 3.20).

use super::param::{
    DELTA_SCALE, Delta, EPSILON_SCALE, Epsilon, Rho, Rounding, f64_to_units, units_to_f64,
};
use crate::error::{CryptoError, Result};

const MARGIN: f64 = 1.0 / 1_099_511_627_776.0; // 2^-40

fn up(what: &'static str, value: f64) -> Result<u128> {
    f64_to_units(what, value * (1.0 + MARGIN), EPSILON_SCALE, Rounding::Up)
}

fn down(what: &'static str, value: f64) -> Result<u128> {
    f64_to_units(
        what,
        (value * (1.0 - MARGIN)).max(0.0),
        EPSILON_SCALE,
        Rounding::Down,
    )
}

/// ln(1/δ), well conditioned on both sides of ½.
fn ln_inverse(delta: Delta) -> Result<f64> {
    if delta.is_zero() {
        return Err(CryptoError::malformed(
            "delta",
            "must be positive for this conversion",
        ));
    }
    let half = DELTA_SCALE / 2;
    Ok(if delta.units() <= half {
        -units_to_f64(delta.units(), DELTA_SCALE).ln()
    } else {
        let complement = units_to_f64(DELTA_SCALE - delta.units(), DELTA_SCALE);
        -(-complement).ln_1p()
    })
}

/// ½ε² in ρ units, rounded up (exact up to that rounding).
pub(crate) fn pure_to_rho_units(epsilon: Epsilon) -> Result<u128> {
    let e = num_bigint::BigUint::from(epsilon.units());
    let denominator = num_bigint::BigUint::from(2 * EPSILON_SCALE);
    let rho = (&e * &e + &denominator - 1u8) / denominator;
    u128::try_from(&rho)
        .map_err(|_| CryptoError::limit("epsilon too large for the zCDP conversion"))
}

/// Upper bound of ρ + 2√(ρ·ln(1/δ)), in ε units.
pub(crate) fn zcdp_to_epsilon_units(rho_units: u128, delta: Delta) -> Result<u128> {
    let rho = units_to_f64(rho_units, EPSILON_SCALE);
    let l = ln_inverse(delta)?;
    up("zCDP conversion", rho + 2.0 * (rho * l).sqrt())
}

/// Lower bound of the largest ρ whose BS16 conversion at δ gives at most
/// ε, in ρ units.
pub(crate) fn rho_units_for(epsilon: Epsilon, delta: Delta) -> Result<u128> {
    let e = units_to_f64(epsilon.units(), EPSILON_SCALE);
    let l = ln_inverse(delta)?;
    let root = e / ((e + l).sqrt() + l.sqrt());
    down("Gaussian calibration", root * root)
}

/// Upper bound of the advanced-composition ε, in ε units.
pub(crate) fn advanced_epsilon_units(
    per_query: Epsilon,
    queries: u32,
    slack: Delta,
) -> Result<u128> {
    let e = units_to_f64(per_query.units(), EPSILON_SCALE);
    let k = f64::from(queries);
    let l = ln_inverse(slack)?;
    let value = (2.0 * k * l).sqrt() * e + k * e * e.exp_m1();
    if !value.is_finite() {
        return Err(CryptoError::limit("advanced composition bound"));
    }
    up("advanced composition", value)
}

/// The (ε, δ) guarantee of ρ-zCDP at `delta` (Bun and Steinke 2016,
/// Proposition 1.3), with ε rounded up to the grid.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for δ = 0; [`CryptoError::LimitExceeded`]
/// when ε would exceed the largest accepted value.
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{zcdp_to_approximate, Delta, Rho};
///
/// // rho = 0.5, delta = 1e-6: eps = 0.5 + 2*sqrt(0.5 * ln(1e6)) = 5.75652...
/// let eps = zcdp_to_approximate(Rho::parse("0.5")?, Delta::parse("0.000001")?)?;
/// assert!((eps.to_f64() - 5.756_521_77).abs() < 1e-6);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn zcdp_to_approximate(rho: Rho, delta: Delta) -> Result<Epsilon> {
    Epsilon::from_units(zcdp_to_epsilon_units(rho.units(), delta)?)
}

/// The zCDP guarantee ½ε² of an ε-DP mechanism (Bun and Steinke 2016,
/// Proposition 1.4), rounded up to the grid.
///
/// # Errors
///
/// [`CryptoError::LimitExceeded`] when ½ε² exceeds the largest accepted
/// ρ (ε above about 1414).
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{pure_to_zcdp, Epsilon};
/// assert_eq!(pure_to_zcdp(Epsilon::parse("0.5")?)?.to_string(), "0.125");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn pure_to_zcdp(epsilon: Epsilon) -> Result<Rho> {
    Rho::from_units(pure_to_rho_units(epsilon)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_match_hand_computed_values() {
        // rho = 0.5, delta = 1e-6: 0.5 + 2 sqrt(0.5 * 13.815510557964274)
        // = 5.756521769...
        let d = Delta::parse("0.000001").unwrap();
        let eps = zcdp_to_epsilon_units(EPSILON_SCALE / 2, d).unwrap();
        let expected = 0.5 + 2.0 * (0.5f64 * 13.815_510_557_964_274).sqrt();
        let got = units_to_f64(eps, EPSILON_SCALE);
        assert!(got >= expected && got - expected < 1e-9, "{got} {expected}");

        // Inverse: rho for (eps, delta) then forward gives at most eps.
        let target = Epsilon::parse("1").unwrap();
        let rho = rho_units_for(target, d).unwrap();
        let back = zcdp_to_epsilon_units(rho, d).unwrap();
        assert!(back <= target.units() + 2_000_000, "{back}");
        // Hand value: L = 13.8155..., rho = (1/(sqrt(14.8155)+sqrt(13.8155)))^2 = 0.0174689...
        let r = units_to_f64(rho, EPSILON_SCALE);
        assert!((r - 0.017_468_905).abs() < 1e-8, "{r}");

        // Advanced composition, k = 100, eps0 = 0.1, delta' = 1e-6:
        // sqrt(200 * 13.8155) * 0.1 + 100 * 0.1 * (e^0.1 - 1) = 5.2565 + 1.0517
        let adv = advanced_epsilon_units(Epsilon::parse("0.1").unwrap(), 100, d).unwrap();
        let expected = (200.0f64 * 13.815_510_557_964_274).sqrt() * 0.1 + 10.0 * 0.1f64.exp_m1();
        let got = units_to_f64(adv, EPSILON_SCALE);
        assert!(got >= expected && got - expected < 1e-9, "{got} {expected}");
        assert!((got - 6.308_230_95).abs() < 1e-7, "{got}");

        // Pure to zCDP is exact.
        assert_eq!(
            pure_to_rho_units(Epsilon::parse("1").unwrap()).unwrap(),
            EPSILON_SCALE / 2
        );
    }

    #[test]
    fn delta_near_one_is_well_conditioned() {
        let d = Delta::parse("0.999999").unwrap();
        let l = ln_inverse(d).unwrap();
        assert!((l - 1.000_000_5e-6).abs() < 1e-15, "{l}");
        assert!(ln_inverse(Delta::ZERO).is_err());
    }
}
