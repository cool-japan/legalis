//! Whether a statute applies to a set of facts.
//!
//! [`assess`] is the one definition of "applies" used by
//! [`crate::autonomous_agents::ComplianceMonitorAgent::monitor`] and
//! [`crate::scenario_simulation::ScenarioSimulator::simulate`]:
//!
//! 1. **Temporal validity.** A statute with an effective or expiry date is
//!    in force only on the days [`crate::TemporalValidity::is_active`]
//!    accepts, judged on [`EvaluationContext::get_current_date`]. A statute
//!    with a date bound and a context without a current date is
//!    [`Applicability::Undetermined`].
//! 2. **Preconditions.** Every precondition is evaluated with
//!    [`Condition::evaluate`]. One that is definitely false settles the
//!    statute as [`Applicability::DoesNotApply`], even when another could
//!    not be decided (the same rule as
//!    [`crate::workflows::ComplianceVerifier::verify_action`]). Otherwise a
//!    precondition that could not be decided (a missing fact, a `Custom`
//!    condition) makes the statute [`Applicability::Undetermined`].
//! 3. **Exceptions.** When every precondition holds, an exception whose
//!    condition holds makes the statute [`Applicability::DoesNotApply`]. An
//!    exception that cannot be decided, with none that holds, makes it
//!    [`Applicability::Undetermined`].
//!
//! An undecidable statute is never assumed away in either direction.
//!
//! [`EntityContext`] and [`StateContext`] read facts from a
//! [`LegalEntity`] and from a digital-twin
//! [`crate::digital_twin::EntityState`] under the attribute conventions of
//! [`crate::AttributeBasedContext`], through the same lookups, so that one
//! set of facts gives the same [`Applicability`] in all three. A region or
//! relationship that a context does not know is undecided
//! ([`EvaluationContext::try_check_geographic`]), never "not in the region".

use crate::digital_twin::EntityState;
use crate::{
    Condition, DurationUnit, EvaluationContext, EvaluationError, LegalEntity, RegionType,
    RelationshipType, Statute,
};
use chrono::{DateTime, NaiveDate};

/// Why a statute does not apply.
#[derive(Debug, Clone, PartialEq)]
pub enum NotApplicableReason {
    /// The statute is not in force on the context's current date.
    NotInForce {
        /// The date the statute was judged on.
        date: NaiveDate,
    },
    /// A precondition is false.
    PreconditionFalse {
        /// Index into [`Statute::preconditions`].
        index: usize,
    },
    /// An exception applies.
    ExceptionApplies {
        /// The [`crate::StatuteException::id`] of the exception.
        exception_id: String,
    },
}

/// Outcome of [`assess`].
#[derive(Debug, Clone, PartialEq)]
pub enum Applicability {
    /// The statute is in force, every precondition holds and no exception
    /// applies.
    Applies,
    /// The statute definitely does not apply.
    DoesNotApply(NotApplicableReason),
    /// The facts do not decide the statute; each entry says what could not
    /// be decided.
    Undetermined(Vec<String>),
}

impl Applicability {
    /// Whether the statute applies.
    #[must_use]
    pub fn applies(&self) -> bool {
        matches!(self, Self::Applies)
    }

    /// Whether the facts could not decide the statute.
    #[must_use]
    pub fn is_undetermined(&self) -> bool {
        matches!(self, Self::Undetermined(_))
    }
}

