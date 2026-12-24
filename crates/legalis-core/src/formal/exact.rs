//! Floating-point tests of the evaluator, turned into exact statements.
//!
//! The evaluator compares `f64` values with a tolerance
//! ([`crate::numeric`]); such a comparison is not a comparison of real
//! numbers. This module never idealises it. For one quantity `x` and one
//! test (`0.0 + x * m` against a constant, or a fuzzy membership) it finds,
//! by running the evaluator's own arithmetic, the finite doubles at which
//! the answer of the test changes - the *cuts*. Between two cuts the answer
//! is constant, so "which cell does `x` lie in" is an exact, integer-valued
//! fact that covers every finite double.
//!
//! The search bisects the ordered doubles and is correct because the tested
//! quantity is monotone in `x`: IEEE 754 multiplication, addition,
//! subtraction and division by a constant are monotone, and so is their
//! composition. Where that argument does not hold (a constant of magnitude
//! `9e14` or more, where the tolerance of the comparison spans several
//! integers) the functions here answer `None` and the caller abstracts.

use super::fact::CellTest;
use super::number::Real;
use super::reading::MAX_WEIGHTED_OPERANDS;
use crate::ComparisonOp;
use crate::numeric::approx_eq;

/// The key of the largest finite double.
const MAX_KEY: i64 = 0x7FEF_FFFF_FFFF_FFFF;

/// Constants at or beyond this magnitude are not compared exactly.
const EXACT_CONSTANT_LIMIT: f64 = 9e14;

/// The largest numerator of an exact dyadic sum: `2^53 / 10^12`, rounded
/// down.
const MAX_COEFFICIENT_SUM: f64 = 9007.0;

/// An order-preserving integer for a finite double (`-0.0` and `0.0` share
/// key 0).
fn key(v: f64) -> i64 {
    let bits = v.to_bits();
    let magnitude = (bits & 0x7FFF_FFFF_FFFF_FFFF) as i64;
    if bits >> 63 == 1 {
        -magnitude
    } else {
        magnitude
    }
}

fn from_key(k: i64) -> f64 {
    if k >= 0 {
        f64::from_bits(k.unsigned_abs())
    } else {
        -f64::from_bits(k.unsigned_abs())
    }
}

/// The keys in `(lo, hi]` at which `g` differs from its value one key
/// before, for a `g` that is monotone on `[lo, hi]`.
fn changes(lo: i64, hi: i64, g: &dyn Fn(i64) -> u8, out: &mut Vec<i64>) {
    if lo >= hi {
        return;
    }
    let mut stack = vec![(lo, g(lo), hi, g(hi))];
    while let Some((a, ga, b, gb)) = stack.pop() {
        if ga == gb {
            continue;
        }
        let width = i128::from(b) - i128::from(a);
        if width == 1 {
            out.push(b);
            continue;
        }
        let mid = i64::try_from(i128::from(a) + width / 2).unwrap_or(b);
        let gm = g(mid);
        stack.push((mid, gm, b, gb));
        stack.push((a, ga, mid, gm));
    }
}

/// What the evaluator computes before it compares: `total = 0.0;
/// total += x * multiplier`.
fn scaled(x: f64, multiplier: f64) -> f64 {
    let mut total = 0.0;
    total += x * multiplier;
    total
}

/// The position of `total` relative to `c`, a monotone function of
/// `total`: 0 for `-inf`, 1 below, 2 approximately equal, 3 above, 4 for
/// `+inf`. Against a constant that is not finite all finite totals are
/// alike (class 1).
fn class(total: f64, c: f64) -> u8 {
    if total == f64::NEG_INFINITY {
        0
    } else if total == f64::INFINITY {
        4
    } else if !c.is_finite() {
        1
    } else if approx_eq(total, c) {
        2
    } else if total < c {
        1
    } else {
        3
    }
}

