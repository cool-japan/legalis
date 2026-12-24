//! Deciding legal entailment between two conditions.
//!
//! `premise ⊨ hypothesis` holds when every context in which the premise
//! evaluates to `Ok(true)` also evaluates the hypothesis to `Ok(true)`.
//! The decision is **classical and exact**: it enumerates one
//! representative context from every class of contexts that the atoms of
//! the two conditions cannot tell apart, and evaluates both conditions in
//! each with the evaluation engine of this crate.
//!
//! # Why finitely many contexts suffice
//!
//! An [`EvaluationContext`] answers each question independently (the age,
//! the income, each duration unit, each percentage context, the current
//! date, each attribute, each region and each relationship). An atom
//! compares one answer with constants, so only the position of the answer
//! relative to those constants matters:
//!
//! * integer answers (`Age`, `Income`, `ResidencyDuration`, `Duration` per
//!   unit, `Percentage` per context): absent, `0`, the maximum, and
//!   `t - 1`, `t`, `t + 1` for every constant `t` in an atom about that
//!   answer — every interval between constants contains one of them;
//! * the current date (`DateRange`): absent, a fixed date, and the day
//!   before and of each start, the day of and after each end;
//! * an attribute (`HasAttribute`, `AttributeEquals`, `SetMembership`):
//!   absent, each literal compared with it, and one value equal to none
//!   of them;
//! * a region (`Geographic`), a relationship (`EntityRelationship`) and a
//!   `Custom` condition: `true` and `false`. `Custom` conditions are
//!   uninterpreted propositions here (the evaluation engine itself cannot
//!   evaluate them), two `Custom` conditions being the same proposition
//!   exactly when their descriptions are equal.
//!
//! `Composite` and `Probabilistic` are evaluated through their parts.
//! `Pattern`, `Calculation`, `Threshold`, `Fuzzy` and `Temporal` compare
//! answers that are not partitioned this way (regular-expression matches, formula values,
//! sums, interpolations, exponential decay); a condition containing them is
//! refused with [`QuantumError::UnsupportedCondition`] rather than decided
//! approximately.

use super::QuantumError;
use crate::{Condition, DurationUnit, EvaluationContext, RegionType, RelationshipType};
use chrono::NaiveDate;
use std::collections::HashMap;

/// The most contexts [`decide`] enumerates.
pub const MAX_ENTAILMENT_MODELS: u128 = 1 << 22;

/// The outcome of an entailment check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntailmentCheck {
    /// Whether the premise entails the hypothesis.
    pub entailed: bool,
    /// How many representative contexts were evaluated.
    pub models_checked: u64,
    /// When not entailed: a context in which the premise holds and the
    /// hypothesis does not (or cannot be evaluated), described for people.
    pub counterexample: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Age,
    Income,
    Residency,
    Duration(DurationUnit),
    Percentage(String),
    Date,
    Attr(String),
    Geo(RegionType, String),
    Rel(RelationshipType, Option<String>),
    Custom(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    U32(Option<u32>),
    U64(Option<u64>),
    Date(Option<NaiveDate>),
    Str(Option<String>),
    Bool(bool),
}

#[derive(Debug, Default)]
struct Collector {
    order: Vec<Key>,
    u32s: HashMap<Key, Vec<u32>>,
    u64s: HashMap<Key, Vec<u64>>,
    dates: Vec<NaiveDate>,
    strs: HashMap<Key, Vec<String>>,
    bools: Vec<Key>,
}

impl Collector {
    fn touch(&mut self, key: &Key) {
        if !self.order.contains(key) {
            self.order.push(key.clone());
        }
    }

    fn u32(&mut self, key: Key, t: u32) {
        self.touch(&key);
        self.u32s.entry(key).or_default().push(t);
    }

    fn string(&mut self, key: Key, lits: &[String]) {
        self.touch(&key);
        self.strs
            .entry(key)
            .or_default()
            .extend(lits.iter().cloned());
    }

    fn boolean(&mut self, key: Key) {
        self.touch(&key);
        if !self.bools.contains(&key) {
            self.bools.push(key);
        }
    }

