//! Comparison of floating-point values.
//!
//! Formulas over money, rates and percentages produce values such as
//! `0.1 + 0.2` (= 0.30000000000000004) or `100_000.1 + 200_000.2`
//! (= 300000.30000000005), which are not bit-equal to the amount a statute
//! states, although they differ from it only by the rounding of one or two
//! operations. Every equality test of `f64` values in this crate goes
//! through [`approx_eq`]:
//!
//! ```text
//! a, b integral and |a|, |b| < 2^53:  a == b  ⇔  a == b exactly
//! otherwise:                          a == b  ⇔  a == b exactly, or
//!                                     |a − b| ≤ max(F64_ABS_TOLERANCE, F64_REL_TOLERANCE · max(|a|, |b|))
//! ```
//!
//! * Integers below 2^53 are represented exactly by `f64`, so they are
//!   compared exactly: `1_000_000_001 > 1_000_000_000`, and a threshold of
//!   20,000,000,000 yen is not reached by 19,999,999,981 yen.
//! * The relative part ([`F64_REL_TOLERANCE`], 1e-15, about 4.5 times
//!   `f64::EPSILON`) absorbs the rounding of a few floating-point operations
//!   and nothing more: `0.1 + 0.2` and `0.3`, or `100_000.1 + 200_000.2` and
//!   `300_000.3`, differ by less than one unit in the last place. Values
//!   that differ in the fifteenth significant digit are already unequal.
//! * The absolute floor ([`F64_ABS_TOLERANCE`], 1e-12) handles values near
//!   zero, where a relative bound collapses (`0.1 + 0.2 - 0.3` is 5.6e-17).
//! * NaN is equal to nothing, and an infinity only to itself.
//!
//! The orderings are made consistent with it: [`approx_gt`] is `a > b` and
//! not approximately equal, [`approx_ge`] is `a > b` or approximately equal.
//!
//! Exact money arithmetic is [`crate::money::Decimal`]; this module only
//! decides comparisons of values that are already `f64`.

/// Relative tolerance of [`approx_eq`] for values that are not both
/// integers below 2^53 (a few units in the last place: 1e-15 is about
/// 4.5 × `f64::EPSILON`).
pub const F64_REL_TOLERANCE: f64 = 1e-15;

/// Absolute tolerance floor of [`approx_eq`].
pub const F64_ABS_TOLERANCE: f64 = 1e-12;

/// 2^53: every integer of smaller magnitude is an exact `f64`.
const EXACT_INTEGER_LIMIT: f64 = 9_007_199_254_740_992.0;

fn exact_integer(v: f64) -> bool {
    v.fract() == 0.0 && v.abs() < EXACT_INTEGER_LIMIT
}

/// Whether `a` and `b` are equal under the crate's comparison rule (see the
/// [module documentation](self)).
///
/// ```
/// use legalis_core::numeric::approx_eq;
/// assert!(approx_eq(0.1 + 0.2, 0.3));
/// // 300000.30000000005 vs 300000.3: unequal under an absolute f64::EPSILON.
/// assert!(approx_eq(100_000.1 + 200_000.2, 300_000.3));
/// assert!(!approx_eq(1_000_000.0, 1_000_000.01));
/// // Integers are compared exactly.
/// assert!(!approx_eq(1_000_000_001.0, 1_000_000_000.0));
/// assert!(!approx_eq(f64::NAN, f64::NAN));
/// ```
#[must_use]
pub fn approx_eq(a: f64, b: f64) -> bool {
    if a == b {
        return true;
    }
    if !a.is_finite() || !b.is_finite() {
        return false;
    }
    if exact_integer(a) && exact_integer(b) {
        return false;
    }
    let scale = a.abs().max(b.abs());
    (a - b).abs() <= F64_ABS_TOLERANCE.max(F64_REL_TOLERANCE * scale)
}

/// `a > b` and not [`approx_eq`].
#[must_use]
pub fn approx_gt(a: f64, b: f64) -> bool {
    a > b && !approx_eq(a, b)
}