/// The answer of `test` on the finite double `x`: 0 when the evaluator
/// reports an error (a sum that is not finite), 1 for false, 2 for true.
pub(crate) fn outcome(test: &CellTest, x: f64) -> u8 {
    match test {
        CellTest::Compare {
            multiplier,
            operator,
            constant,
        } => {
            let total = scaled(x, multiplier.get());
            if !total.is_finite() {
                0
            } else if operator.compare_f64(total, constant.get()) {
                2
            } else {
                1
            }
        }
        CellTest::Fuzzy {
            points,
            min_membership,
        } => {
            let raw: Vec<(f64, f64)> = points.iter().map(|(a, b)| (a.get(), b.get())).collect();
            match crate::simple_eval::fuzzy_membership(&raw, x) {
                Err(_) => 0,
                // The evaluator compares the membership without a tolerance.
                Ok(m) if m >= min_membership.get() => 2,
                Ok(_) => 1,
            }
        }
    }
}

/// The finite doubles at which the answer of `test` changes, ascending;
/// `None` when the test cannot be read exactly.
pub(crate) fn cuts_of(test: &CellTest) -> Option<Vec<f64>> {
    let mut keys = Vec::new();
    match test {
        CellTest::Compare {
            multiplier,
            constant,
            ..
        } => {
            let (m, c) = (multiplier.get(), constant.get());
            if !m.is_finite() || (c.is_finite() && c.abs() >= EXACT_CONSTANT_LIMIT) {
                return None;
            }
            changes(
                -MAX_KEY,
                MAX_KEY,
                &|k| class(scaled(from_key(k), m), c),
                &mut keys,
            );
        }
        CellTest::Fuzzy { points, .. } => {
            // Monotone on each stretch between two neighbouring points,
            // constant outside them; neighbouring stretches are compared at
            // their common border.
            let mut xs: Vec<i64> = points.iter().map(|(x, _)| key(x.get())).collect();
            xs.sort_unstable();
            xs.dedup();
            let g = |k: i64| outcome(test, from_key(k));
            let mut regions: Vec<(i64, i64)> = Vec::new();
            let (Some(first), Some(last)) = (xs.first().copied(), xs.last().copied()) else {
                return Some(Vec::new());
            };
            regions.push((-MAX_KEY, first));
            for w in xs.windows(2) {
                let end = if w[1] == last { last - 1 } else { w[1] };
                if w[0] < end {
                    regions.push((w[0] + 1, end));
                }
            }
            regions.push((last, MAX_KEY));
            let mut previous: Option<i64> = None;
            for (lo, hi) in regions {
                if let Some(p) = previous
                    && g(p) != g(lo)
                {
                    keys.push(lo);
                }
                changes(lo, hi, &g, &mut keys);
                previous = Some(hi);
            }
        }
    }
    keys.sort_unstable();
    keys.dedup();
    // Keep a class border only where the answer itself changes.
    let mut cuts = Vec::new();
    let mut before = outcome(test, from_key(-MAX_KEY));
    for k in keys {
        let here = outcome(test, from_key(k));
        if here != before {
            cuts.push(from_key(k));
        }
        before = here;
    }
    Some(cuts)
}

/// The cell of `x`: the number of cuts less than or equal to it.
pub(crate) fn cell_of(cuts: &[Real], x: f64) -> usize {
    cuts.partition_point(|c| c.get() <= x)
}

/// The least double of a cell.
pub(crate) fn cell_floor(cuts: &[Real], cell: usize) -> f64 {
    match cell.checked_sub(1).and_then(|i| cuts.get(i)) {
        Some(c) => c.get(),
        None => -f64::MAX,
    }
}

/// A readable member of a cell: 0 or a whole number where the cell has one.
pub(crate) fn representative(cuts: &[Real], cell: usize) -> f64 {
    let lo = cell_floor(cuts, cell);
    let hi = cuts.get(cell).map_or(f64::MAX, |c| c.get());
    [0.0, lo.ceil(), hi.floor(), hi.floor() - 1.0]
        .into_iter()
        .find(|v| v.is_finite() && cell_of(cuts, *v) == cell)
        .unwrap_or(lo)
}

