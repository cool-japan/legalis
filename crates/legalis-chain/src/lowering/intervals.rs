//! Conditions on one number whose test is not a comparison (`Fuzzy`,
//! `Temporal`), turned into the ranges of integers on which they hold.
//!
//! The ranges are found by asking the evaluator of legalis-core itself, by
//! bisection between points where the condition is known to be monotone, so
//! the generated comparison agrees with it on every integer by construction.

use chrono::NaiveDate;
use legalis_core::{Condition, DurationUnit, EvaluationContext, RegionType, RelationshipType};

/// The inclusive ranges of an input on which a condition is true and on
/// which it is false. An input in neither has no value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Ranges {
    pub(crate) holds: Vec<(u64, u64)>,
    pub(crate) fails: Vec<(u64, u64)>,
}

/// The last second of the year 9999.
const LAST_SECOND: u64 = 253_402_300_799;

/// One fact: a numeric attribute, or the time.
struct Point {
    attribute: Option<u64>,
    time: Option<i64>,
}

impl EvaluationContext for Point {
    fn get_attribute(&self, _key: &str) -> Option<String> {
        self.attribute.map(|x| x.to_string())
    }
    fn get_age(&self) -> Option<u32> {
        None
    }
    fn get_income(&self) -> Option<u64> {
        None
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        None
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        self.time
    }
    fn check_geographic(&self, _region_type: RegionType, _region_id: &str) -> bool {
        false
    }
    fn check_relationship(&self, _kind: RelationshipType, _target: Option<&str>) -> bool {
        false
    }
    fn get_residency_months(&self) -> Option<u32> {
        None
    }
    fn get_duration(&self, _unit: DurationUnit) -> Option<u32> {
        None
    }
    fn get_percentage(&self, _context: &str) -> Option<u32> {
        None
    }
    fn evaluate_formula(&self, _formula: &str) -> Option<f64> {
        None
    }
}

type Answer = Option<bool>;

/// Splits `[lo, hi]`, on which `answer` changes at most once, at the change.
fn bisect(lo: u64, hi: u64, answer: &dyn Fn(u64) -> Answer, out: &mut Vec<(u64, u64, Answer)>) {
    let (first, last) = (answer(lo), answer(hi));
    if first == last {
        out.push((lo, hi, first));
        return;
    }
    let (mut below, mut above) = (lo, hi);
    while above - below > 1 {
        let middle = below + (above - below) / 2;
        if answer(middle) == first {
            below = middle;
        } else {
            above = middle;
        }
    }
    out.push((lo, below, first));
    out.push((above, hi, last));
}

fn collect(pieces: Vec<(u64, u64, Answer)>) -> Ranges {
    let mut ranges = Ranges::default();
    for (lo, hi, answer) in pieces {
        let side = match answer {
            Some(true) => &mut ranges.holds,
            Some(false) => &mut ranges.fails,
            None => continue,
        };
        match side.last_mut() {
            Some(last) if last.1.checked_add(1) == Some(lo) => last.1 = hi,
            _ => side.push((lo, hi)),
        }
    }
    ranges
}

