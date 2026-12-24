//! Forward chaining over a working memory of attributes, for
//! [`crate::ForwardChainingEngine`].
//!
//! # Semantics
//!
//! The working memory starts as the attributes of the given
//! [`AttributeBasedContext`]. A pass visits the statutes in order; a
//! statute that has not fired yet **fires** when it applies to the current
//! working memory:
//!
//! 1. a statute with a period of validity is in force on the date in the
//!    `current_date` attribute (a missing date leaves it undetermined);
//! 2. every precondition evaluates to true with
//!    [`Condition::evaluate_simple`] (one that is false settles the
//!    statute as not applying; one that cannot be decided leaves it
//!    undetermined);
//! 3. no exception evaluates to true (an exception that cannot be decided,
//!    with none that holds, leaves it undetermined).
//!
//! When a statute fires, **each parameter of its effect is asserted as an
//! attribute** (`key = value`), whatever the effect type; the effect
//! description is not a fact. Facts are never retracted, so the procedure
//! is monotone and ends after at most one firing per statute: a pass in
//! which nothing fires is the fixpoint. An assertion of a value different
//! from the one the working memory already holds is recorded as a
//! [`FactConflict`] and does not overwrite it.
//!
//! Facts are monotone, conclusions need not be: a fact derived later can
//! make an exception of a statute that already fired hold (or a negated
//! condition false). After the last pass every fired statute is therefore
//! judged again against the final facts, and those that no longer apply
//! are listed in [`ForwardChainingOutcome::invalidated`] (their steps and
//! facts stay in the outcome, so the result can depend on statute order:
//! an empty `invalidated` list is what makes it order-independent).
//!
//! `depends_on` of a step lists the earlier steps that first asserted a
//! fact the statute's preconditions, exceptions or period of validity refer
//! to (the attribute keys each condition kind reads are listed in the
//! documentation of [`Condition::evaluate_simple`]; a `Calculation` refers
//! to the identifiers in its formula).
//!
//! This is the forward-chaining procedure of production systems (see
//! S. Russell and P. Norvig, *Artificial Intelligence: A Modern Approach*,
//! 4th ed., §9.3, "Forward chaining"), with facts as attribute-value pairs.

use crate::{AttributeBasedContext, Condition, ConditionError, InferenceStep, Statute};
use std::collections::{BTreeSet, HashMap};

/// An assertion that disagreed with the working memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactConflict {
    /// The statute whose effect made the assertion.
    pub statute_id: String,
    /// Index of that statute's step.
    pub step: usize,
    /// The attribute.
    pub key: String,
    /// The value the working memory keeps.
    pub existing: String,
    /// The value the statute asserted.
    pub asserted: String,
}

/// The result of [`crate::ForwardChainingEngine::run`].
#[derive(Debug, Clone, PartialEq)]
pub struct ForwardChainingOutcome {
    /// The statutes that fired, in firing order.
    pub steps: Vec<InferenceStep>,
    /// The working memory at the end: the context's attributes and every
    /// derived fact.
    pub facts: HashMap<String, String>,
    /// For every derived fact, the step that asserted it.
    pub derived_by: HashMap<String, usize>,
    /// Assertions that disagreed with the working memory.
    pub conflicts: Vec<FactConflict>,
    /// Statutes that had not fired at the end because the working memory
    /// did not decide them, with the reasons.
    pub undetermined: Vec<(String, Vec<String>)>,
    /// Steps whose statute does not apply to the final facts (or is no
    /// longer decided by them), with the reason.
    pub invalidated: Vec<(usize, String)>,
    /// Whether the fixpoint was reached within the allowed passes (when
    /// `false`, more statutes might fire with more passes).
    pub saturated: bool,
    /// Passes made.
    pub passes: usize,
}

/// Whether a statute applies to an attribute context under
/// [`Condition::evaluate_simple`] (the rules of the
/// [module documentation](self)).
pub(crate) enum SimpleVerdict {
    Applies,
    /// Why not.
    DoesNotApply(String),
    /// What could not be decided, and the attributes the undecided
    /// conditions refer to that the context lacks.
    Undetermined {
        reasons: Vec<String>,
        missing: BTreeSet<String>,
    },
}

fn evaluate(c: &Condition, ctx: &AttributeBasedContext) -> Result<bool, ConditionError> {
    c.evaluate_simple(ctx)
}