/// The answers of `test` on each cell of `cuts` (which must contain the
/// cuts of the test).
pub(crate) fn outcomes(test: &CellTest, cuts: &[Real]) -> Vec<u8> {
    (0..=cuts.len())
        .map(|cell| outcome(test, cell_floor(cuts, cell)))
        .collect()
}

/// The least integer `n` with `n / scale >= cut`, kept within
/// `[-range, range + 1]`.
pub(crate) fn integer_threshold(cut: f64, scale: f64, range: i128) -> i128 {
    let x = (cut * scale).ceil();
    if x.is_nan() || x > range as f64 {
        range + 1
    } else if x < -(range as f64) {
        -range
    } else {
        x as i128
    }
}

/// How the evaluator's weighted sum of attributes can be read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SumPlan {
    /// A multiplier is not finite: the sum never is, whatever the case.
    Never,
    /// Every multiplier is zero: the sum is 0.
    Constant,
    /// One attribute with a multiplier other than zero.
    Single { key: String, multiplier: f64 },
    /// Several attributes whose multipliers are whole multiples of
    /// `2^-shift`: with integer attribute values the `f64` sum is exact
    /// and equals `sum(coefficient * value) / 2^shift`.
    Exact {
        shift: u32,
        terms: Vec<(String, i128)>,
    },
    /// Rounding in the `f64` sum cannot be excluded.
    Opaque(String),
}

/// The plan for `Condition::Threshold { attributes, .. }`.
pub(crate) fn sum_plan(attributes: &[(String, f64)]) -> SumPlan {
    if attributes.iter().any(|(_, m)| !m.is_finite()) {
        return SumPlan::Never;
    }
    let used: Vec<&(String, f64)> = attributes.iter().filter(|(_, m)| *m != 0.0).collect();
    match used.as_slice() {
        [] => return SumPlan::Constant,
        [(key, m)] => {
            return SumPlan::Single {
                key: key.clone(),
                multiplier: *m,
            };
        }
        _ => {}
    }
    for shift in 0..=10u32 {
        let scale = f64::from(1u32 << shift);
        if used.iter().all(|(_, m)| (m * scale).fract() == 0.0) {
            let sum: f64 = used.iter().map(|(_, m)| (m * scale).abs()).sum();
            if sum > MAX_COEFFICIENT_SUM {
                break;
            }
            let terms = used
                .iter()
                .map(|(k, m)| (k.clone(), (m * scale) as i128))
                .collect();
            return SumPlan::Exact { shift, terms };
        }
    }
    SumPlan::Opaque(
        "the f64 sum of several attributes is exact only when every multiplier is a whole \
         multiple of 1/1024 and the multipliers are small; here rounding cannot be excluded"
            .to_string(),
    )
}

/// The minimal sets of operand positions whose weights, summed in order as
/// the evaluator sums them, reach the threshold. `None` when there are
/// more than [`MAX_WEIGHTED_OPERANDS`] operands or when adding an operand
/// can turn acceptance into rejection (then no list of minimal sets
/// describes the combination).
pub(crate) fn accepting_sets(weights: &[f64], threshold: f64) -> Option<Vec<Vec<u32>>> {
    let n = weights.len();
    if n > MAX_WEIGHTED_OPERANDS {
        return None;
    }
    let accepts = |mask: u32| {
        let mut score = 0.0;
        for (i, w) in weights.iter().enumerate() {
            if (mask >> i) & 1 == 1 {
                score += w;
            }
        }
        crate::simple_eval::composite_holds(score, threshold)
    };
    let table: Vec<bool> = (0..1u32 << n).map(accepts).collect();
    let mut minimal = Vec::new();
    for mask in 0..1u32 << n {
        if !table[mask as usize] {
            continue;
        }
        let mut is_minimal = true;
        for i in 0..n {
            let bit = 1u32 << i;
            if mask & bit == 0 {
                if !table[(mask | bit) as usize] {
                    return None;
                }
            } else if table[(mask & !bit) as usize] {
                is_minimal = false;
            }
        }
        if is_minimal {
            minimal.push((0..n as u32).filter(|i| (mask >> i) & 1 == 1).collect());
        }
    }
    Some(minimal)
}