/// The values of the attribute of a `Fuzzy` condition on which it holds.
///
/// # Errors
///
/// The evaluator's reason when the membership points are invalid.
pub(crate) fn fuzzy(condition: &Condition, points: &[(f64, f64)]) -> Result<Ranges, String> {
    let at = |x: u64| {
        condition.evaluate(&Point {
            attribute: Some(x),
            time: None,
        })
    };
    at(0).map_err(|e| e.to_string())?;
    // Between two neighbouring points the membership is a straight line, so
    // the test changes at most once.
    let mut cuts: Vec<u64> = vec![0];
    for (x, _) in points {
        if *x > 0.0 && *x < 9_007_199_254_740_992.0 {
            // Exact: a non-negative integer below 2^53.
            cuts.push(x.floor() as u64);
            cuts.push(x.ceil() as u64);
        } else if *x >= 9_007_199_254_740_992.0 {
            return Err("a membership point is not below 2^53".to_string());
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    let answer = |x: u64| at(x).ok();
    let mut pieces = Vec::new();
    for pair in cuts.windows(2) {
        // `[a, b)`: b starts the next piece.
        if let [a, b] = pair {
            bisect(*a, b - 1, &answer, &mut pieces);
        }
    }
    if let Some(last) = cuts.last() {
        bisect(*last, u64::MAX, &answer, &mut pieces);
    }
    Ok(collect(pieces))
}

/// The Unix times, from 1970 to the end of the year 9999, at which a
/// `Temporal` condition holds.
///
/// # Errors
///
/// When the value is not a monotone function of time (a rate of -100 % or
/// less), or not a number.
pub(crate) fn temporal(
    base_value: f64,
    reference_time: i64,
    rate: f64,
    operator: legalis_core::ComparisonOp,
    target_value: f64,
) -> Result<Ranges, String> {
    use legalis_core::ComparisonOp as Op;
    if !(base_value.is_finite() && rate.is_finite() && target_value.is_finite()) {
        return Err("its parameters are not finite numbers".to_string());
    }
    if rate <= -1.0 {
        return Err("a rate of -100 % or less has no defined value over time".to_string());
    }
    let pieces_of = |operator: Op| {
        let condition = Condition::Temporal {
            base_value,
            reference_time,
            rate,
            operator,
            target_value,
        };
        let at = move |t: u64| {
            condition
                .evaluate(&Point {
                    attribute: None,
                    time: i64::try_from(t).ok(),
                })
                .ok()
        };
        // The value is monotone, so it leaves the finite numbers at most at
        // one end; inside the finite part an ordering changes at most once.
        let defined = |t: u64| Some(at(t).is_some());
        let mut parts = Vec::new();
        bisect(0, LAST_SECOND, &defined, &mut parts);
        let mut pieces = Vec::new();
        for (lo, hi, is_defined) in parts {
            if is_defined == Some(true) {
                bisect(lo, hi, &at, &mut pieces);
            }
        }
        collect(pieces)
    };
    Ok(match operator {
        Op::Equal | Op::NotEqual => {
            // Equal is "at least and at most"; both are monotone.
            let at_least = pieces_of(Op::GreaterOrEqual);
            let at_most = pieces_of(Op::LessOrEqual);
            let equal = intersect(&at_least.holds, &at_most.holds);
            let mut unequal = at_least.fails;
            unequal.extend(at_most.fails);
            unequal.sort_unstable();
            if operator == Op::Equal {
                Ranges {
                    holds: equal,
                    fails: unequal,
                }
            } else {
                Ranges {
                    holds: unequal,
                    fails: equal,
                }
            }
        }
        ordering => pieces_of(ordering),
    })
}

fn intersect(a: &[(u64, u64)], b: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for (a_lo, a_hi) in a {
        for (b_lo, b_hi) in b {
            let (lo, hi) = ((*a_lo).max(*b_lo), (*a_hi).min(*b_hi));
            if lo <= hi {
                out.push((lo, hi));
            }
        }
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::ComparisonOp as Op;

    #[test]
    fn a_trapezoid_has_one_range() {
        let points = vec![(10.0, 0.0), (20.0, 1.0), (30.0, 1.0), (50.0, 0.0)];
        let condition = Condition::Fuzzy {
            attribute: "x".to_string(),
            membership_points: points.clone(),
            min_membership: 0.5,
        };
        let ranges = fuzzy(&condition, &points).unwrap();
        assert_eq!(ranges.holds, vec![(15, 40)]);
        assert_eq!(ranges.fails, vec![(0, 14), (41, u64::MAX)]);
    }

    #[test]
    fn growth_crosses_its_target_once() {
        // 100 at 1970, +10 % a year: 121 after exactly two years.
        let two_years = 2 * 31_557_600;
        let ranges = temporal(100.0, 0, 0.1, Op::GreaterOrEqual, 121.0).unwrap();
        let (start, end) = ranges.holds[0];
        assert!(start.abs_diff(two_years) <= 1, "{start}");
        assert_eq!(ranges.fails, vec![(0, start - 1)]);
        // From then on, until the value overflows after some 7000 years.
        assert!(end > 200_000_000_000 && end < LAST_SECOND);
        assert!(temporal(100.0, 0, -1.0, Op::Equal, 0.0).is_err());
    }

    #[test]
    fn an_overflowing_value_is_neither_true_nor_false() {
        let ranges = temporal(1e300, 0, 10.0, Op::GreaterThan, 5.0).unwrap();
        assert!(ranges.holds[0].1 < LAST_SECOND && ranges.fails.is_empty());
    }
}