fn absent_keys(c: &Condition, ctx: &AttributeBasedContext, missing: &mut BTreeSet<String>) {
    let mut keys = BTreeSet::new();
    referenced_keys(c, &mut keys);
    missing.extend(keys.into_iter().filter(|k| !ctx.attributes.contains_key(k)));
}

pub(crate) fn assess_simple(statute: &Statute, ctx: &AttributeBasedContext) -> SimpleVerdict {
    let mut reasons = Vec::new();
    let mut missing = BTreeSet::new();
    let v = &statute.temporal_validity;
    if v.effective_date.is_some() || v.expiry_date.is_some() {
        let validity = Condition::DateRange {
            start: v.effective_date,
            end: v.expiry_date,
        };
        match evaluate(&validity, ctx) {
            Ok(true) => {}
            Ok(false) => {
                return SimpleVerdict::DoesNotApply(format!(
                    "statute {} is not in force on the current date",
                    statute.id
                ));
            }
            Err(e) => {
                reasons.push(format!("period of validity: {e}"));
                absent_keys(&validity, ctx, &mut missing);
            }
        }
    }
    for (i, c) in statute.preconditions.iter().enumerate() {
        match evaluate(c, ctx) {
            Ok(true) => {}
            Ok(false) => {
                return SimpleVerdict::DoesNotApply(format!("Condition not met: {c}"));
            }
            Err(e) => {
                reasons.push(format!("precondition {i} ({c}): {e}"));
                absent_keys(c, ctx, &mut missing);
            }
        }
    }
    if !reasons.is_empty() {
        return SimpleVerdict::Undetermined { reasons, missing };
    }
    for ex in &statute.exceptions {
        match evaluate(&ex.condition, ctx) {
            Ok(true) => {
                return SimpleVerdict::DoesNotApply(format!("Exception applies: {}", ex.id));
            }
            Ok(false) => {}
            Err(e) => {
                reasons.push(format!("exception {}: {e}", ex.id));
                absent_keys(&ex.condition, ctx, &mut missing);
            }
        }
    }
    if reasons.is_empty() {
        SimpleVerdict::Applies
    } else {
        SimpleVerdict::Undetermined { reasons, missing }
    }
}

/// Runs the procedure of the [module documentation](self) for at most
/// `max_passes` passes.
pub(crate) fn run(
    statutes: &[Statute],
    context: &AttributeBasedContext,
    max_passes: usize,
) -> ForwardChainingOutcome {
    let mut memory = context.clone();
    let mut steps: Vec<InferenceStep> = Vec::new();
    let mut fired = vec![false; statutes.len()];
    let mut derived_by: HashMap<String, usize> = HashMap::new();
    let mut conflicts = Vec::new();
    let mut last_undetermined: HashMap<usize, Vec<String>> = HashMap::new();
    let mut passes = 0;
    let mut saturated = false;
    while passes < max_passes {
        passes += 1;
        let mut changed = false;
        for (i, statute) in statutes.iter().enumerate() {
            if fired[i] {
                continue;
            }
            match assess_simple(statute, &memory) {
                SimpleVerdict::Applies => {
                    fired[i] = true;
                    last_undetermined.remove(&i);
                    changed = true;
                    let step = steps.len();
                    let depends_on = dependencies(statute, &derived_by);
                    let mut assertions: Vec<(&String, &String)> =
                        statute.effect.parameters.iter().collect();
                    assertions.sort();
                    for (key, value) in assertions {
                        match memory.attributes.get(key) {
                            Some(existing) if existing == value => {}
                            Some(existing) => conflicts.push(FactConflict {
                                statute_id: statute.id.clone(),
                                step,
                                key: key.clone(),
                                existing: existing.clone(),
                                asserted: value.clone(),
                            }),
                            None => {
                                memory.attributes.insert(key.clone(), value.clone());
                                derived_by.insert(key.clone(), step);
                            }
                        }
                    }
                    steps.push(InferenceStep {
                        statute_id: statute.id.clone(),
                        effect: statute.effect.clone(),
                        depends_on,
                    });
                }
                SimpleVerdict::DoesNotApply(_) => {
                    last_undetermined.remove(&i);
                }
                SimpleVerdict::Undetermined { reasons, .. } => {
                    last_undetermined.insert(i, reasons);
                }
            }
        }
        if !changed {
            saturated = true;
            break;
        }
    }
    let mut invalidated = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let Some(statute) = statutes.iter().find(|s| s.id == step.statute_id) else {
            continue;
        };
        match assess_simple(statute, &memory) {
            SimpleVerdict::Applies => {}
            SimpleVerdict::DoesNotApply(why) => invalidated.push((index, why)),
            SimpleVerdict::Undetermined { reasons, .. } => {
                invalidated.push((index, format!("Undetermined: {}", reasons.join("; "))));
            }
        }
    }
    let mut undetermined: Vec<(usize, Vec<String>)> = last_undetermined.into_iter().collect();
    undetermined.sort_by_key(|(i, _)| *i);
    ForwardChainingOutcome {
        steps,
        facts: memory.attributes,
        derived_by,
        conflicts,
        invalidated,
        undetermined: undetermined
            .into_iter()
            .map(|(i, r)| (statutes[i].id.clone(), r))
            .collect(),
        saturated,
        passes,
    }
}

