//! The bridge between cases of the evaluator and assignments of facts.
//!
//! * [`from_context`] reads every fact of a specification from an
//!   evaluation context - any [`EvaluationContext`], an entity included
//!   (through [`crate::applicability::EntityContext`]).
//! * [`to_context`] goes the other way: from an assignment, for example
//!   the model a solver found, to a [`CaseContext`] the ordinary evaluator
//!   accepts. It answers only when the context it built reads back as the
//!   very same assignment.
//! * [`replay`] runs [`crate::applicability::assess`] on the original
//!   statutes in such a context. The evaluator is the arbiter: a case an
//!   engine claims counts only when the replay says the same.
//!
//! ```
//! use legalis_core::formal::{eval, from_context, lower, replay, to_context, Truth};
//! use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
//! use std::collections::HashMap;
//!
//! let statutes = vec![
//!     Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
//!         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
//! ];
//! let lowered = lower(&statutes).unwrap();
//! let attributes = HashMap::from([("age".to_string(), "30".to_string())]);
//! let assignment = from_context(lowered.spec(), &AttributeBasedContext::new(attributes)).unwrap();
//! // Back to a case, and through the real evaluator.
//! let case = to_context(lowered.spec(), &assignment).unwrap();
//! assert_eq!(replay(&statutes, &case), vec![Truth::True]);
//! assert_eq!(eval(lowered.spec(), &assignment).unwrap().statutes(), &[Truth::True]);
//! ```

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;

use super::error::FormalError;
use super::eval::{Assignment, Truth, Value};
use super::exact;
use super::fact::{Fact, FactId, Origin, day_number};
use super::lower::integer_value;
use super::number::Int;
use super::reading::Reason;
use super::regex_text;
use super::spec::FormalSpec;
use crate::applicability::{Applicability, Unsized, assess};
use crate::{DurationUnit, EvaluationContext, RegionType, RelationshipType, Statute};

