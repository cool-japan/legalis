//! Raising: from a specification back to statutes.
//!
//! [`raise`] is the inverse of [`crate::formal::lower`]. For every reading
//! it proposes the canonical [`Condition`] - facts go back to the accessors
//! of their origin, a guarded comparison becomes `Age`, `Income`,
//! `Threshold` and so on, the left-to-right connectives become `And` and
//! `Or`, a weighted combination becomes `Composite`, an abstraction becomes
//! the condition it stands for. Nothing is trusted at this point: the
//! proposal is lowered again, and a statute is returned only when its
//! reading has the same structural hash as the reading it was raised from.
//! A part that has no statute form is reported and left out, never
//! approximated.
//!
//! ```
//! use legalis_core::formal::{lower, raise};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
//!     .with_precondition(Condition::not(Condition::age(ComparisonOp::LessThan, 18)));
//! let lowered = lower(&[statute]).unwrap();
//! let raised = raise(lowered.spec()).unwrap();
//! assert!(raised.diagnostics().is_empty());
//! // The raised statute reads exactly as the original did.
//! let again = lower(raised.statutes()).unwrap();
//! assert_eq!(
//!     again.spec().digests().unwrap().reading(again.spec().statutes()[0].applicability()),
//!     lowered.spec().digests().unwrap().reading(lowered.spec().statutes()[0].applicability()),
//! );
//! ```

use std::collections::BTreeSet;

use chrono::NaiveDate;

use super::error::FormalError;
use super::fact::{CellTest, FactId, Origin};
use super::formula::{Formula, FormulaId, Rel};
use super::lower::{LeafLowering, lower};
use super::number::Int;
use super::reading::{Reading, ReadingId, Reason};
use super::spec::{Diagnostic, DiagnosticKind, FormalSpec, StatuteSpec};
use crate::{
    ComparisonOp, Condition, MAX_CONDITION_DEPTH, Statute, StatuteException, TemporalValidity,
};

/// The most condition nodes one raised statute may have.
const MAX_RAISED_NODES: usize = 1 << 20;

const OPERATORS: [ComparisonOp; 6] = [
    ComparisonOp::Equal,
    ComparisonOp::NotEqual,
    ComparisonOp::GreaterThan,
    ComparisonOp::GreaterOrEqual,
    ComparisonOp::LessThan,
    ComparisonOp::LessOrEqual,
];

/// The result of [`raise`].
#[derive(Debug, Clone)]
pub struct Raised {
    statutes: Vec<Statute>,
    diagnostics: Vec<Diagnostic>,
}

impl Raised {
    /// The statutes that were raised, in the order of the specification.
    /// Lowering them gives, for each, the reading it was raised from.
    #[must_use]
    pub fn statutes(&self) -> &[Statute] {
        &self.statutes
    }

    /// One diagnostic for each statute that was left out, and one for each
    /// statute whose specificity changed.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// The statutes, by value.
    #[must_use]
    pub fn into_statutes(self) -> Vec<Statute> {
        self.statutes
    }
}

struct Raiser<'a> {
    spec: &'a FormalSpec,
    leaves: LeafLowering,
    nodes: usize,
}

type Attempt<T> = Result<T, String>;

fn balanced(mut items: Vec<Condition>, and: bool) -> Attempt<Condition> {
    while items.len() > 1 {
        let mut next = Vec::with_capacity(items.len() / 2 + 1);
        let mut it = items.into_iter();
        while let Some(l) = it.next() {
            next.push(match it.next() {
                Some(r) if and => Condition::And(Box::new(l), Box::new(r)),
                Some(r) => Condition::Or(Box::new(l), Box::new(r)),
                None => l,
            });
        }
        items = next;
    }
    items
        .pop()
        .ok_or_else(|| "a connective without operands".to_string())
}