/// Decides whether `statute` applies in `context` (see the
/// [module documentation](self) for the rules).
///
/// ```
/// use legalis_core::applicability::{assess, Applicability};
/// use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
/// use std::collections::HashMap;
///
/// let statute = Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
/// let adult = AttributeBasedContext::new(HashMap::from([("age".to_string(), "30".to_string())]));
/// let unknown = AttributeBasedContext::new(HashMap::new());
/// assert_eq!(assess(&statute, &adult), Applicability::Applies);
/// assert!(assess(&statute, &unknown).is_undetermined());
/// ```
pub fn assess<C: EvaluationContext + ?Sized>(statute: &Statute, context: &C) -> Applicability {
    let validity = &statute.temporal_validity;
    if validity.effective_date.is_some() || validity.expiry_date.is_some() {
        match context.get_current_date() {
            Some(date) => {
                if !validity.is_active(date) {
                    return Applicability::DoesNotApply(NotApplicableReason::NotInForce { date });
                }
            }
            None => {
                return Applicability::Undetermined(vec![format!(
                    "statute {} has a period of validity and the current date is unknown",
                    statute.id
                )]);
            }
        }
    }

    let mut undecided = Vec::new();
    for (index, condition) in statute.preconditions.iter().enumerate() {
        match evaluate(condition, context) {
            Ok(true) => {}
            Ok(false) => {
                return Applicability::DoesNotApply(NotApplicableReason::PreconditionFalse {
                    index,
                });
            }
            Err(e) => undecided.push(format!("precondition {index} ({condition}): {e}")),
        }
    }
    if !undecided.is_empty() {
        return Applicability::Undetermined(undecided);
    }

    for exception in &statute.exceptions {
        match evaluate(&exception.condition, context) {
            Ok(true) => {
                return Applicability::DoesNotApply(NotApplicableReason::ExceptionApplies {
                    exception_id: exception.id.clone(),
                });
            }
            Ok(false) => {}
            Err(e) => undecided.push(format!("exception {}: {e}", exception.id)),
        }
    }
    if undecided.is_empty() {
        Applicability::Applies
    } else {
        Applicability::Undetermined(undecided)
    }
}

/// [`Condition::evaluate`] through a possibly unsized context.
fn evaluate<C: EvaluationContext + ?Sized>(
    condition: &Condition,
    context: &C,
) -> Result<bool, EvaluationError> {
    condition.evaluate(&Unsized(context))
}

/// Lets an unsized context (`dyn EvaluationContext`) reach the generic
/// [`Condition::evaluate`].
pub(crate) struct Unsized<'a, C: EvaluationContext + ?Sized>(&'a C);

impl<'a, C: EvaluationContext + ?Sized> Unsized<'a, C> {
    pub(crate) fn new(context: &'a C) -> Self {
        Self(context)
    }
}

impl<C: EvaluationContext + ?Sized> EvaluationContext for Unsized<'_, C> {
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.0.get_attribute(key)
    }
    fn get_age(&self) -> Option<u32> {
        self.0.get_age()
    }
    fn get_income(&self) -> Option<u64> {
        self.0.get_income()
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        self.0.get_current_date()
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        self.0.get_current_timestamp()
    }
    fn check_geographic(&self, region_type: RegionType, region_id: &str) -> bool {
        self.0.check_geographic(region_type, region_id)
    }
    fn check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> bool {
        self.0.check_relationship(relationship_type, target_id)
    }
    fn get_residency_months(&self) -> Option<u32> {
        self.0.get_residency_months()
    }
    fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
        self.0.get_duration(unit)
    }
    fn get_percentage(&self, context: &str) -> Option<u32> {
        self.0.get_percentage(context)
    }
    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.0.evaluate_formula(formula)
    }
    fn try_check_geographic(&self, region_type: RegionType, region_id: &str) -> Option<bool> {
        self.0.try_check_geographic(region_type, region_id)
    }
    fn try_check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        self.0.try_check_relationship(relationship_type, target_id)
    }
    fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
        self.0.try_evaluate_formula(formula)
    }
}

/// The attribute conventions of [`crate::AttributeBasedContext`] over any
/// attribute lookup, so that every context of this module answers exactly
/// as `AttributeBasedContext` would for the same attributes.
fn conventional<F: Fn(&str) -> Option<String>>(get: &F) -> Conventional<'_, F> {
    Conventional { get }
}

struct Conventional<'a, F: Fn(&str) -> Option<String>> {
    get: &'a F,
}

