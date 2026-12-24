//! The value of a specification on one case.
//!
//! [`eval`] is pure and exact: integers are added and compared as
//! integers, nothing is rounded, nothing is read from outside. The value
//! of a reading is one of three ([`Truth`]); the value of a statute is the
//! value of its applicability.
//!
//! ```
//! use legalis_core::formal::{eval, from_context, lower, Truth};
//! use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
//! use std::collections::HashMap;
//!
//! let statute = Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
//! let lowered = lower(&[statute]).unwrap();
//! let case = |age: Option<&str>| {
//!     let attributes: HashMap<String, String> =
//!         age.iter().map(|a| ("age".to_string(), a.to_string())).collect();
//!     let assignment = from_context(lowered.spec(), &AttributeBasedContext::new(attributes)).unwrap();
//!     eval(lowered.spec(), &assignment).unwrap().statute(0).cloned()
//! };
//! assert_eq!(case(Some("30")), Some(Truth::True));
//! assert_eq!(case(Some("12")), Some(Truth::False));
//! // No age: the evaluator reports an error, the reading is undetermined.
//! assert!(matches!(case(None), Some(Truth::Undetermined(_))));
//! ```

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::error::{FormalError, malformed};
use super::fact::{FactId, Sort};
use super::formula::{Formula, FormulaId, FormulaPool, Rel};
use super::number::Int;
use super::reading::{Reading, ReadingId, Reason};
use super::spec::FormalSpec;

/// The value of one fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Value {
    /// The value of a proposition.
    Bool(bool),
    /// The value of a number or the code of a symbol.
    Int(Int),
}

/// A complete case: one value for every fact of a schema, in its order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Assignment {
    values: Vec<Value>,
}

impl Assignment {
    /// The assignment with `values[i]` for fact `i`.
    #[must_use]
    pub fn new(values: Vec<Value>) -> Self {
        Self { values }
    }

    /// The values, in the order of the schema.
    #[must_use]
    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// The value of a fact.
    #[must_use]
    pub fn get(&self, fact: FactId) -> Option<Value> {
        self.values.get(fact.index()).copied()
    }

    /// The value of a proposition fact.
    #[must_use]
    pub fn bool(&self, fact: FactId) -> Option<bool> {
        match self.get(fact)? {
            Value::Bool(b) => Some(b),
            Value::Int(_) => None,
        }
    }

    /// The value of a number or symbol fact.
    #[must_use]
    pub fn int(&self, fact: FactId) -> Option<i128> {
        match self.get(fact)? {
            Value::Int(n) => Some(n.get()),
            Value::Bool(_) => None,
        }
    }

    /// Replaces the value of a fact; `false` when there is no such fact.
    pub fn set(&mut self, fact: FactId, value: Value) -> bool {
        match self.values.get_mut(fact.index()) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    /// Checks that there is one value of the right sort, within the bounds,
    /// for every fact of `spec`.
    ///
    /// # Errors
    ///
    /// [`FormalError::BadAssignment`] naming the first fact that does not
    /// fit.
    pub fn check(&self, spec: &FormalSpec) -> Result<(), FormalError> {
        let facts = spec.schema().facts();
        if facts.len() != self.values.len() {
            return Err(FormalError::BadAssignment {
                detail: format!("{} values for {} facts", self.values.len(), facts.len()),
            });
        }
        for (fact, value) in facts.iter().zip(&self.values) {
            let fits = match (fact.sort(), value) {
                (Sort::Prop, Value::Bool(_)) => true,
                (Sort::Prop, _) | (_, Value::Bool(_)) => false,
                (_, Value::Int(n)) => fact.lower() <= *n && *n <= fact.upper(),
            };
            if !fits {
                return Err(FormalError::BadAssignment {
                    detail: format!("{value:?} is no value of fact {}", fact.name()),
                });
            }
        }
        Ok(())
    }
}

/// The value of a reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Truth {
    /// The evaluator answers `true` (for a statute: it applies).
    True,
    /// The evaluator answers `false` (for a statute: it does not apply).
    False,
    /// The evaluator reports an error (for a statute: undetermined).
    Undetermined(Reason),
}

impl Truth {
    /// `Some(true)`, `Some(false)`, or `None` when undetermined.
    #[must_use]
    pub fn decided(&self) -> Option<bool> {
        match self {
            Self::True => Some(true),
            Self::False => Some(false),
            Self::Undetermined(_) => None,
        }
    }

    fn of(value: bool) -> Self {
        if value { Self::True } else { Self::False }
    }
}

/// The values of every formula, reading and statute of a specification on
/// one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    formulas: Vec<bool>,
    readings: Vec<Truth>,
    statutes: Vec<Truth>,
    violated: Vec<usize>,
}

impl Evaluation {
    /// The value of a classical formula.
    #[must_use]
    pub fn formula(&self, id: FormulaId) -> Option<bool> {
        self.formulas.get(id.index()).copied()
    }

    /// The value of a reading.
    #[must_use]
    pub fn reading(&self, id: ReadingId) -> Option<&Truth> {
        self.readings.get(id.index())
    }

    /// The applicability of the statute at `index`.
    #[must_use]
    pub fn statute(&self, index: usize) -> Option<&Truth> {
        self.statutes.get(index)
    }

    /// The applicability of every statute, in order.
    #[must_use]
    pub fn statutes(&self) -> &[Truth] {
        &self.statutes
    }

    /// Whether the case satisfies every domain formula. A case built from a
    /// real context always does; an assignment invented elsewhere may not,
    /// and then it describes no case.
    #[must_use]
    pub fn domain_holds(&self) -> bool {
        self.violated.is_empty()
    }

