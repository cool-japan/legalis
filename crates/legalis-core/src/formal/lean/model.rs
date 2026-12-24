//! What the emitter returns: the text, and the names in it.

use std::collections::BTreeMap;

use super::error::LeanError;
use crate::formal::{Assignment, FactId, FormulaId, Int, Value};

/// The Lean sort of a binder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LeanSort {
    /// `Prop`: a proposition fact.
    Prop,
    /// `Nat`: a number, a symbol code or a cell index, shifted by the
    /// binder's offset.
    Nat,
}

impl LeanSort {
    /// The Lean spelling.
    #[must_use]
    pub fn lean(self) -> &'static str {
        match self {
            Self::Prop => "Prop",
            Self::Nat => "Nat",
        }
    }
}

/// One binder: the Lean variable that stands for one fact.
///
/// A fact that can be negative (a day number, a timestamp, an integer
/// attribute) is written as a natural number: the binder holds the value
/// minus [`LeanBinder::offset`], which is the least value of the fact.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeanBinder {
    pub(crate) fact: FactId,
    pub(crate) fact_name: String,
    pub(crate) name: String,
    pub(crate) sort: LeanSort,
    pub(crate) offset: Int,
}

impl LeanBinder {
    /// The fact.
    #[must_use]
    pub fn fact(&self) -> FactId {
        self.fact
    }

    /// The stable name of the fact ([`crate::formal::Fact::name`]).
    #[must_use]
    pub fn fact_name(&self) -> &str {
        &self.fact_name
    }

    /// The Lean variable name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The sort.
    #[must_use]
    pub fn sort(&self) -> LeanSort {
        self.sort
    }

    /// What is subtracted from the value of the fact to give the binder's
    /// natural number (0 except for facts that can be negative).
    #[must_use]
    pub fn offset(&self) -> Int {
        self.offset
    }

    /// The Lean term for `value` of this fact: `True` / `False` for a
    /// proposition, the decimal numeral of `value - offset` otherwise.
    ///
    /// # Errors
    ///
    /// [`LeanError::Value`] when the value has the wrong sort or its
    /// numeral would be negative or `2^64` or more.
    pub fn term(&self, value: Value) -> Result<String, LeanError> {
        let bad = |detail: String| LeanError::Value {
            fact: self.fact_name.clone(),
            detail,
        };
        match (self.sort, value) {
            (LeanSort::Prop, Value::Bool(b)) => Ok(if b { "True" } else { "False" }.to_string()),
            (LeanSort::Nat, Value::Int(v)) => {
                let shifted = v
                    .get()
                    .checked_sub(self.offset.get())
                    .ok_or_else(|| bad("the shifted value overflows".to_string()))?;
                u64::try_from(shifted)
                    .map(|n| n.to_string())
                    .map_err(|_| bad(format!("{shifted} is not a numeral of the profile")))
            }
            (sort, other) => Err(bad(format!(
                "{other:?} for a binder of sort {}",
                sort.lean()
            ))),
        }
    }
}

/// One emitted definition: `def name (binders) : Prop := formula`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeanDefinition {
    pub(crate) name: String,
    pub(crate) relative: String,
    pub(crate) binders: Vec<FactId>,
    pub(crate) formulas: Vec<FormulaId>,
    pub(crate) chain: usize,
}

impl LeanDefinition {
    /// The fully qualified (kernel) name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The name relative to the module namespace. Lean 4 resolves it
    /// inside that namespace; OxiLean 0.1.7 does not resolve names through
    /// namespaces, so text meant for both checkers uses
    /// [`LeanDefinition::name`].
    #[must_use]
    pub fn relative_name(&self) -> &str {
        &self.relative
    }

    /// The facts of its binders, in order.
    #[must_use]
    pub fn binders(&self) -> &[FactId] {
        &self.binders
    }

    /// The formulas of the specification it is the conjunction of (one
    /// formula, except for a domain definition, which may have several or
    /// none).
    #[must_use]
    pub fn formulas(&self) -> &[FormulaId] {
        &self.formulas
    }

    /// The length of the chain of definitions that unfolding it goes
    /// through (1 when it refers to no other definition).
    #[must_use]
    pub fn chain(&self) -> usize {
        self.chain
    }
}

/// The two definitions of a three-valued reading.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeanPair {
    pub(crate) holds: LeanDefinition,
    pub(crate) fails: LeanDefinition,
}

impl LeanPair {
    /// True exactly where the evaluator answers `true`.
    #[must_use]
    pub fn holds(&self) -> &LeanDefinition {
        &self.holds
    }

    /// True exactly where the evaluator answers `false`. Where neither
    /// holds, the evaluator reports an error.
    #[must_use]
    pub fn fails(&self) -> &LeanDefinition {
        &self.fails
    }
}

/// The definitions of one exception.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeanException {
    pub(crate) id: String,
    pub(crate) pair: LeanPair,
}

impl LeanException {
    /// The id of the exception in its statute.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// "The exception applies" / "the exception does not apply".
    #[must_use]
    pub fn pair(&self) -> &LeanPair {
        &self.pair
    }
}