/// `operator.compare_f64(total, constant)` for a total known to be 0.
pub(crate) fn compare_zero(operator: ComparisonOp, constant: f64) -> bool {
    operator.compare_f64(0.0, constant)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(m: f64, op: ComparisonOp, c: f64) -> CellTest {
        CellTest::Compare {
            multiplier: Real::new(m),
            operator: op,
            constant: Real::new(c),
        }
    }

    /// The doubles around `x`, a few thousand steps each way.
    fn neighbourhood(x: f64) -> impl Iterator<Item = f64> {
        let k = key(x);
        (-3000i64..=3000).filter_map(move |d| {
            let n = k.checked_add(d)?;
            (-MAX_KEY..=MAX_KEY).contains(&n).then(|| from_key(n))
        })
    }

    #[test]
    fn keys_are_ordered_like_the_doubles() {
        let xs = [
            -f64::MAX,
            -1.5,
            -f64::MIN_POSITIVE,
            0.0,
            5e-324,
            1.0,
            f64::MAX,
        ];
        for w in xs.windows(2) {
            assert!(key(w[0]) < key(w[1]));
        }
        for x in xs {
            assert_eq!(from_key(key(x)), x);
        }
        assert_eq!(key(-0.0), key(0.0));
        assert_eq!(key(f64::MAX), MAX_KEY);
    }

    #[test]
    fn cells_reproduce_the_comparison_on_every_double_near_the_constant() {
        use ComparisonOp::*;
        let ops = [
            Equal,
            NotEqual,
            GreaterThan,
            GreaterOrEqual,
            LessThan,
            LessOrEqual,
        ];
        let cases = [
            (1.0, 0.0),
            (1.0, 100.0),
            (1.0, 37.5),
            (0.2, 5000.0),
            (-3.0, 0.3),
            (1.0, 0.30000000000000004),
            (7.0, -1e-13),
            (1e300, 1.0),
            (1.0, 8.9e14),
            (0.1, f64::MIN_POSITIVE),
        ];
        for (m, c) in cases {
            for op in ops {
                let test = compare(m, op, c);
                let cuts: Vec<Real> = cuts_of(&test)
                    .expect("exact")
                    .into_iter()
                    .map(Real::new)
                    .collect();
                let table = outcomes(&test, &cuts);
                let centre = c / m;
                let probes = neighbourhood(centre)
                    .chain(cuts.iter().flat_map(|k| neighbourhood(k.get())))
                    .chain([-f64::MAX, -1.0, 0.0, 1.0, f64::MAX]);
                for x in probes {
                    assert_eq!(
                        table[cell_of(&cuts, x)],
                        outcome(&test, x),
                        "m={m} c={c} op={op:?} x={x:e}"
                    );
                }
                for cell in 0..=cuts.len() {
                    assert_eq!(cell_of(&cuts, representative(&cuts, cell)), cell);
                }
            }
        }
    }

    #[test]
    fn overflow_of_the_product_is_a_cell_of_its_own() {
        let test = compare(1e300, ComparisonOp::GreaterThan, 1.0);
        let cuts: Vec<Real> = cuts_of(&test)
            .expect("exact")
            .into_iter()
            .map(Real::new)
            .collect();
        let table = outcomes(&test, &cuts);
        assert_eq!(table[cell_of(&cuts, 1e10)], 0, "1e310 is not finite");
        assert_eq!(table[cell_of(&cuts, -1e10)], 0);
        assert_eq!(table[cell_of(&cuts, 1.0)], 2);
        assert_eq!(table[cell_of(&cuts, 0.0)], 1);
    }

    #[test]
    fn constants_that_are_not_finite_or_too_large() {
        let nan = compare(1.0, ComparisonOp::NotEqual, f64::NAN);
        assert_eq!(cuts_of(&nan), Some(Vec::new()));
        assert_eq!(outcomes(&nan, &[]), vec![2]);
        let inf = compare(1.0, ComparisonOp::LessThan, f64::INFINITY);
        assert_eq!(outcomes(&inf, &[]), vec![2]);
        assert_eq!(cuts_of(&compare(1.0, ComparisonOp::Equal, 9e14)), None);
    }

    #[test]
    fn fuzzy_cells_reproduce_the_membership_test() {
        let shapes: [&[(f64, f64)]; 4] = [
            &[(0.0, 0.0), (50.0, 0.5), (100.0, 1.0)],
            &[(0.0, 0.0), (10.0, 1.0), (20.0, 0.0)],
            &[(5.0, 0.3)],
            &[],
        ];
        for points in shapes {
            for min in [0.0, 0.3, 0.5, 0.7, 1.0, f64::NAN] {
                let test = CellTest::Fuzzy {
                    points: points
                        .iter()
                        .map(|(x, y)| (Real::new(*x), Real::new(*y)))
                        .collect(),
                    min_membership: Real::new(min),
                };
                let cuts: Vec<Real> = cuts_of(&test)
                    .expect("exact")
                    .into_iter()
                    .map(Real::new)
                    .collect();
                let table = outcomes(&test, &cuts);
                let probes = points
                    .iter()
                    .flat_map(|(x, _)| neighbourhood(*x))
                    .chain(cuts.iter().flat_map(|k| neighbourhood(k.get())))
                    .chain((-50..250).map(|i| f64::from(i) * 0.5));
                for x in probes {
                    assert_eq!(
                        table[cell_of(&cuts, x)],
                        outcome(&test, x),
                        "min={min} x={x}"
                    );
                }
            }
        }
    }

    #[test]
    fn accepting_sets_follow_the_f64_sum() {
        // 0.1 + 0.2 is not 0.3 in f64, but the evaluator's tolerance says
        // it reaches 0.3.
        assert_eq!(
            accepting_sets(&[0.1, 0.2, 0.3], 0.3),
            Some(vec![vec![0, 1], vec![2]])
        );
        assert_eq!(accepting_sets(&[1.0, 1.0], 0.0), Some(vec![vec![]]));
        assert_eq!(accepting_sets(&[1.0, 1.0], 3.0), Some(vec![]));
        assert_eq!(accepting_sets(&[1.0; 13], 3.0), None);
    }

    #[test]
    fn sums_are_exact_only_for_dyadic_multipliers() {
        let plan = |ms: &[f64]| {
            sum_plan(
                &ms.iter()
                    .enumerate()
                    .map(|(i, m)| (format!("k{i}"), *m))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(plan(&[]), SumPlan::Constant);
        assert_eq!(plan(&[0.0, -0.0]), SumPlan::Constant);
        assert_eq!(plan(&[1.0, f64::NAN]), SumPlan::Never);
        assert!(
            matches!(plan(&[0.0, 0.3]), SumPlan::Single { multiplier, .. } if multiplier == 0.3)
        );
        assert_eq!(
            plan(&[0.5, 2.0]),
            SumPlan::Exact {
                shift: 1,
                terms: vec![("k0".to_string(), 1), ("k1".to_string(), 4)]
            }
        );
        assert!(matches!(plan(&[0.3, 0.7]), SumPlan::Opaque(_)));
        assert!(matches!(plan(&[1.0, 1e9]), SumPlan::Opaque(_)));
    }
}