    /// The positions in [`FormalSpec::domain`] of the formulas the case
    /// violates.
    #[must_use]
    pub fn violated_domain(&self) -> &[usize] {
        &self.violated
    }
}

impl FormulaPool {
    /// The value of every formula of the pool on `assignment`, in the
    /// order of [`FormulaPool::nodes`].
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers forward, to a fact
    /// the assignment does not have, or to a fact of the wrong sort;
    /// [`FormalError::LimitExceeded`] when a sum leaves the range of
    /// [`Int`].
    pub fn evaluate(&self, assignment: &Assignment) -> Result<Vec<bool>, FormalError> {
        let nodes = self.nodes();
        let mut formulas: Vec<bool> = Vec::with_capacity(nodes.len());
        let forward = || malformed("a node refers forward or out of range");
        for node in nodes {
            let earlier = |id: &FormulaId| formulas.get(id.index()).copied().ok_or_else(forward);
            let value = match node {
                Formula::True => true,
                Formula::False => false,
                Formula::Prop(f) => assignment.bool(*f).ok_or_else(forward)?,
                Formula::IsSymbol { fact, code } => {
                    assignment.int(*fact).ok_or_else(forward)? == i128::from(*code)
                }
                Formula::Linear { terms, rel, bound } => {
                    let mut sum = 0i128;
                    for (f, c) in terms {
                        let v = assignment.int(*f).ok_or_else(forward)?;
                        sum = c
                            .get()
                            .checked_mul(v)
                            .and_then(|p| sum.checked_add(p))
                            .ok_or_else(|| FormalError::LimitExceeded {
                                what: "a sum during evaluation".to_string(),
                                limit: u64::MAX,
                            })?;
                    }
                    match rel {
                        Rel::Le => sum <= bound.get(),
                        Rel::Eq => sum == bound.get(),
                    }
                }
                Formula::Not(a) => !earlier(a)?,
                Formula::And(items) => {
                    let mut all = true;
                    for i in items {
                        all &= earlier(i)?;
                    }
                    all
                }
                Formula::Or(items) => {
                    let mut any = false;
                    for i in items {
                        any |= earlier(i)?;
                    }
                    any
                }
            };
            formulas.push(value);
        }
        Ok(formulas)
    }
}

fn first_undetermined(values: &[Truth]) -> Option<Truth> {
    values
        .iter()
        .find(|t| matches!(t, Truth::Undetermined(_)))
        .copied()
}

/// The value of every formula, reading and statute of `spec` on the case
/// `assignment`.
///
/// # Errors
///
/// [`FormalError::BadAssignment`] when the assignment does not fit the
/// schema, [`FormalError::Malformed`] when the specification refers out of
/// range or forward, [`FormalError::LimitExceeded`] when a sum leaves the
/// range of [`Int`]. There is no partial result.
pub fn eval(spec: &FormalSpec, assignment: &Assignment) -> Result<Evaluation, FormalError> {
    assignment.check(spec)?;
    let forward = || malformed("a node refers forward or out of range");
    let formulas = spec.formulas().evaluate(assignment)?;
    let formula = |id: &FormulaId| formulas.get(id.index()).copied().ok_or_else(forward);
    let mut readings: Vec<Truth> = Vec::with_capacity(spec.readings().len());
    for node in spec.readings() {
        let earlier = |id: &ReadingId| readings.get(id.index()).copied().ok_or_else(forward);
        let operands = |ids: &[ReadingId]| -> Result<Vec<Truth>, FormalError> {
            ids.iter().map(earlier).collect()
        };
        let value = match node {
            Reading::Atom {
                defined,
                holds,
                reason,
            } => {
                if formula(defined)? {
                    Truth::of(formula(holds)?)
                } else {
                    Truth::Undetermined(*reason)
                }
            }
            Reading::Not(a) => match earlier(a)? {
                Truth::True => Truth::False,
                Truth::False => Truth::True,
                undetermined => undetermined,
            },
            Reading::And(items) => operands(items)?
                .into_iter()
                .find(|t| *t != Truth::True)
                .unwrap_or(Truth::True),
            Reading::Or(items) => operands(items)?
                .into_iter()
                .find(|t| *t != Truth::False)
                .unwrap_or(Truth::False),
            Reading::All(items) => {
                let values = operands(items)?;
                if values.contains(&Truth::False) {
                    Truth::False
                } else {
                    first_undetermined(&values).unwrap_or(Truth::True)
                }
            }
            Reading::Any(items) => {
                let values = operands(items)?;
                if values.contains(&Truth::True) {
                    Truth::True
                } else {
                    first_undetermined(&values).unwrap_or(Truth::False)
                }
            }
            Reading::Decided { operand, value } => match earlier(operand)? {
                Truth::Undetermined(r) => Truth::Undetermined(r),
                _ => Truth::of(*value),
            },
            Reading::Weighted {
                operands: items,
                accepting,
                ..
            } => {
                let values = operands(items)?;
                match first_undetermined(&values) {
                    Some(undetermined) => undetermined,
                    None => Truth::of(accepting.iter().any(|set| {
                        set.iter()
                            .all(|i| values.get(*i as usize) == Some(&Truth::True))
                    })),
                }
            }
        };
        readings.push(value);
    }
    let statutes = spec
        .statutes()
        .iter()
        .map(|s| {
            readings
                .get(s.applicability().index())
                .copied()
                .ok_or_else(forward)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut violated = Vec::new();
    for (i, d) in spec.domain().iter().enumerate() {
        if !formula(&d.formula())? {
            violated.push(i);
        }
    }
    Ok(Evaluation {
        formulas,
        readings,
        statutes,
        violated,
    })
}
