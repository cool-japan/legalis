//! Whom a statute applies to before and after a change, decided exactly.
//!
//! A statute applies when it is in force, every precondition holds and no
//! exception does ([`legalis_core::applicability::assess`]). Two versions are
//! compared by asking twice whether everybody one of them applies to is
//! covered by the other. The question is decided by
//! [`legalis_core::subsumption::check_subsumption`], which looks at one
//! representative of every class of persons the conditions can tell apart. So
//! "at least 18" and "over 17" are the same requirement, whatever their order,
//! number or wording.
//!
//! # What is compared
//!
//! Persons **whose facts are known**. Somebody whose age nobody knows is not a
//! case that tells two age limits apart.
//!
//! Conditions whose answers do not fall into finitely many classes (`Pattern`,
//! `Calculation`, `Threshold`, `Fuzzy`, `Temporal`) are taken as propositions
//! of their own: two that are written the same are the same. So are free texts
//! (`Custom`). When the answer depends on what such a condition says, it is
//! [`EligibilityChange::Undecided`]. Requirements about other matters that both
//! versions have in common are assumed to be ones that somebody can meet.
//!
//! Nothing here is a proof in the sense of the formal track of legalis-core;
//! it is an exhaustive evaluation with the engine that also applies statutes.

use super::effects::same_wording;
use crate::fields::same_members;
use legalis_core::subsumption::{Subsumption, check_subsumption};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};
use std::collections::BTreeSet;

/// How a change moves the group of persons a statute, or a single requirement,
/// covers.
///
/// The examples describe a representative person by the facts the conditions
/// ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EligibilityChange {
    /// The same persons are covered.
    Unchanged,
    /// Everybody who was covered still is, and somebody else is as well.
    Broadened {
        /// Somebody who is covered now and was not before.
        example: String,
    },
    /// Nobody new is covered, and somebody is not any more.
    Narrowed {
        /// Somebody who was covered before and is not any more.
        example: String,
    },
    /// Somebody new is covered, and somebody is not any more.
    Shifted {
        /// Somebody who is covered now and was not before.
        gained: String,
        /// Somebody who was covered before and is not any more.
        lost: String,
    },
    /// This was not decided.
    Undecided {
        /// Why not.
        reason: String,
    },
}

/// The outcome of [`check_equivalence`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Equivalence {
    /// Both apply to the same persons, with the same consequence.
    Equivalent,
    /// They do not.
    Different {
        /// A difference.
        reason: String,
    },
    /// This was not decided.
    Undecided {
        /// Why not.
        reason: String,
    },
}

/// A condition that has to hold, or must not.
#[derive(Clone, PartialEq)]
pub(super) struct Literal {
    pub(super) condition: Condition,
    pub(super) holds: bool,
}

impl Literal {
    pub(super) fn requirement(condition: &Condition) -> Self {
        Self {
            condition: condition.clone(),
            holds: true,
        }
    }

    pub(super) fn exception(condition: &Condition) -> Self {
        Self {
            condition: condition.clone(),
            holds: false,
        }
    }
}

/// Compares whom two versions of a statute apply to: preconditions, exceptions
/// and period of validity.
///
/// Where the statutes apply (jurisdiction) and to which kinds of entity is
/// text that is not interpreted: when it differs, the answer is
/// [`EligibilityChange::Undecided`].
///
/// # Examples
///
/// ```
/// use legalis_core::{ComparisonOp, Condition, Effect, Statute};
/// use legalis_diff::semantic::{EligibilityChange, compare_eligibility};
///
/// let from = |operator, age| {
///     Statute::new("law", "Law", Effect::grant("Benefit"))
///         .with_precondition(Condition::age(operator, age))
/// };
/// let old = from(ComparisonOp::GreaterOrEqual, 18);
/// let same = from(ComparisonOp::GreaterThan, 17);
/// assert_eq!(compare_eligibility(&old, &same), EligibilityChange::Unchanged);
/// let wider = from(ComparisonOp::GreaterOrEqual, 16);
/// assert!(matches!(
///     compare_eligibility(&old, &wider),
///     EligibilityChange::Broadened { .. }
/// ));
/// ```
#[must_use]
pub fn compare_eligibility(old: &Statute, new: &Statute) -> EligibilityChange {
    if old.jurisdiction != new.jurisdiction {
        return undecided("the jurisdictions differ");
    }
    if !same_members(&old.applies_to, &new.applies_to) {
        return undecided("the kinds of entity differ");
    }
    compare(&literals(old), &literals(new))
}