    fn collect(&mut self, c: &Condition, depth: usize) -> Result<(), QuantumError> {
        if depth > super::logic::MAX_SKELETON_DEPTH {
            return Err(QuantumError::TooDeep {
                max_depth: super::logic::MAX_SKELETON_DEPTH,
            });
        }
        match c {
            Condition::And(a, b) | Condition::Or(a, b) => {
                self.collect(a, depth + 1)?;
                self.collect(b, depth + 1)?;
            }
            Condition::Not(a) => self.collect(a, depth + 1)?,
            Condition::Probabilistic { condition, .. } => self.collect(condition, depth + 1)?,
            Condition::Composite { conditions, .. } => {
                for (_, child) in conditions {
                    self.collect(child, depth + 1)?;
                }
            }
            Condition::Age { value, .. } => self.u32(Key::Age, *value),
            Condition::ResidencyDuration { months, .. } => self.u32(Key::Residency, *months),
            Condition::Duration { value, unit, .. } => self.u32(Key::Duration(*unit), *value),
            Condition::Percentage { value, context, .. } => {
                self.u32(Key::Percentage(context.clone()), *value);
            }
            Condition::Income { value, .. } => {
                self.touch(&Key::Income);
                self.u64s.entry(Key::Income).or_default().push(*value);
            }
            Condition::DateRange { start, end } => {
                self.touch(&Key::Date);
                if let Some(s) = start {
                    self.dates
                        .extend([s.pred_opt(), Some(*s)].into_iter().flatten());
                }
                if let Some(e) = end {
                    self.dates
                        .extend([Some(*e), e.succ_opt()].into_iter().flatten());
                }
            }
            Condition::HasAttribute { key } => self.string(Key::Attr(key.clone()), &[]),
            Condition::AttributeEquals { key, value } => {
                self.string(Key::Attr(key.clone()), std::slice::from_ref(value));
            }
            Condition::SetMembership {
                attribute, values, ..
            } => self.string(Key::Attr(attribute.clone()), values),
            Condition::Geographic {
                region_type,
                region_id,
            } => self.boolean(Key::Geo(*region_type, region_id.clone())),
            Condition::EntityRelationship {
                relationship_type,
                target_entity_id,
            } => self.boolean(Key::Rel(*relationship_type, target_entity_id.clone())),
            Condition::Custom { description } => self.boolean(Key::Custom(description.clone())),
            Condition::Pattern { .. } => return Err(unsupported("Pattern")),
            Condition::Calculation { .. } => return Err(unsupported("Calculation")),
            Condition::Threshold { .. } => return Err(unsupported("Threshold")),
            Condition::Fuzzy { .. } => return Err(unsupported("Fuzzy")),
            Condition::Temporal { .. } => return Err(unsupported("Temporal")),
        }
        Ok(())
    }

    fn candidates(&self, key: &Key) -> Vec<Value> {
        match key {
            Key::Income => {
                let mut v: Vec<Option<u64>> = vec![None, Some(0), Some(u64::MAX)];
                for &t in self.u64s.get(key).map(Vec::as_slice).unwrap_or(&[]) {
                    v.extend(
                        [t.checked_sub(1), Some(t), t.checked_add(1)]
                            .into_iter()
                            .flatten()
                            .map(Some),
                    );
                }
                v.sort();
                v.dedup();
                v.into_iter().map(Value::U64).collect()
            }
            Key::Date => {
                let base = NaiveDate::from_ymd_opt(2000, 1, 1);
                let mut v: Vec<Option<NaiveDate>> = vec![None];
                v.extend(base.map(Some));
                v.extend(self.dates.iter().copied().map(Some));
                v.sort();
                v.dedup();
                v.into_iter().map(Value::Date).collect()
            }
            Key::Attr(_) => {
                let lits = self.strs.get(key).cloned().unwrap_or_default();
                let mut fresh = String::from("\u{0}unmatched");
                while lits.contains(&fresh) {
                    fresh.push('\u{0}');
                }
                let mut v: Vec<Option<String>> = vec![None, Some(fresh)];
                for l in lits {
                    if !v.contains(&Some(l.clone())) {
                        v.push(Some(l));
                    }
                }
                v.into_iter().map(Value::Str).collect()
            }
            Key::Geo(..) | Key::Rel(..) | Key::Custom(_) => {
                vec![Value::Bool(false), Value::Bool(true)]
            }
            Key::Age | Key::Residency | Key::Duration(_) | Key::Percentage(_) => {
                let mut v: Vec<Option<u32>> = vec![None, Some(0), Some(u32::MAX)];
                for &t in self.u32s.get(key).map(Vec::as_slice).unwrap_or(&[]) {
                    v.extend(
                        [t.checked_sub(1), Some(t), t.checked_add(1)]
                            .into_iter()
                            .flatten()
                            .map(Some),
                    );
                }
                v.sort();
                v.dedup();
                v.into_iter().map(Value::U32).collect()
            }
        }
    }
}