fn number(text: Option<String>) -> Option<f64> {
    text.and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

fn observe<C: EvaluationContext + ?Sized>(
    spec: &FormalSpec,
    fact: &Fact,
    ctx: &C,
) -> Result<Value, FormalError> {
    let nat = |v: Option<i128>| Value::Int(Int::new(v.unwrap_or(0)));
    let formula = |f: &str| ctx.try_evaluate_formula(f).ok().filter(|v| v.is_finite());
    let abstraction = |id: &str| {
        spec.abstractions()
            .iter()
            .find(|a| a.id() == id)
            .map(|a| a.condition().evaluate_with_depth(&Unsized::new(ctx), 0))
            .and_then(Result::ok)
    };
    Ok(match fact.origin() {
        Origin::AgeKnown => Value::Bool(ctx.get_age().is_some()),
        Origin::Age => nat(ctx.get_age().map(i128::from)),
        Origin::IncomeKnown => Value::Bool(ctx.get_income().is_some()),
        Origin::Income => nat(ctx.get_income().map(i128::from)),
        Origin::DateKnown => Value::Bool(ctx.get_current_date().is_some()),
        Origin::DateDay => nat(ctx.get_current_date().map(day_number)),
        Origin::TimestampKnown => Value::Bool(ctx.get_current_timestamp().is_some()),
        Origin::Timestamp => nat(ctx.get_current_timestamp().map(i128::from)),
        Origin::ResidencyKnown => Value::Bool(ctx.get_residency_months().is_some()),
        Origin::ResidencyMonths => nat(ctx.get_residency_months().map(i128::from)),
        Origin::DurationKnown { unit } => Value::Bool(ctx.get_duration(*unit).is_some()),
        Origin::Duration { unit } => nat(ctx.get_duration(*unit).map(i128::from)),
        Origin::PercentageKnown { context } => Value::Bool(ctx.get_percentage(context).is_some()),
        Origin::Percentage { context } => nat(ctx.get_percentage(context).map(i128::from)),
        Origin::AttributePresent { key } => Value::Bool(ctx.get_attribute(key).is_some()),
        Origin::AttributeSymbol { key } => nat(ctx
            .get_attribute(key)
            .and_then(|text| fact.symbols().iter().position(|s| *s == text))
            .map(|i| i as i128 + 1)),
        Origin::AttributeMatches { key, pattern } => Value::Bool(
            ctx.get_attribute(key)
                .is_some_and(|text| crate::pattern::is_match(pattern, &text) == Ok(true)),
        ),
        Origin::NumberKnown { key } => Value::Bool(number(ctx.get_attribute(key)).is_some()),
        Origin::NumberCell { key } => {
            nat(number(ctx.get_attribute(key)).map(|v| exact::cell_of(fact.cuts(), v) as i128))
        }
        Origin::NumberInteger { key } => match number(ctx.get_attribute(key)) {
            None => nat(None),
            Some(v) => nat(Some(integer_value(v).ok_or_else(|| {
                FormalError::OutOfDomain {
                    fact: fact.name().to_string(),
                    detail: format!(
                        "{v} is not an integer of magnitude at most {}",
                        super::fact::INTEGER_ATTRIBUTE_BOUND
                    ),
                }
            })?)),
        },
        Origin::RegionKnown {
            region_type,
            region_id,
        } => Value::Bool(ctx.try_check_geographic(*region_type, region_id).is_some()),
        Origin::RegionIn {
            region_type,
            region_id,
        } => Value::Bool(ctx.try_check_geographic(*region_type, region_id) == Some(true)),
        Origin::RelationshipKnown {
            relationship_type,
            target,
        } => Value::Bool(
            ctx.try_check_relationship(*relationship_type, target.as_deref())
                .is_some(),
        ),
        Origin::RelationshipHolds {
            relationship_type,
            target,
        } => Value::Bool(
            ctx.try_check_relationship(*relationship_type, target.as_deref()) == Some(true),
        ),
        Origin::FormulaDefined { formula: f } => Value::Bool(formula(f).is_some()),
        Origin::FormulaCell { formula: f } => {
            nat(formula(f).map(|v| exact::cell_of(fact.cuts(), v) as i128))
        }
        Origin::AbstractionDecided { id } => Value::Bool(abstraction(id).is_some()),
        Origin::AbstractionHolds { id } => Value::Bool(abstraction(id) == Some(true)),
    })
}

/// Reads every fact of `spec` from `ctx`.
///
/// The facts of an abstraction are read by running the evaluator on the
/// abstracted condition, so the assignment always describes what the
/// evaluator does in this context.
///
/// # Errors
///
/// [`FormalError::OutOfDomain`] when the case violates an
/// [`crate::formal::Assumption`] of the specification (the value is never
/// replaced by a nearby one).
pub fn from_context<C: EvaluationContext + ?Sized>(
    spec: &FormalSpec,
    ctx: &C,
) -> Result<Assignment, FormalError> {
    spec.schema()
        .facts()
        .iter()
        .map(|fact| observe(spec, fact, ctx))
        .collect::<Result<Vec<_>, _>>()
        .map(Assignment::new)
}

/// A case in the form of an evaluation context: exactly the answers an
/// assignment contains, and "unknown" for everything else.
///
/// Its accessors are independent of one another, as
/// [`EvaluationContext`] allows: `get_age` does not look at an attribute
/// named `age`.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CaseContext {
    attributes: BTreeMap<String, String>,
    age: Option<u32>,
    income: Option<u64>,
    date: Option<NaiveDate>,
    timestamp: Option<i64>,
    residency: Option<u32>,
    durations: Vec<(DurationUnit, u32)>,
    percentages: BTreeMap<String, u32>,
    regions: Vec<(RegionType, String, bool)>,
    relationships: Vec<(RelationshipType, Option<String>, bool)>,
    formulas: BTreeMap<String, f64>,
}

impl CaseContext {
    /// The attributes of the case.
    #[must_use]
    pub fn attributes(&self) -> &BTreeMap<String, String> {
        &self.attributes
    }

    /// The values the case gives to formulas, by formula text.
    #[must_use]
    pub fn formulas(&self) -> &BTreeMap<String, f64> {
        &self.formulas
    }

    /// A description of the case, one line for each answer it contains.
    #[must_use]
    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let mut put = |name: &str, value: Option<String>| {
            if let Some(v) = value {
                lines.push(format!("{name} = {v}"));
            }
        };
        put("age", self.age.map(|v| v.to_string()));
        put("income", self.income.map(|v| v.to_string()));
        put("date", self.date.map(|v| v.to_string()));
        put("timestamp", self.timestamp.map(|v| v.to_string()));
        put("residency months", self.residency.map(|v| v.to_string()));
        for (unit, v) in &self.durations {
            put(&format!("duration in {unit:?}"), Some(v.to_string()));
        }
        for (context, v) in &self.percentages {
            put(&format!("percentage {context:?}"), Some(v.to_string()));
        }
        for (t, id, v) in &self.regions {
            put(&format!("in region {t:?} {id:?}"), Some(v.to_string()));
        }
        for (t, target, v) in &self.relationships {
            put(
                &format!("relationship {t:?} with {target:?}"),
                Some(v.to_string()),
            );
        }
        for (key, v) in &self.attributes {
            put(&format!("attribute {key:?}"), Some(format!("{v:?}")));
        }
        for (formula, v) in &self.formulas {
            put(&format!("formula {formula:?}"), Some(v.to_string()));
        }
        lines
    }
}