/// The steps that first asserted a fact `statute` refers to.
fn dependencies(statute: &Statute, derived_by: &HashMap<String, usize>) -> Vec<usize> {
    let mut keys = BTreeSet::new();
    for c in &statute.preconditions {
        referenced_keys(c, &mut keys);
    }
    for ex in &statute.exceptions {
        referenced_keys(&ex.condition, &mut keys);
    }
    let v = &statute.temporal_validity;
    if v.effective_date.is_some() || v.expiry_date.is_some() {
        keys.insert("current_date".to_string());
    }
    let steps: BTreeSet<usize> = keys
        .iter()
        .filter_map(|k| derived_by.get(k).copied())
        .collect();
    steps.into_iter().collect()
}

/// The attribute keys [`Condition::evaluate_simple`] may read for `c`
/// (collected without recursion, for a tree of any depth).
pub(crate) fn referenced_keys(c: &Condition, out: &mut BTreeSet<String>) {
    let mut todo = vec![c];
    while let Some(node) = todo.pop() {
        todo.extend(crate::nesting::children(node));
        leaf_keys(node, out);
    }
}

/// The attribute keys a condition without operands reads (nothing for a
/// compound condition: its operands are visited by [`referenced_keys`]).
fn leaf_keys(c: &Condition, out: &mut BTreeSet<String>) {
    fn put(out: &mut BTreeSet<String>, k: &str) {
        out.insert(k.to_string());
    }
    match c {
        Condition::And(..)
        | Condition::Or(..)
        | Condition::Not(..)
        | Condition::Probabilistic { .. }
        | Condition::Composite { .. } => {}
        Condition::Age { .. } => put(out, "age"),
        Condition::Income { .. } => put(out, "income"),
        Condition::ResidencyDuration { .. } => put(out, "residency_months"),
        Condition::DateRange { .. } => put(out, "current_date"),
        Condition::Temporal { .. } => put(out, "current_timestamp"),
        // The typed list of the condition's type and the untyped list
        // (read when no typed list exists), as `simple_eval` reads them.
        Condition::Geographic { region_type, .. } => {
            put(out, "region");
            put(
                out,
                &format!("region.{}", crate::trait_impls::region_key(*region_type)),
            );
        }
        Condition::EntityRelationship {
            relationship_type, ..
        } => {
            put(out, "relationship");
            put(
                out,
                &format!(
                    "relationship.{}",
                    crate::trait_impls::relationship_key(*relationship_type)
                ),
            );
        }
        Condition::Duration { unit, .. } => put(out, crate::simple_eval::duration_key(*unit)),
        Condition::Percentage { context, .. } => put(out, &format!("percentage_{context}")),
        Condition::HasAttribute { key } | Condition::AttributeEquals { key, .. } => put(out, key),
        Condition::SetMembership { attribute, .. }
        | Condition::Pattern { attribute, .. }
        | Condition::Fuzzy { attribute, .. } => put(out, attribute),
        Condition::Threshold { attributes, .. } => {
            for (name, _) in attributes {
                put(out, name);
            }
        }
        Condition::Calculation { formula, .. } => {
            // Identifiers as the formula lexer reads them.
            let mut ident = String::new();
            for ch in formula.chars().chain(std::iter::once(' ')) {
                if ch.is_ascii_alphanumeric() || ch == '_' {
                    if ident.is_empty() && ch.is_ascii_digit() {
                        continue;
                    }
                    ident.push(ch);
                } else if !ident.is_empty() {
                    put(out, &ident);
                    ident.clear();
                }
            }
        }
        Condition::Custom { .. } => {}
    }
}

#[cfg(test)]
mod tests;
