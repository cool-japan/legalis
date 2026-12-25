//! Condition coverage: which preconditions can be satisfied at all.
//!
//! A precondition is *covered* when some context satisfies it, *uncovered*
//! when none does, and *undecided* when the exact procedure of
//! [`crate::checks::logic`] does not decide it. Undecided preconditions are
//! listed in [`CoverageReport::undecided`] and counted neither as satisfiable
//! nor as unsatisfiable, and not as covered: [`CoverageInfo`] (whose shape is
//! fixed) shows them as uncovered, with `total_conditions` larger than the
//! sum of `satisfiable_conditions` and `unsatisfiable_conditions`.

use super::logic::{Decision, satisfiable};
use crate::CoverageInfo;
use legalis_core::{MAX_CONDITION_DEPTH, Statute};

/// A precondition whose satisfiability was not decided.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UndecidedCondition {
    /// The statute.
    pub statute_id: String,
    /// The precondition's index.
    pub index: usize,
    /// Why it was not decided.
    pub reason: String,
}

/// Coverage with the undecided preconditions.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CoverageReport {
    /// The 0.1.x coverage figures.
    pub coverage: CoverageInfo,
    /// The preconditions that were not decided.
    pub undecided: Vec<UndecidedCondition>,
}

enum Verdict {
    Satisfiable,
    Unsatisfiable,
    Undecided(String),
}

fn verdict(condition: &legalis_core::Condition) -> Verdict {
    if condition.exceeds_nesting(MAX_CONDITION_DEPTH) {
        return Verdict::Undecided(format!("nested deeper than {MAX_CONDITION_DEPTH} levels"));
    }
    match satisfiable(condition) {
        Decision::Yes { .. } => Verdict::Satisfiable,
        Decision::No { .. } => Verdict::Unsatisfiable,
        Decision::Undecided { reason } => Verdict::Undecided(reason),
    }
}

fn statute_part(statute: &Statute, report: &mut CoverageReport) {
    let mut covered = Vec::new();
    let mut uncovered = Vec::new();
    for (idx, condition) in statute.preconditions.iter().enumerate() {
        report.coverage.total_conditions += 1;
        match verdict(condition) {
            Verdict::Satisfiable => {
                report.coverage.satisfiable_conditions += 1;
                covered.push(idx);
            }
            Verdict::Unsatisfiable => {
                report.coverage.unsatisfiable_conditions += 1;
                uncovered.push(idx);
            }
            Verdict::Undecided(reason) => {
                uncovered.push(idx);
                report.undecided.push(UndecidedCondition {
                    statute_id: statute.id.clone(),
                    index: idx,
                    reason,
                });
            }
        }
    }
    if !covered.is_empty() {
        report
            .coverage
            .covered_conditions
            .entry(statute.id.clone())
            .or_default()
            .extend(covered);
    }
    if !uncovered.is_empty() {
        report
            .coverage
            .uncovered_conditions
            .entry(statute.id.clone())
            .or_default()
            .extend(uncovered);
    }
}

/// Coverage of every precondition of `statutes`.
#[must_use]
pub fn analyze(statutes: &[Statute]) -> CoverageReport {
    let mut report = CoverageReport::default();
    for statute in statutes {
        statute_part(statute, &mut report);
    }
    report.coverage.compute_percentage();
    report
}

/// [`analyze`] with one task per statute (feature `parallel`); the result is
/// the same as [`analyze`]'s.
#[cfg(feature = "parallel")]
#[must_use]
pub fn analyze_parallel(statutes: &[Statute]) -> CoverageReport {
    use rayon::prelude::*;
    let parts: Vec<CoverageReport> = statutes
        .par_iter()
        .map(|statute| {
            let mut part = CoverageReport::default();
            statute_part(statute, &mut part);
            part
        })
        .collect();
    let mut report = CoverageReport::default();
    for part in parts {
        let c = part.coverage;
        report.coverage.total_conditions += c.total_conditions;
        report.coverage.satisfiable_conditions += c.satisfiable_conditions;
        report.coverage.unsatisfiable_conditions += c.unsatisfiable_conditions;
        for (id, idx) in c.covered_conditions {
            report
                .coverage
                .covered_conditions
                .entry(id)
                .or_default()
                .extend(idx);
        }
        for (id, idx) in c.uncovered_conditions {
            report
                .coverage
                .uncovered_conditions
                .entry(id)
                .or_default()
                .extend(idx);
        }
        report.undecided.extend(part.undecided);
    }
    report.coverage.compute_percentage();
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    #[test]
    fn undecided_conditions_are_neither_satisfiable_nor_covered() {
        let s = Statute::new("s", "S", Effect::new(EffectType::Grant, "x"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
            .with_precondition(Condition::Calculation {
                formula: "a + b".to_string(),
                operator: ComparisonOp::GreaterThan,
                value: 1.0,
            });
        let report = analyze(&[s]);
        assert_eq!(report.coverage.total_conditions, 2);
        assert_eq!(report.coverage.satisfiable_conditions, 1);
        assert_eq!(report.coverage.unsatisfiable_conditions, 0);
        assert_eq!(report.undecided.len(), 1);
        assert_eq!(report.undecided[0].index, 1);
        assert!((report.coverage.coverage_percentage - 50.0).abs() < 1e-9);
    }
}