impl<F: Fn(&str) -> Option<String>> Conventional<'_, F> {
    fn age(&self) -> Option<u32> {
        (self.get)("age").and_then(|v| v.parse().ok())
    }
    fn income(&self) -> Option<u64> {
        (self.get)("income").and_then(|v| v.parse().ok())
    }
    fn current_date(&self) -> Option<NaiveDate> {
        (self.get)("current_date").and_then(|v| NaiveDate::parse_from_str(&v, "%Y-%m-%d").ok())
    }
    fn current_timestamp(&self) -> Option<i64> {
        (self.get)("current_timestamp").and_then(|v| v.parse().ok())
    }
    /// `None` when the consulted list is absent.
    fn region(&self, region_type: RegionType, region_id: &str) -> Option<bool> {
        crate::trait_impls::region_lookup(self.get, region_type, region_id).ok()
    }
    /// `None` when the consulted list is absent.
    fn relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        crate::trait_impls::relationship_lookup(self.get, relationship_type, target_id).ok()
    }
    fn residency_months(&self) -> Option<u32> {
        (self.get)("residency_months").and_then(|v| v.parse().ok())
    }
    fn duration(&self, unit: DurationUnit) -> Option<u32> {
        let key = format!("duration_{:?}", unit).to_lowercase();
        (self.get)(&key).and_then(|v| v.parse().ok())
    }
    fn percentage(&self, context: &str) -> Option<u32> {
        (self.get)(&format!("percentage_{context}")).and_then(|v| v.parse().ok())
    }
    fn formula(&self, formula: &str) -> Result<f64, String> {
        crate::trait_impls::attribute_formula(self.get, formula)
    }
}

/// An [`EvaluationContext`] over a [`LegalEntity`], reading every fact from
/// the entity's attributes under the conventions of
/// [`crate::AttributeBasedContext`]: `age`, `income`, `current_date`
/// (`YYYY-MM-DD`), `current_timestamp`, the comma-separated lists
/// `region.<type>` / `relationship.<type>` (the untyped `region` /
/// `relationship` only when no typed key of that kind exists),
/// `residency_months`, `duration_<unit>`, `percentage_<context>`, and
/// formulas over numeric attributes. A region or relationship whose list
/// is absent is unknown ([`EvaluationContext::try_check_geographic`] and
/// [`EvaluationContext::try_check_relationship`] answer `None`), so
/// [`assess`] reports the statute as [`Applicability::Undetermined`].
pub struct EntityContext<'a, E: LegalEntity + ?Sized> {
    entity: &'a E,
}

impl<'a, E: LegalEntity + ?Sized> EntityContext<'a, E> {
    /// Wraps `entity`.
    pub fn new(entity: &'a E) -> Self {
        Self { entity }
    }
}

macro_rules! conventional_context {
    ($get:expr) => {
        fn get_attribute(&self, key: &str) -> Option<String> {
            ($get)(self, key)
        }
        fn get_age(&self) -> Option<u32> {
            let get = |k: &str| ($get)(self, k);
            conventional(&get).age()
        }
        fn get_income(&self) -> Option<u64> {
            let get = |k: &str| ($get)(self, k);
            conventional(&get).income()
        }
        fn get_residency_months(&self) -> Option<u32> {
            let get = |k: &str| ($get)(self, k);
            conventional(&get).residency_months()
        }
        fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
            let get = |k: &str| ($get)(self, k);
            conventional(&get).duration(unit)
        }
        fn get_percentage(&self, context: &str) -> Option<u32> {
            let get = |k: &str| ($get)(self, k);
            conventional(&get).percentage(context)
        }
        fn evaluate_formula(&self, formula: &str) -> Option<f64> {
            self.try_evaluate_formula(formula).ok()
        }
        fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
            let get = |k: &str| ($get)(self, k);
            conventional(&get).formula(formula)
        }
        fn check_geographic(&self, region_type: RegionType, region_id: &str) -> bool {
            self.try_check_geographic(region_type, region_id)
                .unwrap_or(false)
        }
        fn check_relationship(
            &self,
            relationship_type: RelationshipType,
            target_id: Option<&str>,
        ) -> bool {
            self.try_check_relationship(relationship_type, target_id)
                .unwrap_or(false)
        }
    };
}

