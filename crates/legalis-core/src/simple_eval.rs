//! Leaf evaluation for [`Condition::evaluate_simple`] over an
//! [`AttributeBasedContext`], and the fuzzy membership function shared by
//! every evaluator.
//!
//! Every condition variant reads named attributes of the context. The keys
//! are the same that the `EvaluationContext` implementation of
//! `AttributeBasedContext` reads, so `evaluate_simple` and `evaluate` agree
//! wherever both can decide:
//!
//! | Condition | Attribute(s) |
//! |---|---|
//! | `Age`, `Income` | `age`, `income` |
//! | `ResidencyDuration` | `residency_months` |
//! | `DateRange` | `current_date` (`YYYY-MM-DD`) |
//! | `Temporal` | `current_timestamp` (Unix seconds) |
//! | `Geographic` | `region.<type>` (`region.country`, `region.state`, ...: a comma-separated list of region ids); the untyped `region` list only when no `region.<type>` key exists |
//! | `EntityRelationship` | `relationship.<type>` (`relationship.spouse`, ...: a comma-separated list of target ids, non-empty when no target is named); the untyped `relationship` list only when no `relationship.<type>` key exists |
//! | `Duration` | `duration_days`, `duration_weeks`, `duration_months`, `duration_years` |
//! | `Percentage` | `percentage_<context>` |
//! | `SetMembership`, `Pattern`, `Threshold`, `Fuzzy` | the named attribute(s) |
//!
//! A missing attribute is [`ConditionError::MissingAttribute`] and a value
//! that does not parse is [`ConditionError::TypeMismatch`]: neither is ever
//! read as `true` or `false`. `evaluate` agrees: when the list a
//! `Geographic` or `EntityRelationship` condition consults is absent (the
//! `region.<type>` / `relationship.<type>` key, or the untyped key),
//! `EvaluationContext::try_check_geographic` /
//! `try_check_relationship` answer `None` and `evaluate` reports
//! `EvaluationError::MissingContext`, also under `Not`, where
//! `evaluate_simple` reports the missing attribute.
//!
//! The typed keys are the six `region.<type>` and six `relationship.<type>`
//! keys of the region and relationship types; a key with another suffix
//! (`region.prefecture`) is an ordinary attribute and does not switch a
//! context to typed lists.

use chrono::NaiveDate;

use crate::{
    AttributeBasedContext, ComparisonOp, ConditionError, DurationUnit, RegionType, RelationshipType,
};

fn get<'a>(ctx: &'a AttributeBasedContext, key: &str) -> Result<&'a String, ConditionError> {
    ctx.attributes
        .get(key)
        .ok_or_else(|| ConditionError::MissingAttribute {
            key: key.to_string(),
        })
}

fn parse<T: std::str::FromStr>(
    ctx: &AttributeBasedContext,
    key: &str,
    expected: &str,
) -> Result<T, ConditionError> {
    let raw = get(ctx, key)?;
    raw.parse::<T>().map_err(|_| ConditionError::TypeMismatch {
        expected: expected.to_string(),
        actual: raw.clone(),
    })
}

/// A finite `f64` attribute.
pub(crate) fn finite_attr(ctx: &AttributeBasedContext, key: &str) -> Result<f64, ConditionError> {
    let v: f64 = parse(ctx, key, "finite number")?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(ConditionError::TypeMismatch {
            expected: "finite number".to_string(),
            actual: v.to_string(),
        })
    }
}

/// Rejects a non-finite computed value instead of comparing it.
pub(crate) fn finite_result(value: f64, what: &str) -> Result<f64, ConditionError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(ConditionError::TypeMismatch {
            expected: format!("finite {what}"),
            actual: value.to_string(),
        })
    }
}

/// The attribute key read for a duration unit.
pub(crate) fn duration_key(unit: DurationUnit) -> &'static str {
    match unit {
        DurationUnit::Days => "duration_days",
        DurationUnit::Weeks => "duration_weeks",
        DurationUnit::Months => "duration_months",
        DurationUnit::Years => "duration_years",
    }
}

pub(crate) fn date_range(
    ctx: &AttributeBasedContext,
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
) -> Result<bool, ConditionError> {
    let raw = get(ctx, "current_date")?;
    let today =
        NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| ConditionError::TypeMismatch {
            expected: "date (YYYY-MM-DD)".to_string(),
            actual: raw.clone(),
        })?;
    Ok(start.is_none_or(|s| today >= s) && end.is_none_or(|e| today <= e))
}

pub(crate) fn geographic(
    ctx: &AttributeBasedContext,
    region_type: RegionType,
    region_id: &str,
) -> Result<bool, ConditionError> {
    let get = |k: &str| ctx.attributes.get(k).cloned();
    crate::trait_impls::region_lookup(&get, region_type, region_id)
        .map_err(|key| ConditionError::MissingAttribute { key })
}

pub(crate) fn relationship(
    ctx: &AttributeBasedContext,
    relationship_type: RelationshipType,
    target: Option<&str>,
) -> Result<bool, ConditionError> {
    let get = |k: &str| ctx.attributes.get(k).cloned();
    crate::trait_impls::relationship_lookup(&get, relationship_type, target)
        .map_err(|key| ConditionError::MissingAttribute { key })
}