impl CaseContext {
    /// The attributes under which an `AttributeBasedContext` (the
    /// attributes of one entity) gives the answers of this case: the
    /// attributes of the case, and for every other answer the attribute
    /// that context reads it from (`age`, `income`, `current_date`,
    /// `current_timestamp`, `residency_months`, `duration_<unit>`,
    /// `percentage_<context>`, the lists `region.<type>` and
    /// `relationship.<type>`).
    ///
    /// The answers of a case are independent of one another; those of an
    /// entity are not. Formula values are not carried (an entity computes a
    /// formula from its attributes), so the context may still answer a
    /// formula differently: ask the context itself, for instance with
    /// [`crate::formal::Statement::shown_in`].
    ///
    /// ```
    /// use legalis_core::formal::{lower, to_context, from_context};
    /// use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
    /// use std::collections::HashMap;
    ///
    /// let s = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"))
    ///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
    /// let lowered = lower(&[s]).unwrap();
    /// let person = AttributeBasedContext::new(HashMap::from([("age".to_string(), "70".to_string())]));
    /// let case = to_context(lowered.spec(), &from_context(lowered.spec(), &person).unwrap()).unwrap();
    /// assert_eq!(case.as_attributes().unwrap().get("age").map(String::as_str), Some("70"));
    /// ```
    ///
    /// # Errors
    ///
    /// A description of the clash when no set of attributes gives these
    /// answers: an attribute of the case that another answer would have to
    /// overwrite (the age 65 with an attribute `age` of `"0"`), an untyped
    /// `region` or `relationship` list next to typed answers, or a
    /// relationship known to hold with some target but with none named.
    pub fn as_attributes(&self) -> Result<BTreeMap<String, String>, String> {
        let mut out = self.attributes.clone();
        let mut put = |key: String, value: String| -> Result<(), String> {
            match out.get(&key) {
                Some(existing) if *existing != value => Err(format!(
                    "the case gives the attribute {key:?} the value {existing:?}, but another of \
                     its answers needs {value:?} there"
                )),
                _ => {
                    out.insert(key, value);
                    Ok(())
                }
            }
        };
        if let Some(v) = self.age {
            put("age".to_string(), v.to_string())?;
        }
        if let Some(v) = self.income {
            put("income".to_string(), v.to_string())?;
        }
        if let Some(v) = self.date {
            put("current_date".to_string(), v.format("%Y-%m-%d").to_string())?;
        }
        if let Some(v) = self.timestamp {
            put("current_timestamp".to_string(), v.to_string())?;
        }
        if let Some(v) = self.residency {
            put("residency_months".to_string(), v.to_string())?;
        }
        for (unit, v) in &self.durations {
            put(format!("duration_{unit:?}").to_lowercase(), v.to_string())?;
        }
        for (context, v) in &self.percentages {
            put(format!("percentage_{context}"), v.to_string())?;
        }
        let lists = |base: &str,
                     entries: Vec<(String, Option<&str>, bool)>|
         -> Result<Vec<(String, String)>, String> {
            if !entries.is_empty() && self.attributes.contains_key(base) {
                return Err(format!(
                    "the case has an untyped {base:?} attribute next to typed answers"
                ));
            }
            let mut by_type: BTreeMap<String, (Vec<String>, bool)> = BTreeMap::new();
            for (key, target, holds) in &entries {
                let slot = by_type.entry(key.clone()).or_default();
                match (target, holds) {
                    (Some(t), true) => slot.0.push((*t).to_string()),
                    (None, true) => slot.1 = true,
                    _ => {}
                }
            }
            for (key, target, holds) in &entries {
                if target.is_none() && !holds && by_type.get(key).is_some_and(|s| !s.0.is_empty()) {
                    return Err(format!(
                        "the case says no {base} of type {key} holds, and that one does"
                    ));
                }
            }
            by_type
                .into_iter()
                .map(|(key, (ids, some))| {
                    if some && ids.is_empty() {
                        Err(format!(
                            "the case says some {base} of type {key} holds without naming one"
                        ))
                    } else if ids.iter().any(|i| i.contains(',') || i.trim() != i) {
                        Err(format!(
                            "a {base} id of type {key} cannot be written in a list"
                        ))
                    } else {
                        Ok((format!("{base}.{key}"), ids.join(",")))
                    }
                })
                .collect()
        };
        let regions = self
            .regions
            .iter()
            .map(|(t, id, v)| (crate::trait_impls::region_key(*t), Some(id.as_str()), *v))
            .collect();
        let relationships = self
            .relationships
            .iter()
            .map(|(t, target, v)| {
                (
                    crate::trait_impls::relationship_key(*t),
                    target.as_deref(),
                    *v,
                )
            })
            .collect();
        for (key, value) in lists("region", regions)?
            .into_iter()
            .chain(lists("relationship", relationships)?)
        {
            put(key, value)?;
        }
        Ok(out)
    }
}