/// Compares whom two conditions cover, each taken on its own.
#[must_use]
pub fn compare_requirement(old: &Condition, new: &Condition) -> EligibilityChange {
    compare(&[Literal::requirement(old)], &[Literal::requirement(new)])
}

/// Decides whether two versions of a statute mean the same: they apply to the
/// same persons, at the same times and places, with the same effect.
///
/// The title, the version, the origin and the dates of enactment and amendment
/// do not count. Type and parameters of the effect have to be equal. The
/// description of the effect and the discretion logic are texts for people:
/// when they differ in more than capitals and spaces, the result is
/// [`Equivalence::Undecided`], because an amount or a duty may be stated there
/// only.
///
/// # Examples
///
/// ```
/// use legalis_core::{Effect, Statute};
/// use legalis_diff::semantic::{Equivalence, check_equivalence};
///
/// let pays = |amount: &str| {
///     Statute::new("law", "Law", Effect::grant("Benefit").with_parameter("amount", amount))
/// };
/// assert_eq!(check_equivalence(&pays("100"), &pays("100")), Equivalence::Equivalent);
/// assert!(matches!(
///     check_equivalence(&pays("100"), &pays("1000")),
///     Equivalence::Different { .. }
/// ));
/// ```
#[must_use]
pub fn check_equivalence(old: &Statute, new: &Statute) -> Equivalence {
    let different = |reason: &str| Equivalence::Different {
        reason: reason.to_string(),
    };
    if old.id != new.id {
        return different("they are two statutes, not two versions of one");
    }
    if old.effect.effect_type != new.effect.effect_type {
        return different("the types of the effects differ");
    }
    if old.effect.parameters != new.effect.parameters {
        return different("the parameters of the effects differ");
    }
    if old.jurisdiction != new.jurisdiction {
        return different("the jurisdictions differ");
    }
    if !same_members(&old.applies_to, &new.applies_to) {
        return different("the kinds of entity differ");
    }
    let mut open = None;
    match (&old.discretion_logic, &new.discretion_logic) {
        (None, None) => {}
        (Some(a), Some(b)) if same_wording(a, b) => {}
        (Some(_), Some(_)) => open = Some("the discretion logic is worded differently"),
        _ => return different("only one of them leaves room for discretion"),
    }
    if !same_wording(&old.effect.description, &new.effect.description) {
        open = Some("the effect is described in other words");
    }
    match compare_eligibility(old, new) {
        EligibilityChange::Unchanged => match open {
            None => Equivalence::Equivalent,
            Some(reason) => Equivalence::Undecided {
                reason: reason.to_string(),
            },
        },
        EligibilityChange::Undecided { reason } => Equivalence::Undecided { reason },
        EligibilityChange::Broadened { example }
        | EligibilityChange::Shifted {
            gained: example, ..
        } => different(&format!("only the second applies when {example}")),
        EligibilityChange::Narrowed { example } => {
            different(&format!("only the first applies when {example}"))
        }
    }
}

fn undecided(reason: impl Into<String>) -> EligibilityChange {
    EligibilityChange::Undecided {
        reason: reason.into(),
    }
}

fn literals(statute: &Statute) -> Vec<Literal> {
    let validity = &statute.temporal_validity;
    let period = (validity.effective_date.is_some() || validity.expiry_date.is_some()).then(|| {
        Literal::requirement(&Condition::DateRange {
            start: validity.effective_date,
            end: validity.expiry_date,
        })
    });
    let exceptions = statute.exceptions.iter();
    statute
        .preconditions
        .iter()
        .map(Literal::requirement)
        .chain(exceptions.map(|e| Literal::exception(&e.condition)))
        .chain(period)
        .collect()
}

/// Compares two conjunctions.
pub(super) fn compare(old: &[Literal], new: &[Literal]) -> EligibilityChange {
    match (uncovered(new, old), uncovered(old, new)) {
        (Ok(None), Ok(None)) => EligibilityChange::Unchanged,
        (Ok(Some(example)), Ok(None)) => EligibilityChange::Broadened { example },
        (Ok(None), Ok(Some(example))) => EligibilityChange::Narrowed { example },
        (Ok(Some(gained)), Ok(Some(lost))) => EligibilityChange::Shifted { gained, lost },
        (Err(reason), _) | (_, Err(reason)) => undecided(reason),
    }
}