pub(crate) fn duration(
    ctx: &AttributeBasedContext,
    operator: ComparisonOp,
    value: u32,
    unit: DurationUnit,
) -> Result<bool, ConditionError> {
    let d: u32 = parse(ctx, duration_key(unit), "u32")?;
    Ok(operator.compare_u32(d, value))
}

pub(crate) fn percentage(
    ctx: &AttributeBasedContext,
    operator: ComparisonOp,
    value: u32,
    context: &str,
) -> Result<bool, ConditionError> {
    let p: u32 = parse(ctx, &format!("percentage_{context}"), "u32")?;
    Ok(operator.compare_u32(p, value))
}

pub(crate) fn set_membership(
    ctx: &AttributeBasedContext,
    attribute: &str,
    values: &[String],
    negated: bool,
) -> Result<bool, ConditionError> {
    let v = get(ctx, attribute)?;
    let member = values.contains(v);
    Ok(member != negated)
}

pub(crate) fn threshold(
    ctx: &AttributeBasedContext,
    attributes: &[(String, f64)],
    operator: ComparisonOp,
    value: f64,
) -> Result<bool, ConditionError> {
    let mut total = 0.0;
    for (name, multiplier) in attributes {
        total += finite_attr(ctx, name)? * multiplier;
    }
    Ok(operator.compare_f64(finite_result(total, "threshold sum")?, value))
}

pub(crate) fn fuzzy(
    ctx: &AttributeBasedContext,
    attribute: &str,
    points: &[(f64, f64)],
    min_membership: f64,
) -> Result<bool, ConditionError> {
    let x = finite_attr(ctx, attribute)?;
    let degree =
        fuzzy_membership(points, x).map_err(|message| ConditionError::Custom { message })?;
    Ok(degree >= min_membership)
}

pub(crate) fn temporal(
    ctx: &AttributeBasedContext,
    base_value: f64,
    reference_time: i64,
    rate: f64,
    operator: ComparisonOp,
    target_value: f64,
) -> Result<bool, ConditionError> {
    let now: i64 = parse(ctx, "current_timestamp", "Unix timestamp (i64 seconds)")?;
    let value = temporal_value(base_value, reference_time, rate, now)
        .map_err(|message| ConditionError::Custom { message })?;
    Ok(operator.compare_f64(value, target_value))
}

/// The value of a `Temporal` condition at `now`:
/// `base_value * (1 + rate) ^ years_elapsed`. A non-finite result is an
/// error.
pub(crate) fn temporal_value(
    base_value: f64,
    reference_time: i64,
    rate: f64,
    now: i64,
) -> Result<f64, String> {
    let elapsed_years =
        (i128::from(now) - i128::from(reference_time)) as f64 / (365.25 * 24.0 * 3600.0);
    let value = base_value * (1.0 + rate).powf(elapsed_years);
    if value.is_finite() {
        Ok(value)
    } else {
        Err(format!(
            "temporal value is not finite (base {base_value}, rate {rate}, {elapsed_years} years)"
        ))
    }
}

/// Validates the parameters of a `Composite` condition (the meaning every
/// evaluator, exporter and validator of the crate gives it):
///
/// - at least one weighted condition: an empty `Composite` states nothing
///   and is an error, not a vacuous truth (as an empty
///   [`crate::ConditionBuilder`] is);
/// - every weight finite and not negative (`-0.0` counts as zero): the
///   variant sums the weights of the satisfied conditions, and its
///   documentation reads them as positive (typically in `[0, 1]`); a
///   negative weight would make satisfying a condition lower the score;
/// - the sum of all weights finite: with weights that are not negative,
///   every partial sum the evaluator forms is then finite too (rounded
///   addition is monotone), so the score is never infinite;
/// - the threshold finite (any finite value; a threshold of at most 0 is
///   reached by every score, so such a `Composite` holds whenever its
///   conditions can be evaluated).
///
/// # Errors
///
/// A message naming the first problem.
pub(crate) fn validate_composite(
    conditions: &[(f64, Box<crate::Condition>)],
    threshold: f64,
) -> Result<(), String> {
    if conditions.is_empty() {
        return Err("a Composite condition without weighted conditions states nothing".to_string());
    }
    if !threshold.is_finite() {
        return Err(format!("Composite threshold {threshold} is not finite"));
    }
    let mut total = 0.0_f64;
    for (i, (weight, _)) in conditions.iter().enumerate() {
        if !weight.is_finite() {
            return Err(format!("Composite weight {i} ({weight}) is not finite"));
        }
        if *weight < 0.0 {
            return Err(format!(
                "Composite weight {i} ({weight}) is negative; weights must not be negative"
            ));
        }
        total += weight;
    }
    if !total.is_finite() {
        return Err(format!(
            "the Composite weights sum to {total}, which is not finite"
        ));
    }
    Ok(())
}