impl EvaluationContext for CaseContext {
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.attributes.get(key).cloned()
    }
    fn get_age(&self) -> Option<u32> {
        self.age
    }
    fn get_income(&self) -> Option<u64> {
        self.income
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        self.date
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        self.timestamp
    }
    fn check_geographic(&self, region_type: RegionType, region_id: &str) -> bool {
        self.try_check_geographic(region_type, region_id) == Some(true)
    }
    fn check_relationship(
        &self,
        relationship_type: RelationshipType,
        target: Option<&str>,
    ) -> bool {
        self.try_check_relationship(relationship_type, target) == Some(true)
    }
    fn get_residency_months(&self) -> Option<u32> {
        self.residency
    }
    fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
        self.durations
            .iter()
            .find(|(u, _)| *u == unit)
            .map(|(_, v)| *v)
    }
    fn get_percentage(&self, context: &str) -> Option<u32> {
        self.percentages.get(context).copied()
    }
    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.formulas.get(formula).copied()
    }
    fn try_check_geographic(&self, region_type: RegionType, region_id: &str) -> Option<bool> {
        self.regions
            .iter()
            .find(|(t, id, _)| *t == region_type && id == region_id)
            .map(|(_, _, v)| *v)
    }
    fn try_check_relationship(
        &self,
        relationship_type: RelationshipType,
        target: Option<&str>,
    ) -> Option<bool> {
        self.relationships
            .iter()
            .find(|(t, id, _)| *t == relationship_type && id.as_deref() == target)
            .map(|(_, _, v)| *v)
    }
    fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
        self.formulas
            .get(formula)
            .copied()
            .ok_or_else(|| format!("the case gives no value to the formula {formula:?}"))
    }
}

fn unrealizable(fact: &str, detail: impl Into<String>) -> FormalError {
    FormalError::Unrealizable {
        fact: fact.to_string(),
        detail: detail.into(),
    }
}

