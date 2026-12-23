//! Whether one statute subsumes another.
//!
//! Statute `A` **subsumes** statute `B` when, wherever `B` applies, `A`
//! applies too, with the same legal consequence:
//!
//! 1. **Same effect**: equal effect type, description and parameters.
//! 2. **Jurisdiction**: `A` has no jurisdiction (it is not limited to one),
//!    or the same jurisdiction as `B`.
//! 3. **Applicability**: `applies(B) ⊨ applies(A)`, where `applies(S)` is
//!    the definition of [`crate::applicability::assess`]: the current date
//!    lies in the period of validity (when `S` has one), every precondition
//!    evaluates to true, and every exception evaluates to false.
//!
//! Point 3 is decided exactly by the entailment procedure of
//! [`crate::quantum::entailment`], which enumerates one representative
//! context from every class of contexts the atoms of both statutes cannot
//! tell apart and evaluates both statutes there with this crate's
//! evaluation engine. It therefore knows that `age >= 21` implies
//! `age >= 18` and not the reverse, that `income < 50_000` implies
//! `income <= 60_000`, and how periods of validity nest. `Custom`
//! conditions are uninterpreted propositions (equal descriptions, same
//! proposition).
//!
//! Conditions whose answers are not finitely partitioned (`Pattern`,
//! `Calculation`, `Threshold`, `Fuzzy`, `Temporal`), nesting deeper than
//! 100 levels and problems with more than
//! [`crate::quantum::entailment::MAX_ENTAILMENT_MODELS`] representative
//! contexts are not decided: [`check_subsumption`] reports
//! [`SubsumptionError`], and [`crate::Statute::subsumes`] answers `false`
//! (subsumption not established).
//!
//! Discretionary logic (`discretion_logic`) is not evaluated, as in
//! [`crate::applicability::assess`]: the decision is about when a statute
//! applies mechanically.

use crate::quantum::QuantumError;
use crate::quantum::entailment::{Conjunction, decide_conjunctions};
use crate::{Condition, Statute};

/// The outcome of [`check_subsumption`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subsumption {
    /// The first statute subsumes the second.
    Subsumes,
    /// The first statute does not subsume the second.
    DoesNotSubsume(NotSubsumedReason),
}

impl Subsumption {
    /// Whether subsumption holds.
    #[must_use]
    pub fn holds(&self) -> bool {
        matches!(self, Self::Subsumes)
    }
}

/// Why a statute does not subsume another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotSubsumedReason {
    /// The effects differ (type, description or parameters).
    DifferentEffect,
    /// The first statute is limited to a jurisdiction the second is not in.
    DifferentJurisdiction,
    /// A context in which the second statute applies and the first does
    /// not, described for people.
    Counterexample(String),
}

/// Subsumption could not be decided.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubsumptionError {
    /// A condition kind, the nesting depth or the size of the problem is
    /// outside what the exact procedure decides.
    #[error("subsumption is not decided: {0}")]
    Undecidable(String),
}

impl From<QuantumError> for SubsumptionError {
    fn from(err: QuantumError) -> Self {
        Self::Undecidable(err.to_string())
    }
}

/// The literal form of `applies(statute)`. `validity` holds the date-range
/// condition built from the period of validity, if any.
fn applicability<'a>(statute: &'a Statute, validity: Option<&'a Condition>) -> Conjunction<'a> {
    let mut positive: Vec<&Condition> = statute.preconditions.iter().collect();
    positive.extend(validity);
    Conjunction {
        positive,
        negative: statute.exceptions.iter().map(|e| &e.condition).collect(),
    }
}

/// The period of validity as a condition on the current date
/// ([`crate::TemporalValidity::is_active`] and `DateRange` both include
/// their bounds).
fn validity_condition(statute: &Statute) -> Option<Condition> {
    let v = &statute.temporal_validity;
    if v.effective_date.is_none() && v.expiry_date.is_none() {
        None
    } else {
        Some(Condition::DateRange {
            start: v.effective_date,
            end: v.expiry_date,
        })
    }
}

/// Whether wherever `narrow`'s preconditions hold and its exceptions do
/// not, `wide`'s do too, comparing only preconditions and exceptions:
/// effects, jurisdictions and periods of validity are ignored (a later
/// effective date does not make a statute more specific). This is the "is
/// more specific than" relation of lex specialis.
///
/// # Errors
///
/// [`SubsumptionError::Undecidable`] when the conditions are outside what
/// the exact procedure decides (see the module documentation).
pub(crate) fn applicability_entails(
    narrow: &Statute,
    wide: &Statute,
) -> Result<bool, SubsumptionError> {
    let check = decide_conjunctions(&applicability(narrow, None), &applicability(wide, None))?;
    Ok(check.entailed)
}

/// Decides whether `general` subsumes `specific` (see the
/// [module documentation](self)).
///
/// ```
/// use legalis_core::subsumption::{check_subsumption, Subsumption};
/// use legalis_core::{ComparisonOp, Condition, Effect, Statute};
///
/// let adults = Statute::new("a", "Adults", Effect::grant("Vote"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
/// let over_21 = Statute::new("b", "Over 21", Effect::grant("Vote"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
/// assert_eq!(check_subsumption(&adults, &over_21)?, Subsumption::Subsumes);
/// assert!(!check_subsumption(&over_21, &adults)?.holds());
/// # Ok::<(), legalis_core::subsumption::SubsumptionError>(())
/// ```
///
/// # Errors
///
/// [`SubsumptionError::Undecidable`] when the applicability part cannot be
/// decided exactly (see the module documentation). The effect and
/// jurisdiction checks come first, so a statute with another effect is
/// reported as not subsuming even when its conditions are undecidable.
pub fn check_subsumption(
    general: &Statute,
    specific: &Statute,
) -> Result<Subsumption, SubsumptionError> {
    if general.effect != specific.effect {
        return Ok(Subsumption::DoesNotSubsume(
            NotSubsumedReason::DifferentEffect,
        ));
    }
    if general.jurisdiction.is_some() && general.jurisdiction != specific.jurisdiction {
        return Ok(Subsumption::DoesNotSubsume(
            NotSubsumedReason::DifferentJurisdiction,
        ));
    }
    let general_validity = validity_condition(general);
    let specific_validity = validity_condition(specific);
    let check = decide_conjunctions(
        &applicability(specific, specific_validity.as_ref()),
        &applicability(general, general_validity.as_ref()),
    )?;
    if check.entailed {
        Ok(Subsumption::Subsumes)
    } else {
        Ok(Subsumption::DoesNotSubsume(
            NotSubsumedReason::Counterexample(check.counterexample.unwrap_or_default()),
        ))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod analyzer_tests;
