//! Contradictions between statutes, decided exactly.
//!
//! Two statutes **contradict** when
//!
//! 1. their effects conflict: the same effect description with the effect
//!    types Grant and Revoke (a right given and taken away), or Obligation
//!    and Prohibition (a duty to do and a duty not to do the same thing);
//!    and
//! 2. there is a context in which **both apply** in the sense of
//!    [`crate::applicability::assess`]: the current date lies in both
//!    periods of validity, every precondition of both statutes evaluates to
//!    true and every exception of both evaluates to false.
//!
//! Point 2 is decided exactly by the model enumeration of
//! [`crate::quantum::entailment`]: it evaluates both statutes in one
//! representative context from every class of contexts their atoms cannot
//! tell apart, so `age >= 18` and `age >= 21` overlap (witness: an age of
//! at least 21) while `age < 18` and `age >= 21` do not. A contradiction
//! carries the witness context in its description.
//!
//! Statutes whose conditions the procedure does not decide (`Pattern`,
//! `Calculation`, `Threshold`, `Fuzzy` and `Temporal` atoms, nesting deeper
//! than 100 levels, or more than
//! [`crate::quantum::entailment::MAX_ENTAILMENT_MODELS`] representative
//! contexts) are listed in [`ContradictionReport::undecided`]; they are
//! neither reported as contradicting nor assumed consistent.
//!
//! Discretionary logic is not evaluated, as in
//! [`crate::applicability::assess`].

use crate::quantum::entailment::{Conjunction, joint_model};
use crate::{Condition, Contradiction, ContradictionType, Effect, EffectType, ErrorSeverity};
use crate::{Statute, TemporalValidity};

/// A pair of statutes with conflicting effects whose joint applicability
/// could not be decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndecidedPair {
    /// The first statute's id.
    pub statute_a_id: String,
    /// The second statute's id.
    pub statute_b_id: String,
    /// Why the procedure did not decide the pair.
    pub reason: String,
}

/// The result of [`analyze_contradictions`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ContradictionReport {
    /// Pairs that contradict, each with a witness context in its
    /// description.
    pub contradictions: Vec<Contradiction>,
    /// Pairs with conflicting effects whose overlap was not decided.
    pub undecided: Vec<UndecidedPair>,
}

/// Whether two effects conflict (see the [module documentation](self)).
#[must_use]
pub fn effects_conflict(a: &Effect, b: &Effect) -> bool {
    use EffectType::{Grant, Obligation, Prohibition, Revoke};
    a.description == b.description
        && matches!(
            (&a.effect_type, &b.effect_type),
            (Grant, Revoke)
                | (Revoke, Grant)
                | (Obligation, Prohibition)
                | (Prohibition, Obligation)
        )
}

/// The period of validity as a condition on the current date (both ends
/// included, as in [`TemporalValidity::is_active`]).
fn validity_condition(v: &TemporalValidity) -> Option<Condition> {
    if v.effective_date.is_none() && v.expiry_date.is_none() {
        None
    } else {
        Some(Condition::DateRange {
            start: v.effective_date,
            end: v.expiry_date,
        })
    }
}

/// `applies(statute)` as a conjunction of literals.
fn applies<'a>(statute: &'a Statute, validity: Option<&'a Condition>) -> Conjunction<'a> {
    let mut positive: Vec<&Condition> = statute.preconditions.iter().collect();
    positive.extend(validity);
    Conjunction {
        positive,
        negative: statute.exceptions.iter().map(|e| &e.condition).collect(),
    }
}

/// Whether two statutes can apply in one context: `Ok(Some(witness))` with
/// a description of such a context, `Ok(None)` when they never apply
/// together.
///
/// # Errors
///
/// A description of why the overlap is not decided (see the
/// [module documentation](self)).
pub fn joint_applicability(a: &Statute, b: &Statute) -> Result<Option<String>, String> {
    let va = validity_condition(&a.temporal_validity);
    let vb = validity_condition(&b.temporal_validity);
    let ca = applies(a, va.as_ref());
    let cb = applies(b, vb.as_ref());
    joint_model(&[&ca, &cb]).map_err(|e| e.to_string())
}

/// Like [`joint_applicability`], but the context's date is fixed to `date`:
/// whether the two statutes can apply together on that day. The periods of
/// validity are not consulted (the caller has already selected statutes in
/// force on `date`); the witness carries `date` as the current date.
pub(crate) fn joint_applicability_on(
    a: &Statute,
    b: &Statute,
    date: chrono::NaiveDate,
) -> Result<Option<String>, String> {
    let day = Condition::DateRange {
        start: Some(date),
        end: Some(date),
    };
    let mut ca = applies(a, None);
    let mut cb = applies(b, None);
    ca.positive.push(&day);
    cb.positive.push(&day);
    joint_model(&[&ca, &cb]).map_err(|e| e.to_string())
}

/// Finds every pair of statutes that contradict (see the
/// [module documentation](self)).
///
/// ```
/// use legalis_core::contradiction::analyze_contradictions;
/// use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
///
/// let grant = Statute::new("g", "Grant", Effect::new(EffectType::Grant, "Voting"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
/// let revoke = Statute::new("r", "Revoke", Effect::new(EffectType::Revoke, "Voting"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
/// let minors = Statute::new("m", "Minors", Effect::new(EffectType::Revoke, "Voting"))
///     .with_precondition(Condition::age(ComparisonOp::LessThan, 18));
///
/// let report = analyze_contradictions(&[grant, revoke, minors]);
/// assert_eq!(report.contradictions.len(), 1);
/// assert_eq!(report.contradictions[0].statute_b_id, "r");
/// assert!(report.undecided.is_empty());
/// ```
#[must_use]
pub fn analyze_contradictions(statutes: &[Statute]) -> ContradictionReport {
    let mut report = ContradictionReport::default();
    for (i, a) in statutes.iter().enumerate() {
        for b in statutes.iter().skip(i + 1) {
            if !effects_conflict(&a.effect, &b.effect) {
                continue;
            }
            match joint_applicability(a, b) {
                Ok(Some(witness)) => {
                    let identical =
                        a.preconditions == b.preconditions && a.exceptions == b.exceptions;
                    let contradiction_type = if identical {
                        ContradictionType::IdenticalConditionsConflictingEffects
                    } else {
                        ContradictionType::ConflictingEffects
                    };
                    report.contradictions.push(Contradiction {
                        statute_a_id: a.id.clone(),
                        statute_b_id: b.id.clone(),
                        contradiction_type,
                        description: format!(
                            "Statute '{}' ({:?}) and '{}' ({:?}) both apply to '{}' in the context: {}",
                            a.id,
                            a.effect.effect_type,
                            b.id,
                            b.effect.effect_type,
                            a.effect.description,
                            witness
                        ),
                        severity: ErrorSeverity::Critical,
                    });
                }
                Ok(None) => {}
                Err(reason) => report.undecided.push(UndecidedPair {
                    statute_a_id: a.id.clone(),
                    statute_b_id: b.id.clone(),
                    reason,
                }),
            }
        }
    }
    report
}

#[cfg(test)]
mod tests;