/// Somebody who meets all of `narrow` and not all of `wide`, if there is one.
fn uncovered(narrow: &[Literal], wide: &[Literal]) -> Result<Option<String>, String> {
    let open: Vec<&Literal> = wide.iter().filter(|q| !narrow.contains(q)).collect();
    if open.is_empty() {
        return Ok(None);
    }
    let narrow: Vec<Masked> = narrow.iter().map(Masked::new).collect::<Result<_, _>>()?;
    let narrow: Vec<&Masked> = narrow.iter().collect();
    let mut undecided = None;
    for question in open {
        let question = Masked::new(question)?;
        // Only what is about the same facts, directly or through others, can
        // answer the question.
        let (related, rest) = related(&narrow, &question);
        match counterexample(&related, &question)? {
            None => {}
            Some(_) if related.iter().chain([&&question]).any(|l| l.opaque) => {
                undecided = Some(format!(
                    "it depends on what this says: {}",
                    question.written
                ));
            }
            Some(example) => {
                return if nobody(&rest)? {
                    Ok(None)
                } else {
                    Ok(Some(example))
                };
            }
        }
    }
    undecided.map_or(Ok(None), Err)
}

/// Whether nobody can meet all of the literals.
fn nobody(literals: &[&Masked]) -> Result<bool, String> {
    let proposition = Condition::Custom {
        description: "somebody".to_string(),
    };
    let mut never = case(&[]);
    never.preconditions.push(proposition.clone());
    never
        .exceptions
        .push(StatuteException::new("", "", proposition));
    let mut left = literals.to_vec();
    while let Some(first) = left.pop() {
        let (mut group, rest) = related(&left, first);
        group.push(first);
        if covers(&never, &case(&group))?.is_none() {
            return Ok(true);
        }
        left = rest;
    }
    Ok(false)
}

fn counterexample(narrow: &[&Masked], question: &Masked) -> Result<Option<String>, String> {
    let mut specific = case(narrow);
    let mut known = Vec::new();
    for literal in narrow.iter().chain([&question]) {
        facts(&literal.literal.condition, &mut known);
    }
    specific.preconditions.extend(known);
    covers(&case(&[question]), &specific)
}

fn covers(general: &Statute, specific: &Statute) -> Result<Option<String>, String> {
    match check_subsumption(general, specific).map_err(|err| err.to_string())? {
        Subsumption::Subsumes => Ok(None),
        Subsumption::DoesNotSubsume(reason) => Ok(Some(match reason {
            legalis_core::subsumption::NotSubsumedReason::Counterexample(example) => example,
            other => format!("{other:?}"),
        })),
    }
}

/// A statute that applies when the literals hold.
fn case(literals: &[&Masked]) -> Statute {
    let mut statute = Statute::new("case", "", Effect::new(EffectType::Grant, ""));
    for masked in literals {
        let condition = masked.literal.condition.clone();
        if masked.literal.holds {
            statute.preconditions.push(condition);
        } else {
            statute
                .exceptions
                .push(StatuteException::new("", "", condition));
        }
    }
    statute
}

/// The literals that share a fact with `question`, directly or through others,
/// and the remaining ones.
fn related<'a>(all: &[&'a Masked], question: &Masked) -> (Vec<&'a Masked>, Vec<&'a Masked>) {
    let mut subjects = question.subjects.clone();
    let mut rest = all.to_vec();
    let mut found = Vec::new();
    loop {
        let (same, other): (Vec<_>, Vec<_>) = rest
            .into_iter()
            .partition(|l| !l.subjects.is_disjoint(&subjects));
        rest = other;
        if same.is_empty() {
            return (found, rest);
        }
        for literal in same {
            subjects.extend(literal.subjects.iter().cloned());
            found.push(literal);
        }
    }
}

/// A literal in which every condition that has no finite classes is replaced
/// by a proposition.
struct Masked {
    literal: Literal,
    /// Whether a part of it is only known by how it is written.
    opaque: bool,
    /// The facts it is about.
    subjects: BTreeSet<String>,
    written: String,
}

impl Masked {
    fn new(literal: &Literal) -> Result<Self, String> {
        literal
            .condition
            .check_nesting()
            .map_err(|err| err.to_string())?;
        let mut masked = Self {
            literal: literal.clone(),
            opaque: false,
            subjects: BTreeSet::new(),
            written: literal.condition.to_string(),
        };
        let condition = masked.mask(&literal.condition);
        masked.literal.condition = condition;
        Ok(masked)
    }