/// `a > b` or [`approx_eq`].
#[must_use]
pub fn approx_ge(a: f64, b: f64) -> bool {
    a > b || approx_eq(a, b)
}

/// `a < b` and not [`approx_eq`].
#[must_use]
pub fn approx_lt(a: f64, b: f64) -> bool {
    a < b && !approx_eq(a, b)
}

/// `a < b` or [`approx_eq`].
#[must_use]
pub fn approx_le(a: f64, b: f64) -> bool {
    a < b || approx_eq(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_of_a_few_operations_is_absorbed() {
        // These differ by more than f64::EPSILON (checked in Python:
        // 100000.1 + 200000.2 == 300000.30000000005, and so on), so an
        // absolute f64::EPSILON bound calls them unequal.
        let a: f64 = 100_000.1 + 200_000.2;
        let b = 300_000.3;
        assert!((a - b).abs() > f64::EPSILON);
        assert!(approx_eq(a, b));
        assert!(approx_ge(a, b) && approx_le(a, b));
        let c: f64 = 1_234_567.1 * 1.1;
        assert!((c - 1_358_023.81).abs() > f64::EPSILON);
        assert!(approx_eq(c, 1_358_023.81));
        assert!(approx_eq(0.1 + 0.2, 0.3));
        assert!(approx_eq(0.1 + 0.2 - 0.3, 0.0));
        assert!(!approx_eq(100.0, 100.01));
        assert!(!approx_eq(0.0, 1e-9));
        // A difference in the twelfth significant digit is a real difference.
        assert!(!approx_eq(15.000_000_000_01, 15.0));
    }

    #[test]
    fn money_sized_integers_compare_exactly() {
        // Review finding: under a relative 1e-9 tolerance these were equal.
        assert!(approx_gt(1_000_000_001.0, 1_000_000_000.0));
        assert!(!approx_eq(1_000_000_001.0, 1_000_000_000.0));
        assert!(approx_gt(10_000_000_005.0, 10_000_000_000.0));
        assert!(approx_gt(5e9, 5e9 - 4.0));
        // Companies Act art. 2(6): liabilities >= 20,000,000,000 yen.
        assert!(!approx_ge(2e10 - 19.0, 2e10));
        assert!(approx_ge(2e10, 2e10));
        // 1e12 and one yen more.
        assert!(approx_gt(1e12 + 1.0, 1e12));
        assert!(approx_lt(1e12 - 1.0, 1e12));
        // The largest exactly representable integers.
        let big = 9_007_199_254_740_991.0;
        assert!(approx_gt(big, big - 1.0));
    }

    #[test]
    fn large_non_integers_keep_the_relative_tolerance() {
        // Checked in Python: 333333333333.3 * 3 == 999999999999.8999 and
        // 1e11 * 1.1 == 110000000000.00002 (one ulp off).
        let x: f64 = 333_333_333_333.3 * 3.0;
        assert!(x != 999_999_999_999.9);
        assert!(approx_eq(x, 999_999_999_999.9));
        let y: f64 = 1e11 * 1.1;
        assert!(y != 1.1e11);
        assert!(approx_eq(y, 1.1e11) && !approx_gt(y, 1.1e11));
        assert!(!approx_eq(1e12 + 0.5, 1e12));
    }

    #[test]
    fn orderings_agree_with_equality() {
        let a = 0.1 + 0.2;
        let b = 0.3;
        assert!(approx_ge(a, b) && approx_le(a, b));
        assert!(!approx_gt(a, b) && !approx_lt(a, b));
        assert!(approx_gt(2.0, 1.0) && approx_lt(1.0, 2.0));
    }

    #[test]
    fn non_finite_values() {
        assert!(!approx_eq(f64::NAN, 0.0));
        assert!(approx_eq(f64::INFINITY, f64::INFINITY));
        assert!(!approx_eq(f64::INFINITY, f64::MAX));
        assert!(!approx_ge(f64::NAN, 0.0) && !approx_le(f64::NAN, 0.0));
    }
}