fn unsupported(kind: &str) -> QuantumError {
    QuantumError::UnsupportedCondition(format!(
        "entailment over {kind} conditions is not decided (their answers are not finitely partitioned)"
    ))
}

/// One representative context.
struct Model<'a> {
    keys: &'a [Key],
    values: Vec<&'a Value>,
}

impl Model<'_> {
    fn get(&self, key: &Key) -> Option<&Value> {
        self.keys
            .iter()
            .position(|k| k == key)
            .map(|i| self.values[i])
    }

    fn u32_of(&self, key: &Key) -> Option<u32> {
        match self.get(key) {
            Some(Value::U32(v)) => *v,
            _ => None,
        }
    }

    fn bool_of(&self, key: &Key) -> bool {
        matches!(self.get(key), Some(Value::Bool(true)))
    }

    fn describe(&self) -> String {
        let parts: Vec<String> = self
            .keys
            .iter()
            .zip(&self.values)
            .map(|(k, v)| format!("{k:?} = {v:?}"))
            .collect();
        parts.join(", ")
    }
}

impl EvaluationContext for Model<'_> {
    fn get_attribute(&self, key: &str) -> Option<String> {
        match self.get(&Key::Attr(key.to_string())) {
            Some(Value::Str(v)) => v.clone(),
            _ => None,
        }
    }
    fn get_age(&self) -> Option<u32> {
        self.u32_of(&Key::Age)
    }
    fn get_income(&self) -> Option<u64> {
        match self.get(&Key::Income) {
            Some(Value::U64(v)) => *v,
            _ => None,
        }
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        match self.get(&Key::Date) {
            Some(Value::Date(v)) => *v,
            _ => None,
        }
    }
    fn check_geographic(&self, region_type: RegionType, region_id: &str) -> bool {
        self.bool_of(&Key::Geo(region_type, region_id.to_string()))
    }
    fn check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> bool {
        self.bool_of(&Key::Rel(relationship_type, target_id.map(str::to_string)))
    }
    fn get_residency_months(&self) -> Option<u32> {
        self.u32_of(&Key::Residency)
    }
    fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
        self.u32_of(&Key::Duration(unit))
    }
    fn get_percentage(&self, context: &str) -> Option<u32> {
        self.u32_of(&Key::Percentage(context.to_string()))
    }
    fn evaluate_formula(&self, _formula: &str) -> Option<f64> {
        None
    }
}

/// Evaluates `c` in `model` exactly as [`Condition::evaluate`] does, except
/// that `Custom` conditions take their value from the model. `None` stands
/// for an evaluation error.
fn evaluate_in(c: &Condition, model: &Model<'_>) -> Option<bool> {
    match c {
        Condition::And(a, b) => {
            if !evaluate_in(a, model)? {
                return Some(false);
            }
            evaluate_in(b, model)
        }
        Condition::Or(a, b) => {
            if evaluate_in(a, model)? {
                return Some(true);
            }
            evaluate_in(b, model)
        }
        Condition::Not(a) => evaluate_in(a, model).map(|v| !v),
        Condition::Composite {
            conditions,
            threshold,
        } => {
            crate::simple_eval::validate_composite(conditions, *threshold).ok()?;
            let mut total = 0.0;
            for (w, child) in conditions {
                if evaluate_in(child, model)? {
                    total += w;
                }
            }
            Some(crate::simple_eval::composite_holds(total, *threshold))
        }
        Condition::Probabilistic {
            condition,
            probability,
            threshold,
        } => {
            crate::simple_eval::validate_probabilistic(*probability, *threshold).ok()?;
            let s = evaluate_in(condition, model)?;
            Some(crate::simple_eval::probabilistic_holds(
                s,
                *probability,
                *threshold,
            ))
        }
        Condition::Custom { description } => Some(model.bool_of(&Key::Custom(description.clone()))),
        leaf => leaf.evaluate(model).ok(),
    }
}

/// A conjunction of literals: every `positive` condition evaluates to
/// `Ok(true)` and every `negative` condition evaluates to `Ok(false)` (an
/// evaluation error satisfies neither). An empty conjunction always holds.
#[derive(Debug, Clone, Default)]
pub(crate) struct Conjunction<'a> {
    pub(crate) positive: Vec<&'a Condition>,
    pub(crate) negative: Vec<&'a Condition>,
}