/// The definitions of one statute, all over the same binders.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeanStatute {
    pub(crate) id: String,
    pub(crate) namespace: String,
    pub(crate) binders: Vec<FactId>,
    pub(crate) domain: LeanDefinition,
    pub(crate) applicability: LeanPair,
    pub(crate) in_force: LeanPair,
    pub(crate) preconditions: Vec<LeanPair>,
    pub(crate) exceptions: Vec<LeanException>,
}

impl LeanStatute {
    /// The id of the statute.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The fully qualified namespace of its definitions.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The facts of the binders every definition of the statute takes.
    #[must_use]
    pub fn binders(&self) -> &[FactId] {
        &self.binders
    }

    /// `domain`: the domain formulas of the specification over these facts
    /// (`True` when there is none).
    #[must_use]
    pub fn domain(&self) -> &LeanDefinition {
        &self.domain
    }

    /// `applies` / `fails`: the statute applies / definitely does not
    /// apply.
    #[must_use]
    pub fn applicability(&self) -> &LeanPair {
        &self.applicability
    }

    /// `in_force_holds` / `in_force_fails`.
    #[must_use]
    pub fn in_force(&self) -> &LeanPair {
        &self.in_force
    }

    /// `pre<i>_holds` / `pre<i>_fails`, one pair per precondition.
    #[must_use]
    pub fn preconditions(&self) -> &[LeanPair] {
        &self.preconditions
    }

    /// `exc<i>_holds` / `exc<i>_fails`, one pair per exception.
    #[must_use]
    pub fn exceptions(&self) -> &[LeanException] {
        &self.exceptions
    }

    /// Every definition of the statute, in the order of the text.
    #[must_use]
    pub fn definitions(&self) -> Vec<&LeanDefinition> {
        let mut out = vec![&self.domain, &self.in_force.holds, &self.in_force.fails];
        for p in &self.preconditions {
            out.push(&p.holds);
            out.push(&p.fails);
        }
        for e in &self.exceptions {
            out.push(&e.pair.holds);
            out.push(&e.pair.fails);
        }
        out.push(&self.applicability.holds);
        out.push(&self.applicability.fails);
        out
    }
}

/// A specification written in the Lean Core profile.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LeanModule {
    pub(crate) text: String,
    pub(crate) namespace: String,
    pub(crate) binders: BTreeMap<FactId, LeanBinder>,
    pub(crate) auxiliaries: Vec<LeanDefinition>,
    pub(crate) statutes: Vec<LeanStatute>,
}

impl LeanModule {
    /// The source text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The namespace every declaration is in.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The binder of a fact, when a definition uses the fact.
    #[must_use]
    pub fn binder(&self, fact: FactId) -> Option<&LeanBinder> {
        self.binders.get(&fact)
    }

    /// All binders, by fact.
    pub fn binders(&self) -> impl Iterator<Item = &LeanBinder> {
        self.binders.values()
    }

    /// The definitions shared by several readings (`f<n>`, for formula
    /// node `n`), in the order of the text.
    #[must_use]
    pub fn auxiliaries(&self) -> &[LeanDefinition] {
        &self.auxiliaries
    }

    /// The statutes, in the order of the specification.
    #[must_use]
    pub fn statutes(&self) -> &[LeanStatute] {
        &self.statutes
    }

    /// The statute with this id.
    #[must_use]
    pub fn statute(&self, id: &str) -> Option<&LeanStatute> {
        self.statutes.iter().find(|s| s.id == id)
    }

    /// The fully qualified names of every definition, in the order of the
    /// text: what a checker must find, and nothing else, before any
    /// theorem.
    #[must_use]
    pub fn definitions(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self.auxiliaries.iter().map(|d| d.name.as_str()).collect();
        for s in &self.statutes {
            out.extend(s.definitions().into_iter().map(|d| d.name.as_str()));
        }
        out
    }

    /// `definition` applied to the values `assignment` gives its binders,
    /// with its fully qualified name (for example
    /// `Legalis.Spec.s_aid.applies True 70`), as both checkers read it.
    ///
    /// # Errors
    ///
    /// [`LeanError::Value`] when a value is missing or does not fit its
    /// binder.
    pub fn application(
        &self,
        definition: &LeanDefinition,
        assignment: &Assignment,
    ) -> Result<String, LeanError> {
        let mut out = definition.name.clone();
        for fact in &definition.binders {
            let binder = self.binders.get(fact).ok_or_else(|| LeanError::Value {
                fact: format!("#{}", fact.index()),
                detail: "no binder for this fact".to_string(),
            })?;
            let value = assignment.get(*fact).ok_or_else(|| LeanError::Value {
                fact: binder.fact_name.clone(),
                detail: "the assignment has no value".to_string(),
            })?;
            out.push(' ');
            out.push_str(&binder.term(value)?);
        }
        Ok(out)
    }

    /// The module followed by `theorems`, placed in the module namespace:
    /// the source a checker is given.
    #[must_use]
    pub fn with_theorems(&self, theorems: &str) -> String {
        format!(
            "{}\nnamespace {ns}\n\n{}\n\nend {ns}\n",
            self.text,
            theorems.trim_end(),
            ns = self.namespace
        )
    }
}