impl Raiser<'_> {
    fn formula(&self, id: FormulaId) -> Attempt<&Formula> {
        self.spec
            .formulas()
            .node(id)
            .ok_or_else(|| "a formula out of range".to_string())
    }

    fn origin(&self, fact: FactId) -> Attempt<&Origin> {
        self.spec
            .schema()
            .get(fact)
            .map(|f| f.origin())
            .ok_or_else(|| "a fact out of range".to_string())
    }

    /// The proposition facts a formula is a conjunction of, and the other
    /// conjuncts.
    fn conjuncts(&self, id: FormulaId) -> Attempt<(Vec<&Origin>, Vec<FormulaId>)> {
        let parts: Vec<FormulaId> = match self.formula(id)? {
            Formula::And(v) => v.clone(),
            Formula::True => Vec::new(),
            _ => vec![id],
        };
        let mut props = Vec::new();
        let mut rest = Vec::new();
        for p in parts {
            match self.formula(p)? {
                Formula::Prop(f) => props.push(self.origin(*f)?),
                _ => rest.push(p),
            }
        }
        Ok((props, rest))
    }

    /// Every linear atom in the formulas `roots`: its terms and bound.
    fn linear_atoms(&self, roots: &[FormulaId]) -> Vec<(Vec<(FactId, i128)>, i128)> {
        let mut found = Vec::new();
        let mut todo: Vec<FormulaId> = roots.to_vec();
        let mut seen = BTreeSet::new();
        while let Some(id) = todo.pop() {
            if !seen.insert(id) {
                continue;
            }
            match self.spec.formulas().node(id) {
                Some(Formula::Linear { terms, bound, .. }) => found.push((
                    terms.iter().map(|(f, c)| (*f, c.get())).collect(),
                    bound.get(),
                )),
                Some(Formula::Not(a)) => todo.push(*a),
                Some(Formula::And(v) | Formula::Or(v)) => todo.extend(v.iter().copied()),
                _ => {}
            }
        }
        found
    }

    /// The comparison a formula makes on the single fact `origin`.
    fn comparison(&self, holds: FormulaId, origin: &Origin) -> Attempt<(ComparisonOp, i128)> {
        let (inner, negated) = match self.formula(holds)? {
            Formula::Not(a) => (self.formula(*a)?, true),
            other => (other, false),
        };
        if let Formula::Linear { terms, rel, bound } = inner
            && let [(fact, c)] = terms.as_slice()
            && c.get() == 1
            && self.origin(*fact)? == origin
        {
            return Ok((
                match (rel, negated) {
                    (Rel::Le, false) => ComparisonOp::LessOrEqual,
                    (Rel::Le, true) => ComparisonOp::GreaterThan,
                    (Rel::Eq, false) => ComparisonOp::Equal,
                    (Rel::Eq, true) => ComparisonOp::NotEqual,
                },
                bound.get(),
            ));
        }
        Err(format!("no single comparison of {}", origin.name()))
    }

    /// The date range a formula over the day fact describes.
    fn date_range(&self, holds: FormulaId) -> Attempt<(Option<NaiveDate>, Option<NaiveDate>)> {
        let parts: Vec<FormulaId> = match self.formula(holds)? {
            Formula::True => Vec::new(),
            Formula::And(v) => v.clone(),
            _ => vec![holds],
        };
        let date = |n: i128| {
            i32::try_from(n)
                .ok()
                .and_then(NaiveDate::from_num_days_from_ce_opt)
                .ok_or_else(|| format!("day {n} is no date"))
        };
        let (mut start, mut end) = (None, None);
        for p in parts {
            match self.comparison(p, &Origin::DateDay)? {
                (ComparisonOp::LessOrEqual, n) if end.is_none() => end = Some(date(n)?),
                (ComparisonOp::GreaterThan, n) if start.is_none() => start = Some(date(n + 1)?),
                _ => return Err("not a range of days".to_string()),
            }
        }
        Ok((start, end))
    }

    /// The texts a formula over the symbol fact of `key` lists, and whether
    /// it negates the list.
    fn text_set(&self, holds: FormulaId, key: &str) -> Attempt<(Vec<String>, bool)> {
        let (inner, negated) = match self.formula(holds)? {
            Formula::Not(a) => (*a, true),
            Formula::True => return Ok((Vec::new(), true)),
            _ => (holds, false),
        };
        let parts: Vec<FormulaId> = match self.formula(inner)? {
            Formula::False => Vec::new(),
            Formula::Or(v) => v.clone(),
            _ => vec![inner],
        };
        let mut values = Vec::with_capacity(parts.len());
        for p in parts {
            match self.formula(p)? {
                Formula::IsSymbol { fact, code } if matches!(self.origin(*fact)?, Origin::AttributeSymbol { key: k } if k == key) =>
                {
                    let text = self
                        .spec
                        .schema()
                        .get(*fact)
                        .and_then(|f| f.symbols().get((*code as usize).wrapping_sub(1)))
                        .ok_or_else(|| "a symbol code out of range".to_string())?;
                    values.push(text.clone());
                }
                _ => return Err(format!("not a list of texts of attribute {key:?}")),
            }
        }
        Ok((values, negated))
    }

    /// The conditions an atom could come from. Each is checked by lowering
    /// it; a wrong proposal costs nothing but time.
    fn candidates(&self, defined: FormulaId, holds: FormulaId, reason: Reason) -> Vec<Condition> {
        let mut out: Vec<Condition> = Vec::new();
        let Ok((guards, rest)) = self.conjuncts(defined) else {
            return out;
        };
        let constant = match self.formula(holds) {
            Ok(Formula::True) => Some(ComparisonOp::Equal),
            Ok(Formula::False) => Some(ComparisonOp::NotEqual),
            _ => None,
        };
        if guards.is_empty() && rest.is_empty() {
            if let Some(operator) = constant {
                out.push(Condition::Threshold {
                    attributes: Vec::new(),
                    operator,
                    value: 0.0,
                });
            }
            match self.formula(holds) {
                Ok(Formula::Prop(f)) => {
                    if let Ok(Origin::AttributePresent { key }) = self.origin(*f) {
                        out.push(Condition::HasAttribute { key: key.clone() });
                    }
                }
                Ok(Formula::IsSymbol { fact, .. }) => {
                    if let Ok(Origin::AttributeSymbol { key }) = self.origin(*fact)
                        && let Ok((values, false)) = self.text_set(holds, key)
                        && let [value] = values.as_slice()
                    {
                        out.push(Condition::AttributeEquals {
                            key: key.clone(),
                            value: value.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        let integer = |origin: Origin, make: &dyn Fn(ComparisonOp, i128) -> Option<Condition>| {
            self.comparison(holds, &origin)
                .ok()
                .map(|(op, n)| match (op, n) {
                    // The two comparisons with zero of an unsigned value
                    // that have one answer in every case.
                    (ComparisonOp::LessOrEqual, -1) => (ComparisonOp::LessThan, 0),
                    (ComparisonOp::GreaterThan, -1) => (ComparisonOp::GreaterOrEqual, 0),
                    other => other,
                })
                .and_then(|(op, n)| make(op, n))
        };
        if let ([guard], true) = (guards.as_slice(), rest.is_empty()) {
            let proposal = match guard {
                Origin::AgeKnown => integer(Origin::Age, &|operator, n| {
                    Some(Condition::Age {
                        operator,
                        value: u32::try_from(n).ok()?,
                    })
                }),
                Origin::IncomeKnown => integer(Origin::Income, &|operator, n| {
                    Some(Condition::Income {
                        operator,
                        value: u64::try_from(n).ok()?,
                    })
                }),
                Origin::ResidencyKnown => integer(Origin::ResidencyMonths, &|operator, n| {
                    Some(Condition::ResidencyDuration {
                        operator,
                        months: u32::try_from(n).ok()?,
                    })
                }),
                Origin::DurationKnown { unit } => {
                    integer(Origin::Duration { unit: *unit }, &|operator, n| {
                        Some(Condition::Duration {
                            operator,
                            value: u32::try_from(n).ok()?,
                            unit: *unit,
                        })
                    })
                }
                Origin::PercentageKnown { context } => integer(
                    Origin::Percentage {
                        context: context.clone(),
                    },
                    &|operator, n| {
                        Some(Condition::Percentage {
                            operator,
                            value: u32::try_from(n).ok()?,
                            context: context.clone(),
                        })
                    },
                ),
                Origin::DateKnown => self
                    .date_range(holds)
                    .ok()
                    .map(|(start, end)| Condition::DateRange { start, end }),
                Origin::TimestampKnown => constant.map(|operator| Condition::Temporal {
                    base_value: 0.0,
                    reference_time: 0,
                    rate: 0.0,
                    operator,
                    target_value: 0.0,
                }),
                Origin::RegionKnown {
                    region_type,
                    region_id,
                } => Some(Condition::Geographic {
                    region_type: *region_type,
                    region_id: region_id.clone(),
                }),
                Origin::RelationshipKnown {
                    relationship_type,
                    target,
                } => Some(Condition::EntityRelationship {
                    relationship_type: *relationship_type,
                    target_entity_id: target.clone(),
                }),
                Origin::AbstractionDecided { id } => self
                    .spec
                    .abstractions()
                    .iter()
                    .find(|a| a.id() == id)
                    .map(|a| a.condition().clone()),
                Origin::AttributePresent { key } => {
                    let (inner, negated) = match self.formula(holds) {
                        Ok(Formula::Not(a)) => (*a, true),
                        _ => (holds, false),
                    };
                    if let Ok(Formula::Prop(f)) = self.formula(inner)
                        && let Ok(Origin::AttributeMatches { pattern, .. }) = self.origin(*f)
                    {
                        out.push(Condition::Pattern {
                            attribute: key.clone(),
                            pattern: pattern.clone(),
                            negated,
                        });
                    }
                    self.text_set(holds, key).ok().map(|(values, negated)| {
                        Condition::SetMembership {
                            attribute: key.clone(),
                            values,
                            negated,
                        }
                    })
                }
                _ => None,
            };
            out.extend(proposal);
            // One answer in every case in which the guard holds.
            if let Some(always) = constant {
                let yes = always == ComparisonOp::Equal;
                let operator = if yes {
                    ComparisonOp::GreaterOrEqual
                } else {
                    ComparisonOp::LessThan
                };
                match guard {
                    Origin::AgeKnown => out.push(Condition::Age { operator, value: 0 }),
                    Origin::IncomeKnown => out.push(Condition::Income { operator, value: 0 }),
                    Origin::ResidencyKnown => {
                        out.push(Condition::ResidencyDuration {
                            operator,
                            months: 0,
                        });
                    }
                    Origin::DurationKnown { unit } => out.push(Condition::Duration {
                        operator,
                        value: 0,
                        unit: *unit,
                    }),
                    Origin::PercentageKnown { context } => out.push(Condition::Percentage {
                        operator,
                        value: 0,
                        context: context.clone(),
                    }),
                    Origin::DateKnown if !yes => out.push(Condition::DateRange {
                        start: NaiveDate::from_num_days_from_ce_opt(2),
                        end: NaiveDate::from_num_days_from_ce_opt(1),
                    }),
                    Origin::FormulaDefined { formula } => out.push(Condition::Calculation {
                        formula: formula.clone(),
                        operator: if yes {
                            ComparisonOp::NotEqual
                        } else {
                            ComparisonOp::Equal
                        },
                        value: f64::INFINITY,
                    }),
                    _ => {}
                }
            }
        }
        // Tests on floating-point quantities: a formula value, or the
        // numbers of attributes.
        let keys: Vec<&String> = guards
            .iter()
            .filter_map(|g| match g {
                Origin::NumberKnown { key } => Some(key),
                _ => None,
            })
            .collect();
        let tests_of = |origin: Origin| {
            self.spec
                .schema()
                .find(&origin)
                .and_then(|f| self.spec.schema().get(f))
                .map(|f| f.tests().to_vec())
                .unwrap_or_default()
        };
        for g in &guards {
            let Origin::FormulaDefined { formula } = g else {
                continue;
            };
            for t in tests_of(Origin::FormulaCell {
                formula: formula.clone(),
            }) {
                if let CellTest::Compare {
                    operator, constant, ..
                } = t
                {
                    out.push(Condition::Calculation {
                        formula: formula.clone(),
                        operator,
                        value: constant.get(),
                    });
                }
            }
        }
        if keys.is_empty() || keys.len() != guards.len() {
            return out;
        }
        let with = |used: &[(String, f64)]| -> Vec<(String, f64)> {
            let mut attributes = used.to_vec();
            for k in &keys {
                if !used.iter().any(|(u, _)| u == *k) {
                    attributes.push(((*k).clone(), 0.0));
                }
            }
            attributes
        };
        if let Some(always) = constant {
            // Attributes that are read as integers because some sum needs
            // them so: a sum over them with one answer in every case keeps
            // that reading, and the assumption that goes with it.
            let summed: Vec<(String, f64)> = keys
                .iter()
                .filter(|k| {
                    let origin = Origin::NumberInteger { key: (**k).clone() };
                    self.spec.schema().find(&origin).is_some()
                })
                .map(|k| ((*k).clone(), 1.0))
                .collect();
            if let Some(first) = summed.first().cloned() {
                let mut used = summed;
                if used.len() == 1 {
                    used.push(first);
                }
                out.push(Condition::Threshold {
                    attributes: with(&used),
                    operator: if always == ComparisonOp::Equal {
                        ComparisonOp::NotEqual
                    } else {
                        ComparisonOp::Equal
                    },
                    value: f64::NAN,
                });
            }
            out.push(Condition::Threshold {
                attributes: with(&[]),
                operator: always,
                value: 0.0,
            });
        }
        for k in &keys {
            for t in tests_of(Origin::NumberCell { key: (*k).clone() }) {
                out.push(match t {
                    CellTest::Compare {
                        multiplier,
                        operator,
                        constant,
                    } => Condition::Threshold {
                        attributes: with(&[((*k).clone(), multiplier.get())]),
                        operator,
                        value: constant.get(),
                    },
                    CellTest::Fuzzy {
                        points,
                        min_membership,
                    } => Condition::Fuzzy {
                        attribute: (*k).clone(),
                        membership_points: points.iter().map(|(x, y)| (x.get(), y.get())).collect(),
                        min_membership: min_membership.get(),
                    },
                });
            }
        }
        // Sums of integer attributes: the coefficients and bounds are in
        // the linear atoms themselves.
        let mut roots = rest.clone();
        roots.push(holds);
        let atoms = self.linear_atoms(&roots);
        let bounds: BTreeSet<i128> = atoms.iter().flat_map(|(_, b)| [*b, *b + 1]).collect();
        let shapes: BTreeSet<Vec<(FactId, i128)>> = atoms.into_iter().map(|a| a.0).collect();
        for terms in shapes {
            let named: Option<Vec<(String, f64)>> = terms
                .iter()
                .map(|(f, c)| match self.origin(*f) {
                    Ok(Origin::NumberInteger { key }) => Some((key.clone(), *c as f64)),
                    _ => None,
                })
                .collect();
            let Some(named) = named else { continue };
            for sign in [1.0, -1.0] {
                let used: Vec<(String, f64)> =
                    named.iter().map(|(k, c)| (k.clone(), c * sign)).collect();
                for bound in &bounds {
                    for operator in OPERATORS {
                        out.push(Condition::Threshold {
                            attributes: with(&used),
                            operator,
                            value: *bound as f64 * sign,
                        });
                    }
                }
            }
        }
        let _ = reason;
        out
    }

    fn atom(&mut self, defined: FormulaId, holds: FormulaId, reason: Reason) -> Attempt<Condition> {
        if matches!(self.formula(defined)?, Formula::False) {
            // Undetermined in every case: the canonical condition with the
            // same reason, where there is one.
            return match reason {
                Reason::Invalid => Ok(Condition::Composite {
                    conditions: Vec::new(),
                    threshold: 0.0,
                }),
                Reason::PatternError => Ok(Condition::Pattern {
                    attribute: String::new(),
                    pattern: "(".to_string(),
                    negated: false,
                }),
                other => Err(format!(
                    "a reading that is undetermined in every case for the reason {other:?} has no condition form"
                )),
            };
        }
        for candidate in self.candidates(defined, holds, reason) {
            if self.leaves.atom(&candidate) == Some((defined, holds, reason)) {
                return Ok(candidate);
            }
        }
        Err("an atom that no condition lowers to".to_string())
    }

    /// The condition of a reading. `fuel` bounds the nesting.
    fn condition(&mut self, id: ReadingId, fuel: usize) -> Attempt<Condition> {
        self.nodes += 1;
        if fuel == 0 || self.nodes > MAX_RAISED_NODES {
            return Err(format!(
                "nested deeper than {MAX_CONDITION_DEPTH} levels or larger than {MAX_RAISED_NODES} conditions"
            ));
        }
        let node = self
            .spec
            .reading(id)
            .ok_or_else(|| "a reading out of range".to_string())?
            .clone();
        let many = |this: &mut Self, ids: &[ReadingId]| -> Attempt<Vec<Condition>> {
            ids.iter().map(|r| this.condition(*r, fuel - 1)).collect()
        };
        match node {
            Reading::Atom {
                defined,
                holds,
                reason,
            } => self.atom(defined, holds, reason),
            Reading::Not(a) => Ok(Condition::Not(Box::new(self.condition(a, fuel - 1)?))),
            Reading::And(v) => balanced(many(self, &v)?, true),
            Reading::Or(v) => balanced(many(self, &v)?, false),
            Reading::Decided { operand, value } => Ok(Condition::Probabilistic {
                condition: Box::new(self.condition(operand, fuel - 1)?),
                probability: if value { 1.0 } else { 0.0 },
                threshold: if value { 0.0 } else { 1.0 },
            }),
            Reading::Weighted {
                operands,
                weights,
                threshold,
                ..
            } => Ok(Condition::Composite {
                conditions: weights
                    .iter()
                    .map(|w| w.get())
                    .zip(many(self, &operands)?.into_iter().map(Box::new))
                    .collect(),
                threshold: threshold.get(),
            }),
            Reading::All(_) | Reading::Any(_) => {
                Err("an order-free combination stands only at the top of a statute".to_string())
            }
        }
    }

    fn statute(&mut self, s: &StatuteSpec) -> Attempt<Statute> {
        let fuel = MAX_CONDITION_DEPTH + 1;
        // The recorded first and last day. That they are the period the
        // reading speaks of is checked with everything else, by lowering
        // the raised statute.
        let date = |day: Option<Int>| -> Attempt<Option<NaiveDate>> {
            day.map(|n| {
                i32::try_from(n.get())
                    .ok()
                    .and_then(NaiveDate::from_num_days_from_ce_opt)
                    .ok_or_else(|| format!("day {n} is no date"))
            })
            .transpose()
        };
        let effective_date = date(s.meta().effective_day())?;
        let expiry_date = date(s.meta().expiry_day())?;
        let moment = |text: Option<&str>| -> Attempt<Option<chrono::DateTime<chrono::Utc>>> {
            text.map(|t| {
                chrono::DateTime::parse_from_rfc3339(t)
                    .map(|d| d.with_timezone(&chrono::Utc))
                    .map_err(|e| format!("{t:?} is no moment ({e})"))
            })
            .transpose()
        };
        let mut statute = Statute::new(s.id(), s.meta().title(), s.effect().to_effect());
        for r in s.preconditions() {
            self.nodes = 0;
            statute.preconditions.push(self.condition(*r, fuel)?);
        }
        for e in s.exceptions() {
            self.nodes = 0;
            statute.exceptions.push(StatuteException {
                id: e.id().to_string(),
                description: e.description().to_string(),
                condition: self.condition(e.reading(), fuel)?,
            });
        }
        statute.discretion_logic = s.meta().discretion_logic().map(str::to_string);
        statute.temporal_validity = TemporalValidity {
            effective_date,
            expiry_date,
            enacted_at: moment(s.standing().enacted_at())?,
            amended_at: moment(s.meta().amended_at())?,
        };
        statute.version = s.meta().version();
        statute.jurisdiction = s.meta().jurisdiction().map(str::to_string);
        statute.derives_from = s.meta().derives_from().to_vec();
        statute.applies_to = s.meta().applies_to().to_vec();
        Ok(statute)
    }
}

fn left_out(diagnostics: &mut Vec<Diagnostic>, s: &StatuteSpec, message: String) {
    diagnostics.push(Diagnostic {
        kind: DiagnosticKind::NotRaisable,
        statute: s.id().to_string(),
        element: String::new(),
        construct: "statute".to_string(),
        message,
    });
}

/// Raises every statute of `spec` that has a statute form.
///
/// A statute is returned only if lowering it, together with the other
/// returned statutes, gives back what it was raised from: the same
/// reading element by element, over the same facts, under the same
/// assumptions and abstractions ([`super::Digests::statute`]). Every
/// other statute is named in a diagnostic of kind
/// [`DiagnosticKind::NotRaisable`].
///
/// A raised statute says what the specification says. Where the
/// specification holds only under an [`super::Assumption`], so does the
/// agreement between a raised statute and the statute the specification
/// was lowered from.
///
/// # Errors
///
/// [`FormalError`] when the specification is malformed or the check by
/// lowering cannot be carried out.
pub fn raise(spec: &FormalSpec) -> Result<Raised, FormalError> {
    spec.validate()?;
    let digests = spec.digests()?;
    let mut raiser = Raiser {
        spec,
        leaves: LeafLowering::new(spec),
        nodes: 0,
    };
    let mut diagnostics = Vec::new();
    let mut kept: Vec<(usize, Statute)> = Vec::new();
    for (i, s) in spec.statutes().iter().enumerate() {
        match raiser.statute(s) {
            Ok(statute) => kept.push((i, statute)),
            Err(why) => left_out(&mut diagnostics, s, why),
        }
    }
    // Lower what was raised; keep only what reads as before. Leaving a
    // statute out can change the tables of the others, so repeat until
    // nothing changes.
    loop {
        let statutes: Vec<Statute> = kept.iter().map(|(_, s)| s.clone()).collect();
        let again = lower(&statutes)?.into_spec();
        let new = again.digests()?;
        let before = kept.len();
        let mut position = 0;
        kept.retain(|(i, _)| {
            let old = &spec.statutes()[*i];
            // The same reading, element by element, over the same facts
            // under the same assumptions and abstractions.
            let same =
                new.statute(position).is_some() && new.statute(position) == digests.statute(*i);
            position += 1;
            if !same {
                left_out(
                    &mut diagnostics,
                    old,
                    "the raised statute does not lower back to the reading it was raised from"
                        .to_string(),
                );
            }
            same
        });
        if kept.len() == before {
            for ((i, _), s) in kept.iter().zip(again.statutes()) {
                let old = &spec.statutes()[*i];
                if s.standing().specificity() != old.standing().specificity() {
                    diagnostics.push(Diagnostic {
                        kind: DiagnosticKind::SpecificityChanged,
                        statute: old.id().to_string(),
                        element: String::new(),
                        construct: "standing".to_string(),
                        message: format!(
                            "the canonical conditions count {} where the specification records {}",
                            s.standing().specificity(),
                            old.standing().specificity()
                        ),
                    });
                }
            }
            break;
        }
    }
    Ok(Raised {
        statutes: kept.into_iter().map(|(_, s)| s).collect(),
        diagnostics,
    })
}