impl Conjunction<'_> {
    fn holds(&self, model: &Model<'_>) -> bool {
        self.positive
            .iter()
            .all(|c| evaluate_in(c, model) == Some(true))
            && self
                .negative
                .iter()
                .all(|c| evaluate_in(c, model) == Some(false))
    }

    fn collect_into(&self, col: &mut Collector) -> Result<(), QuantumError> {
        for c in self.positive.iter().chain(&self.negative) {
            col.collect(c, 0)?;
        }
        Ok(())
    }
}

/// Decides `premise ⊨ hypothesis` (see the module documentation).
///
/// # Errors
///
/// [`QuantumError::UnsupportedCondition`] for `Pattern`, `Calculation`,
/// `Threshold`, `Fuzzy` and `Temporal` atoms; [`QuantumError::TooDeep`];
/// [`QuantumError::SearchSpaceTooLarge`] beyond
/// [`MAX_ENTAILMENT_MODELS`] representative contexts.
pub fn decide(
    premise: &Condition,
    hypothesis: &Condition,
) -> Result<EntailmentCheck, QuantumError> {
    decide_conjunctions(
        &Conjunction {
            positive: vec![premise],
            negative: Vec::new(),
        },
        &Conjunction {
            positive: vec![hypothesis],
            negative: Vec::new(),
        },
    )
}

/// [`decide`] for conjunctions of literals: every representative context in
/// which `premise` holds also satisfies `hypothesis`.
pub(crate) fn decide_conjunctions(
    premise: &Conjunction<'_>,
    hypothesis: &Conjunction<'_>,
) -> Result<EntailmentCheck, QuantumError> {
    let mut counterexample = None;
    let checked = enumerate_models(&[premise, hypothesis], |model| {
        if premise.holds(model) && !hypothesis.holds(model) {
            counterexample = Some(model.describe());
            true
        } else {
            false
        }
    })?;
    Ok(EntailmentCheck {
        entailed: counterexample.is_none(),
        models_checked: checked,
        counterexample,
    })
}

/// A representative context in which every conjunction of `parts` holds at
/// once, described for people, or `None` when there is none (the
/// conjunctions cannot hold together in any context). Exact by the
/// argument of the module documentation.
///
/// # Errors
///
/// As [`decide`].
pub(crate) fn joint_model(parts: &[&Conjunction<'_>]) -> Result<Option<String>, QuantumError> {
    let mut witness = None;
    enumerate_models(parts, |model| {
        if parts.iter().all(|c| c.holds(model)) {
            witness = Some(model.describe());
            true
        } else {
            false
        }
    })?;
    Ok(witness)
}

/// Visits every representative context of the atoms of `parts` until
/// `visit` returns `true`; returns how many contexts were visited.
fn enumerate_models(
    parts: &[&Conjunction<'_>],
    mut visit: impl FnMut(&Model<'_>) -> bool,
) -> Result<u64, QuantumError> {
    let mut col = Collector::default();
    for part in parts {
        part.collect_into(&mut col)?;
    }
    let keys = col.order.clone();
    let candidates: Vec<Vec<Value>> = keys.iter().map(|k| col.candidates(k)).collect();
    let total = candidates
        .iter()
        .fold(1u128, |acc, c| acc.saturating_mul(c.len() as u128));
    if total > MAX_ENTAILMENT_MODELS {
        return Err(QuantumError::SearchSpaceTooLarge {
            what: "representative contexts".to_string(),
            needed: total,
            limit: MAX_ENTAILMENT_MODELS,
        });
    }
    let mut choice = vec![0usize; keys.len()];
    let mut checked = 0u64;
    loop {
        let model = Model {
            keys: &keys,
            values: choice
                .iter()
                .zip(&candidates)
                .map(|(&i, c)| &c[i])
                .collect(),
        };
        checked += 1;
        if visit(&model) {
            return Ok(checked);
        }
        // Next choice in mixed radix; stop after the last.
        let mut pos = 0;
        loop {
            if pos == choice.len() {
                return Ok(checked);
            }
            choice[pos] += 1;
            if choice[pos] < candidates[pos].len() {
                break;
            }
            choice[pos] = 0;
            pos += 1;
        }
    }
}