/// Whether a `Composite` whose satisfied conditions weigh `score` in total
/// reaches `threshold` (`score >= threshold` through
/// [`crate::numeric::approx_ge`], like every comparison of computed
/// values).
pub(crate) fn composite_holds(score: f64, threshold: f64) -> bool {
    crate::numeric::approx_ge(score, threshold)
}

/// Validates the parameters of a `Probabilistic` condition: the
/// probability and the threshold are finite and lie in `[0, 1]`.
///
/// # Errors
///
/// A message naming the first problem.
pub(crate) fn validate_probabilistic(probability: f64, threshold: f64) -> Result<(), String> {
    for (what, x) in [("probability", probability), ("threshold", threshold)] {
        if !x.is_finite() {
            return Err(format!("Probabilistic {what} {x} is not finite"));
        }
        if !(0.0..=1.0).contains(&x) {
            return Err(format!("Probabilistic {what} {x} is outside [0, 1]"));
        }
    }
    Ok(())
}

/// The value of a `Probabilistic` condition whose condition evaluated to
/// `satisfied`: the probability when it holds and 0 otherwise must reach
/// the threshold (through [`crate::numeric::approx_ge`]). With a threshold
/// of 0 the condition holds also when its condition is false.
pub(crate) fn probabilistic_holds(satisfied: bool, probability: f64, threshold: f64) -> bool {
    crate::numeric::approx_ge(if satisfied { probability } else { 0.0 }, threshold)
}

/// Validates a fuzzy membership function: every point finite, degrees in
/// `[0, 1]`, no two points at the same `x`.
///
/// # Errors
///
/// A message naming the first offending point.
pub(crate) fn validate_fuzzy_points(points: &[(f64, f64)]) -> Result<(), String> {
    for (i, (x, y)) in points.iter().enumerate() {
        if !x.is_finite() || !y.is_finite() {
            return Err(format!("fuzzy point {i} ({x}, {y}) is not finite"));
        }
        if !(0.0..=1.0).contains(y) {
            return Err(format!(
                "fuzzy point {i}: membership degree {y} is outside [0, 1]"
            ));
        }
    }
    let mut xs: Vec<f64> = points.iter().map(|(x, _)| *x).collect();
    xs.sort_by(f64::total_cmp);
    if let Some(w) = xs.windows(2).find(|w| w[0] == w[1]) {
        return Err(format!(
            "fuzzy membership function has two points at x = {}",
            w[0]
        ));
    }
    Ok(())
}

/// The membership degree at `x` by linear interpolation between the
/// points, constant beyond the first and last point; 0 for no points.
///
/// # Errors
///
/// When the points are invalid (see [`validate_fuzzy_points`]) or `x` is
/// not finite: interpolating between two points at the same `x` would
/// divide zero by zero.
pub(crate) fn fuzzy_membership(points: &[(f64, f64)], x: f64) -> Result<f64, String> {
    validate_fuzzy_points(points)?;
    if !x.is_finite() {
        return Err(format!("fuzzy input {x} is not finite"));
    }
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (Some(first), Some(last)) = (sorted.first(), sorted.last()) else {
        return Ok(0.0);
    };
    if x <= first.0 {
        return Ok(first.1);
    }
    if x >= last.0 {
        return Ok(last.1);
    }
    for w in sorted.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if x >= x0 && x <= x1 {
            // x0 < x1 strictly: duplicates were rejected above.
            let t = (x - x0) / (x1 - x0);
            return Ok(y0 + t * (y1 - y0));
        }
    }
    // Unreachable for sorted, distinct, finite points with first.0 < x < last.0.
    Err(format!("fuzzy input {x} falls between no two points"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_x_is_rejected_not_nan() {
        // Before 0.1.7: 0/0 = NaN and the membership test quietly failed.
        let pts = [(0.0, 0.0), (10.0, 0.2), (10.0, 0.8), (20.0, 1.0)];
        assert!(fuzzy_membership(&pts, 10.0).is_err());
        assert!(fuzzy_membership(&pts, 5.0).is_err());
    }

    #[test]
    fn interpolation() {
        let pts = [(20.0, 1.0), (0.0, 0.0)];
        assert_eq!(fuzzy_membership(&pts, 5.0), Ok(0.25));
        assert_eq!(fuzzy_membership(&pts, -1.0), Ok(0.0));
        assert_eq!(fuzzy_membership(&pts, 99.0), Ok(1.0));
        assert_eq!(fuzzy_membership(&[], 1.0), Ok(0.0));
        assert_eq!(fuzzy_membership(&[(3.0, 0.5)], 1.0), Ok(0.5));
        assert!(fuzzy_membership(&pts, f64::NAN).is_err());
        assert!(fuzzy_membership(&[(0.0, 1.5)], 0.0).is_err());
        assert!(fuzzy_membership(&[(f64::NAN, 0.5)], 0.0).is_err());
    }

    #[test]
    fn temporal_value_is_finite_or_an_error() {
        assert_eq!(temporal_value(100.0, 0, 0.0, 1_000_000), Ok(100.0));
        assert!(temporal_value(1e308, 0, 1e10, 1_000_000_000).is_err());
    }
}