/// What an assignment says about the text of one attribute.
#[derive(Default)]
struct TextView<'a> {
    present: Option<bool>,
    symbol: Option<(i128, &'a [String])>,
    matches: Vec<(&'a str, bool)>,
    number_known: Option<bool>,
    cell: Option<(i128, &'a Fact)>,
    integer: Option<i128>,
}

impl TextView<'_> {
    /// Whether `text` is an attribute value with exactly these facts.
    fn fits(&self, text: &str) -> bool {
        let value = number(Some(text.to_string()));
        let code = |symbols: &[String]| {
            symbols
                .iter()
                .position(|s| s == text)
                .map_or(0, |i| i as i128 + 1)
        };
        self.symbol
            .is_none_or(|(want, symbols)| code(symbols) == want)
            && self
                .matches
                .iter()
                .all(|(p, want)| crate::pattern::is_match(p, text) == Ok(*want))
            && self.number_known.is_none_or(|want| value.is_some() == want)
            && self.cell.is_none_or(|(want, fact)| {
                value.map_or(0, |v| exact::cell_of(fact.cuts(), v) as i128) == want
            })
            && self
                .integer
                .is_none_or(|want| value.map_or(Some(0), integer_value) == Some(want))
    }

    /// A text with these facts, or `None` when the attribute is absent.
    fn realize(&self, key: &str) -> Result<Option<String>, FormalError> {
        let wanted = self.matches.iter().any(|(_, m)| *m)
            || self.symbol.is_some_and(|(code, _)| code > 0)
            || self.number_known == Some(true);
        if !self.present.unwrap_or(wanted) {
            return if wanted {
                Err(unrealizable(
                    &Origin::AttributePresent {
                        key: key.to_string(),
                    }
                    .name(),
                    "an absent attribute has no text, no number and matches nothing",
                ))
            } else {
                Ok(None)
            };
        }
        let mut candidates: Vec<String> = Vec::new();
        if let Some((code, symbols)) = self.symbol
            && let Some(text) = usize::try_from(code - 1).ok().and_then(|i| symbols.get(i))
        {
            candidates.push(text.clone());
        }
        let numeric = self.number_known != Some(false);
        if numeric {
            let values: Vec<f64> = match (self.integer, self.cell) {
                (Some(n), _) => vec![n as f64],
                (None, Some((cell, fact))) => {
                    let cell = usize::try_from(cell).unwrap_or(0);
                    vec![
                        exact::representative(fact.cuts(), cell),
                        exact::cell_floor(fact.cuts(), cell),
                    ]
                }
                (None, None) => vec![0.0, 1.0, -1.0, 0.5],
            };
            for v in values {
                let plain = format!("{v}");
                candidates.extend([
                    plain.clone(),
                    format!("{v:?}"),
                    format!("{v:e}"),
                    format!("+{plain}"),
                    format!("{plain}e0"),
                ]);
            }
        }
        let literal: Vec<&str> = self
            .matches
            .iter()
            .filter(|(_, m)| *m)
            .map(|(p, _)| *p)
            .collect();
        candidates.extend(["", "-", "unlisted", "NaN", "~"].map(str::to_string));
        candidates.extend(literal.iter().map(|p| p.to_string()));
        candidates.push(literal.concat());
        candidates.push(literal.join(" "));
        // Texts written from the expressions themselves (untrusted: each
        // is tested by `fits`), and small changes of them for the
        // expressions the text must not match.
        let written: Vec<Vec<String>> = literal.iter().map(|p| regex_text::candidates(p)).collect();
        let firsts: Vec<&str> = written
            .iter()
            .filter_map(|w| w.first().map(String::as_str))
            .collect();
        let mut generated: Vec<String> = written.iter().flatten().cloned().collect();
        if firsts.len() > 1 {
            generated.push(firsts.concat());
            generated.push(firsts.join(" "));
        }
        if self.matches.iter().any(|(_, m)| !*m) {
            let changed: Vec<String> = generated
                .iter()
                .flat_map(|t| regex_text::mutations(t))
                .collect();
            generated.extend(changed);
        }
        candidates.extend(generated);
        candidates
            .into_iter()
            .find(|text| self.fits(text))
            .map(Some)
            .ok_or_else(|| {
                unrealizable(
                    &Origin::AttributePresent {
                        key: key.to_string(),
                    }
                    .name(),
                    "no text was found that has exactly the facts assigned to this attribute",
                )
            })
    }
}

/// The case `assignment` describes, as a context for the evaluator.
///
/// The facts of abstractions cannot be imposed on the evaluator and are
/// left out; [`replay`] shows what it really answers.
///
/// # Errors
///
/// [`FormalError::BadAssignment`] when the assignment does not fit the
/// schema; [`FormalError::Unrealizable`] when no context has these facts -
/// the assignment violates a domain formula, or no attribute text with the
/// required properties was found. A context is returned only when reading
/// it back with [`from_context`] gives the same assignment.
pub fn to_context(spec: &FormalSpec, assignment: &Assignment) -> Result<CaseContext, FormalError> {
    assignment.check(spec)?;
    let schema = spec.schema();
    let truth = |origin: &Origin| {
        schema
            .find(origin)
            .and_then(|f| assignment.bool(f))
            .unwrap_or(false)
    };
    let narrow =
        |fact: &Fact, n: i128| unrealizable(fact.name(), format!("{n} does not fit the accessor"));
    let mut case = CaseContext::default();
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for (i, fact) in schema.facts().iter().enumerate() {
        let id = FactId(i as u32);
        let known = fact.origin().known().is_some_and(|k| truth(&k));
        let n = assignment.int(id).unwrap_or(0);
        match fact.origin() {
            Origin::Age if known => case.age = Some(u32::try_from(n).map_err(|_| narrow(fact, n))?),
            Origin::Income if known => {
                case.income = Some(u64::try_from(n).map_err(|_| narrow(fact, n))?);
            }
            Origin::DateDay if known => {
                case.date = Some(
                    i32::try_from(n)
                        .ok()
                        .and_then(NaiveDate::from_num_days_from_ce_opt)
                        .ok_or_else(|| narrow(fact, n))?,
                );
            }
            Origin::Timestamp if known => {
                case.timestamp = Some(i64::try_from(n).map_err(|_| narrow(fact, n))?);
            }
            Origin::ResidencyMonths if known => {
                case.residency = Some(u32::try_from(n).map_err(|_| narrow(fact, n))?);
            }
            Origin::Duration { unit } if known => {
                case.durations
                    .push((*unit, u32::try_from(n).map_err(|_| narrow(fact, n))?));
            }
            Origin::Percentage { context } if known => {
                case.percentages.insert(
                    context.clone(),
                    u32::try_from(n).map_err(|_| narrow(fact, n))?,
                );
            }
            Origin::RegionIn {
                region_type,
                region_id,
            } if known => {
                let inside = assignment.bool(id).unwrap_or(false);
                case.regions.push((*region_type, region_id.clone(), inside));
            }
            Origin::RelationshipHolds {
                relationship_type,
                target,
            } if known => {
                let holds = assignment.bool(id).unwrap_or(false);
                case.relationships
                    .push((*relationship_type, target.clone(), holds));
            }
            Origin::FormulaDefined { formula }
                if assignment.bool(id) == Some(true)
                    && schema
                        .find(&Origin::FormulaCell {
                            formula: formula.clone(),
                        })
                        .is_none() =>
            {
                // No test distinguishes its finite values: any will do.
                case.formulas.insert(formula.clone(), 0.0);
            }
            Origin::FormulaCell { formula } if known => {
                let cell = usize::try_from(n).unwrap_or(0);
                case.formulas
                    .insert(formula.clone(), exact::representative(fact.cuts(), cell));
            }
            Origin::AttributePresent { key }
            | Origin::AttributeSymbol { key }
            | Origin::AttributeMatches { key, .. }
            | Origin::NumberKnown { key }
            | Origin::NumberCell { key }
            | Origin::NumberInteger { key } => {
                keys.insert(key.as_str());
            }
            _ => {}
        }
    }
    for key in keys {
        let mut view = TextView::default();
        for (i, fact) in schema.facts().iter().enumerate() {
            let id = FactId(i as u32);
            match fact.origin() {
                Origin::AttributePresent { key: k } if k == key => {
                    view.present = assignment.bool(id);
                }
                Origin::AttributeSymbol { key: k } if k == key => {
                    view.symbol = assignment.int(id).map(|c| (c, fact.symbols()));
                }
                Origin::AttributeMatches { key: k, pattern } if k == key => {
                    view.matches
                        .push((pattern, assignment.bool(id).unwrap_or(false)));
                }
                Origin::NumberKnown { key: k } if k == key => {
                    view.number_known = assignment.bool(id);
                }
                Origin::NumberCell { key: k } if k == key => {
                    view.cell = assignment.int(id).map(|c| (c, fact));
                }
                Origin::NumberInteger { key: k } if k == key => {
                    view.integer = assignment.int(id);
                }
                _ => {}
            }
        }
        if let Some(text) = view.realize(key)? {
            case.attributes.insert(key.to_string(), text);
        }
    }
    // The context must be this case and no other.
    let again = from_context(spec, &case)?;
    for (i, fact) in schema.facts().iter().enumerate() {
        let free = matches!(
            fact.origin(),
            Origin::AbstractionDecided { .. } | Origin::AbstractionHolds { .. }
        );
        if !free && again.values().get(i) != assignment.values().get(i) {
            return Err(unrealizable(
                fact.name(),
                "the assignment violates a domain formula: no context reads back as it",
            ));
        }
    }
    Ok(case)
}

/// The applicability of each statute in the context, decided by
/// [`crate::applicability::assess`] - the ordinary evaluator, not the
/// specification.
#[must_use]
pub fn replay<C: EvaluationContext + ?Sized>(statutes: &[Statute], context: &C) -> Vec<Truth> {
    statutes
        .iter()
        .map(|s| match assess(s, context) {
            Applicability::Applies => Truth::True,
            Applicability::DoesNotApply(_) => Truth::False,
            Applicability::Undetermined(_) => Truth::Undetermined(Reason::Evaluator),
        })
        .collect()
}