    /// The nesting was checked before.
    fn mask(&mut self, condition: &Condition) -> Condition {
        let mut about = |name: &str| {
            self.subjects.insert(name.to_lowercase());
        };
        match condition {
            Condition::And(a, b) => {
                return Condition::And(Box::new(self.mask(a)), Box::new(self.mask(b)));
            }
            Condition::Or(a, b) => {
                return Condition::Or(Box::new(self.mask(a)), Box::new(self.mask(b)));
            }
            Condition::Not(a) => return Condition::Not(Box::new(self.mask(a))),
            Condition::Composite {
                conditions,
                threshold,
            } => {
                return Condition::Composite {
                    conditions: conditions
                        .iter()
                        .map(|(weight, c)| (*weight, Box::new(self.mask(c))))
                        .collect(),
                    threshold: *threshold,
                };
            }
            Condition::Probabilistic {
                condition,
                probability,
                threshold,
            } => {
                return Condition::Probabilistic {
                    condition: Box::new(self.mask(condition)),
                    probability: *probability,
                    threshold: *threshold,
                };
            }
            Condition::Age { .. } => about("age"),
            Condition::Income { .. } => about("income"),
            Condition::ResidencyDuration { .. } => about("residency_months"),
            Condition::Duration { .. } => about("duration"),
            Condition::Percentage { context, .. } => about(context),
            Condition::DateRange { .. } => about("current_date"),
            Condition::HasAttribute { key } | Condition::AttributeEquals { key, .. } => about(key),
            Condition::SetMembership { attribute, .. } => about(attribute),
            Condition::Geographic { .. } => about("region"),
            Condition::EntityRelationship { .. } => about("relationship"),
            Condition::Custom { description } => {
                about(&format!("custom {description}"));
                self.opaque = true;
                // Apart from the propositions made below.
                return Condition::Custom {
                    description: format!("stated: {description}"),
                };
            }
            Condition::Pattern { attribute, .. } | Condition::Fuzzy { attribute, .. } => {
                about(attribute);
            }
            Condition::Calculation { formula, .. } => formula
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|name| !name.is_empty())
                .for_each(&mut about),
            Condition::Threshold { attributes, .. } => {
                attributes.iter().for_each(|(name, _)| about(name));
            }
            Condition::Temporal { .. } => about("current_date"),
        }
        if matches!(
            condition,
            Condition::Pattern { .. }
                | Condition::Fuzzy { .. }
                | Condition::Calculation { .. }
                | Condition::Threshold { .. }
                | Condition::Temporal { .. }
        ) {
            self.opaque = true;
            return Condition::Custom {
                description: format!("condition: {condition:?}"),
            };
        }
        condition.clone()
    }
}

/// Adds conditions that hold exactly when the facts `condition` asks for are
/// known. Its nesting was checked before.
fn facts(condition: &Condition, known: &mut Vec<Condition>) {
    let operator = ComparisonOp::GreaterOrEqual;
    let fact = match condition {
        Condition::And(a, b) | Condition::Or(a, b) => {
            facts(a, known);
            facts(b, known);
            return;
        }
        Condition::Not(c) | Condition::Probabilistic { condition: c, .. } => {
            return facts(c, known);
        }
        Condition::Composite { conditions, .. } => {
            conditions.iter().for_each(|(_, c)| facts(c, known));
            return;
        }
        Condition::Age { .. } => Condition::Age { operator, value: 0 },
        Condition::Income { .. } => Condition::Income { operator, value: 0 },
        Condition::ResidencyDuration { .. } => Condition::ResidencyDuration {
            operator,
            months: 0,
        },
        Condition::Duration { unit, .. } => Condition::Duration {
            operator,
            value: 0,
            unit: *unit,
        },
        Condition::Percentage { context, .. } => Condition::Percentage {
            operator,
            value: 0,
            context: context.clone(),
        },
        Condition::DateRange { .. } => Condition::DateRange {
            start: None,
            end: None,
        },
        Condition::SetMembership { attribute, .. } => Condition::HasAttribute {
            key: attribute.clone(),
        },
        // Always answered: an absent attribute equals nothing.
        _ => return,
    };
    if !known.contains(&fact) {
        known.push(fact);
    }
}