impl<E: LegalEntity + ?Sized> EvaluationContext for EntityContext<'_, E> {
    conventional_context!(|s: &Self, k: &str| s.entity.get_attribute(k));

    fn get_current_date(&self) -> Option<NaiveDate> {
        let get = |k: &str| self.entity.get_attribute(k);
        conventional(&get).current_date()
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        let get = |k: &str| self.entity.get_attribute(k);
        conventional(&get).current_timestamp()
    }
    fn try_check_geographic(&self, region_type: RegionType, region_id: &str) -> Option<bool> {
        let get = |k: &str| self.entity.get_attribute(k);
        conventional(&get).region(region_type, region_id)
    }
    fn try_check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        let get = |k: &str| self.entity.get_attribute(k);
        conventional(&get).relationship(relationship_type, target_id)
    }
}

/// An [`EvaluationContext`] over a digital-twin
/// [`EntityState`].
///
/// Attributes follow the conventions of [`EntityContext`], with two
/// differences that use what a state records beyond attributes:
///
/// - **Relationships** are answered from the state's relationship map. The
///   map's keys are matched against the [`RelationshipType`] name as
///   `Debug` prints it (`"Spouse"`, `"Employment"`, ...) and, case-folded,
///   in snake case (`"spouse"`, `"parent_child"`, ...). With a target, the
///   target id must be listed under that type. When the map has no entry
///   for the type, the attribute lists `relationship.<type>` /
///   `relationship` answer as for [`EntityContext`]; when neither has one,
///   the relationship is unknown.
/// - **Time**: the current timestamp is the state's `timestamp` (Unix
///   seconds, set by
///   [`crate::scenario_simulation::SimulationParameter::Timestamp`]) and the
///   current date is its UTC calendar day, unless the attributes
///   `current_timestamp` / `current_date` give them.
pub struct StateContext<'a> {
    state: &'a EntityState,
}

impl<'a> StateContext<'a> {
    /// Wraps `state`.
    pub fn new(state: &'a EntityState) -> Self {
        Self { state }
    }

    fn timestamp(&self) -> Option<i64> {
        let get = |k: &str| self.state.get_attribute(k).cloned();
        conventional(&get)
            .current_timestamp()
            .or_else(|| i64::try_from(self.state.timestamp).ok())
    }
}

/// `Spouse` -> `spouse`, `ParentChild` -> `parent_child`.
pub(crate) fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

impl EvaluationContext for StateContext<'_> {
    conventional_context!(|s: &Self, k: &str| s.state.get_attribute(k).cloned());

    fn get_current_date(&self) -> Option<NaiveDate> {
        self.date()
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        self.timestamp()
    }
    fn try_check_geographic(&self, region_type: RegionType, region_id: &str) -> Option<bool> {
        let get = |k: &str| self.state.get_attribute(k).cloned();
        conventional(&get).region(region_type, region_id)
    }
    /// The relationship map when it has an entry for the type, else the
    /// attribute lists of [`EntityContext`]; unknown when neither has one.
    fn try_check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        let debug_name = format!("{relationship_type:?}");
        let snake = snake_case(&debug_name);
        let mut lists = self
            .state
            .get_relationships(&debug_name)
            .into_iter()
            .chain(self.state.get_relationships(&snake))
            .peekable();
        if lists.peek().is_some() {
            let mut any = false;
            for list in lists {
                match target_id {
                    Some(t) => {
                        if list.iter().any(|x| x == t) {
                            return Some(true);
                        }
                    }
                    None => any |= !list.is_empty(),
                }
            }
            return Some(any);
        }
        let get = |k: &str| self.state.get_attribute(k).cloned();
        conventional(&get).relationship(relationship_type, target_id)
    }
}

impl StateContext<'_> {
    /// The current date: the `current_date` attribute, else the UTC day of
    /// the state's timestamp.
    fn date(&self) -> Option<NaiveDate> {
        let get = |k: &str| self.state.get_attribute(k).cloned();
        conventional(&get).current_date().or_else(|| {
            self.timestamp()
                .and_then(|ts| DateTime::from_timestamp(ts, 0))
                .map(|dt| dt.date_naive())
        })
    }
}

#[cfg(test)]
mod cross_context_tests;
#[cfg(test)]
mod tests;
