//! What a change does to a population that the caller knows.
//!
//! A diff says nothing about how many people are affected: that takes data.
//! The functions of this module count in a population the caller supplies, a
//! census extract or a simulated one. The result says something about other
//! people only as far as the population represents them.

use super::eligibility::Literal;
use super::{ConditionImpact, SemanticDiff, analyze_semantic_diff, literals_of};
use crate::{ChangeTarget, DiffResult};
use legalis_core::applicability::{Applicability, assess};
use legalis_core::{Effect, EffectType, EvaluationContext, Statute, StatuteException};

/// How many members of a population two versions of a statute apply to.
///
/// Those whose facts do not decide one of the versions are in
/// [`Self::undetermined`] and in no other count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PopulationChange {
    /// Members of the population.
    pub population: usize,
    /// Members for whom at least one version is not decided.
    pub undetermined: usize,
    /// Members the old version applies to.
    pub eligible_before: usize,
    /// Members the new version applies to.
    pub eligible_after: usize,
    /// Members only the new version applies to.
    pub gained: usize,
    /// Members only the old version applies to.
    pub lost: usize,
}

impl PopulationChange {
    /// The change of the number of eligible members in percent of the number
    /// before. `None` when nobody was eligible before: then there is no such
    /// percentage.
    #[must_use]
    pub fn percent(&self) -> Option<f64> {
        (self.eligible_before > 0).then(|| {
            (self.eligible_after as f64 - self.eligible_before as f64) / self.eligible_before as f64
                * 100.0
        })
    }
}

/// Counts whom of `population` two versions of a statute apply to.
///
/// # Examples
///
/// ```
/// use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, Statute};
/// use legalis_diff::semantic::measure_population_change;
///
/// let from = |age| {
///     Statute::new("law", "Law", Effect::grant("Pension"))
///         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, age))
/// };
/// // One person of every age from 0 to 99.
/// let population: Vec<_> = (0..100)
///     .map(|age: u32| {
///         AttributeBasedContext::new([("age".to_string(), age.to_string())].into())
///     })
///     .collect();
/// let change = measure_population_change(&from(65), &from(60), &population);
/// assert_eq!((change.eligible_before, change.eligible_after), (35, 40));
/// assert_eq!((change.gained, change.lost), (5, 0));
/// ```
pub fn measure_population_change<C: EvaluationContext>(
    old: &Statute,
    new: &Statute,
    population: &[C],
) -> PopulationChange {
    let mut change = PopulationChange {
        population: population.len(),
        undetermined: 0,
        eligible_before: 0,
        eligible_after: 0,
        gained: 0,
        lost: 0,
    };
    let applies = |statute: &Statute, member: &C| match assess(statute, member) {
        Applicability::Applies => Some(true),
        Applicability::DoesNotApply(_) => Some(false),
        Applicability::Undetermined(_) => None,
    };
    for member in population {
        let (Some(before), Some(after)) = (applies(old, member), applies(new, member)) else {
            change.undetermined += 1;
            continue;
        };
        change.eligible_before += usize::from(before);
        change.eligible_after += usize::from(after);
        change.gained += usize::from(after && !before);
        change.lost += usize::from(before && !after);
    }
    change
}

/// As [`analyze_semantic_diff`], with the
/// [`estimated_population_change`](ConditionImpact::estimated_population_change)
/// of every changed precondition counted in `population`.
///
/// # Errors
///
/// As [`crate::diff`].
pub fn analyze_semantic_diff_with_population<C: EvaluationContext>(
    old: &Statute,
    new: &Statute,
    population: &[C],
) -> DiffResult<SemanticDiff> {
    let mut analysis = analyze_semantic_diff(&crate::diff(old, new)?);
    let changes = analysis.structural_diff.changes.iter();
    let changes = changes.filter(|c| matches!(c.target, ChangeTarget::Precondition { .. }));
    let impacts = &mut analysis.relaxation_metrics.per_condition_impact;
    for (change, impact) in changes.zip(impacts.iter_mut()) {
        if let Some((before, after)) = literals_of(change) {
            measure(impact, &before, &after, population);
        }
    }
    Ok(analysis)
}

fn measure<C: EvaluationContext>(
    impact: &mut ConditionImpact,
    before: &[Literal],
    after: &[Literal],
    population: &[C],
) {
    let on_its_own = |literals: &[Literal]| {
        let mut statute = Statute::new("requirement", "", Effect::new(EffectType::Grant, ""));
        for literal in literals {
            let condition = literal.condition.clone();
            if literal.holds {
                statute.preconditions.push(condition);
            } else {
                let exception = StatuteException::new("", "", condition);
                statute.exceptions.push(exception);
            }
        }
        statute
    };
    let change = measure_population_change(&on_its_own(before), &on_its_own(after), population);
    if let Some(percent) = change.percent() {
        impact.estimated_population_change = percent;
    }
}
