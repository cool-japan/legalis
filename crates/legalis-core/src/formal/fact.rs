//! The facts of a case: what a specification is allowed to talk about.
//!
//! A fact is one observation of an evaluation context - "the age is
//! known", "the age", "attribute `status` is present", "the value of the
//! formula `income * 0.2` lies in cell 3". Each fact has a stable name, a
//! sort, the accessor it is read from ([`Origin`]) and bounds. Nothing else
//! about a case enters a formula.
//!
//! ```
//! use legalis_core::formal::{lower, Origin, Sort};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
//! let lowered = lower(&[statute]).unwrap();
//! let schema = lowered.spec().schema();
//! let age = schema.get(schema.find(&Origin::Age).unwrap()).unwrap();
//! assert_eq!(age.name(), "age");
//! assert_eq!(age.sort(), Sort::Nat);
//! assert_eq!(age.upper().get(), i128::from(u32::MAX));
//! ```

use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::number::{Int, Real};
use crate::{ComparisonOp, DurationUnit, RegionType, RelationshipType};

/// The largest magnitude of an integer-valued attribute that takes part in
/// a sum: `10^12`. Below it every product and partial sum the evaluator
/// forms in `f64` is exact (see [`crate::formal::Assumption`]).
pub const INTEGER_ATTRIBUTE_BOUND: i128 = 1_000_000_000_000;

/// The index of a fact in its [`FactSchema`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct FactId(pub(crate) u32);

impl FactId {
    /// The position in [`FactSchema::facts`].
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// The sort of a fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Sort {
    /// A proposition: true or false.
    Prop,
    /// A natural number within the bounds of the fact.
    Nat,
    /// An integer within the bounds of the fact.
    Int,
    /// A code of the symbol table of the fact: `0` for "none of the listed
    /// texts" and `i + 1` for [`Fact::symbols`]`[i]`.
    Symbol,
}

/// Where a fact is read from: the accessor of
/// [`crate::EvaluationContext`], its key and its unit.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Origin {
    /// `get_age()` answers.
    AgeKnown,
    /// The value of `get_age()` (0 when unknown).
    Age,
    /// `get_income()` answers.
    IncomeKnown,
    /// The value of `get_income()` (0 when unknown).
    Income,
    /// `get_current_date()` answers.
    DateKnown,
    /// The current date as the number of days from 0001-01-01 = day 1 of
    /// the proleptic Gregorian calendar (0 when unknown).
    DateDay,
    /// `get_current_timestamp()` answers.
    TimestampKnown,
    /// The value of `get_current_timestamp()` in seconds (0 when unknown).
    Timestamp,
    /// `get_residency_months()` answers.
    ResidencyKnown,
    /// The value of `get_residency_months()` (0 when unknown).
    ResidencyMonths,
    /// `get_duration(unit)` answers.
    DurationKnown {
        /// The unit asked for; units are never converted into one another.
        unit: DurationUnit,
    },
    /// The value of `get_duration(unit)`, in that unit (0 when unknown).
    Duration {
        /// The unit.
        unit: DurationUnit,
    },
    /// `get_percentage(context)` answers.
    PercentageKnown {
        /// The percentage context.
        context: String,
    },
    /// The value of `get_percentage(context)` (0 when unknown).
    Percentage {
        /// The percentage context.
        context: String,
    },
    /// `get_attribute(key)` answers.
    AttributePresent {
        /// The attribute key.
        key: String,
    },
    /// Which of the listed texts `get_attribute(key)` is ([`Sort::Symbol`]).
    AttributeSymbol {
        /// The attribute key.
        key: String,
    },
    /// The text of `get_attribute(key)` matches the regular expression
    /// (decided by [`crate::pattern::is_match`]).
    AttributeMatches {
        /// The attribute key.
        key: String,
        /// The regular expression.
        pattern: String,
    },
    /// `get_attribute(key)` parses as a finite `f64`.
    NumberKnown {
        /// The attribute key.
        key: String,
    },
    /// The cell of [`Fact::cuts`] the number of attribute `key` lies in (0
    /// when it is no number).
    NumberCell {
        /// The attribute key.
        key: String,
    },
    /// The number of attribute `key` as an integer (0 when it is no
    /// number); only cases in which it is an integer of magnitude at most
    /// [`INTEGER_ATTRIBUTE_BOUND`] are in the domain.
    NumberInteger {
        /// The attribute key.
        key: String,
    },
    /// `try_check_geographic(region_type, region_id)` answers.
    RegionKnown {
        /// The kind of region.
        region_type: RegionType,
        /// The region asked about.
        region_id: String,
    },
    /// `try_check_geographic(region_type, region_id)` answers yes.
    RegionIn {
        /// The kind of region.
        region_type: RegionType,
        /// The region asked about.
        region_id: String,
    },
    /// `try_check_relationship(relationship_type, target)` answers.
    RelationshipKnown {
        /// The kind of relationship.
        relationship_type: RelationshipType,
        /// The other party, or `None` for "with anyone".
        target: Option<String>,
    },
    /// `try_check_relationship(relationship_type, target)` answers yes.
    RelationshipHolds {
        /// The kind of relationship.
        relationship_type: RelationshipType,
        /// The other party, or `None` for "with anyone".
        target: Option<String>,
    },
    /// `try_evaluate_formula(formula)` answers with a finite number.
    FormulaDefined {
        /// The formula text.
        formula: String,
    },
    /// The cell of [`Fact::cuts`] the value of the formula lies in (0 when
    /// it has none).
    FormulaCell {
        /// The formula text.
        formula: String,
    },
    /// The evaluator decides the abstracted condition (it answers without
    /// an error).
    AbstractionDecided {
        /// The identity of the abstraction
        /// ([`crate::formal::Abstraction::id`]).
        id: String,
    },
    /// The evaluator answers `true` for the abstracted condition.
    AbstractionHolds {
        /// The identity of the abstraction.
        id: String,
    },
}

fn bracket(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('[');
    for ch in text.chars() {
        if ch == '\\' || ch == ']' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push(']');
    out
}

impl Origin {
    /// The stable name of the fact read from this origin. Two origins never
    /// share a name; the name does not depend on the specification the fact
    /// appears in.
    #[must_use]
    pub fn name(&self) -> String {
        use crate::digest::{duration_unit_name, region_name, relationship_name};
        let target = |t: &Option<String>| match t {
            Some(t) => bracket(t),
            None => "*".to_string(),
        };
        match self {
            Self::AgeKnown => "age.known".to_string(),
            Self::Age => "age".to_string(),
            Self::IncomeKnown => "income.known".to_string(),
            Self::Income => "income".to_string(),
            Self::DateKnown => "date.known".to_string(),
            Self::DateDay => "date.day".to_string(),
            Self::TimestampKnown => "timestamp.known".to_string(),
            Self::Timestamp => "timestamp".to_string(),
            Self::ResidencyKnown => "residency.known".to_string(),
            Self::ResidencyMonths => "residency.months".to_string(),
            Self::DurationKnown { unit } => format!("duration.{}.known", duration_unit_name(*unit)),
            Self::Duration { unit } => format!("duration.{}", duration_unit_name(*unit)),
            Self::PercentageKnown { context } => format!("percentage.known{}", bracket(context)),
            Self::Percentage { context } => format!("percentage{}", bracket(context)),
            Self::AttributePresent { key } => format!("attr.present{}", bracket(key)),
            Self::AttributeSymbol { key } => format!("attr.symbol{}", bracket(key)),
            Self::AttributeMatches { key, pattern } => {
                format!("attr.matches{}{}", bracket(key), bracket(pattern))
            }
            Self::NumberKnown { key } => format!("attr.number.known{}", bracket(key)),
            Self::NumberCell { key } => format!("attr.number.cell{}", bracket(key)),
            Self::NumberInteger { key } => format!("attr.integer{}", bracket(key)),
            Self::RegionKnown {
                region_type,
                region_id,
            } => format!(
                "region.{}.known{}",
                region_name(*region_type),
                bracket(region_id)
            ),
            Self::RegionIn {
                region_type,
                region_id,
            } => format!(
                "region.{}.in{}",
                region_name(*region_type),
                bracket(region_id)
            ),
            Self::RelationshipKnown {
                relationship_type,
                target: t,
            } => format!(
                "relationship.{}.known{}",
                relationship_name(*relationship_type),
                target(t)
            ),
            Self::RelationshipHolds {
                relationship_type,
                target: t,
            } => format!(
                "relationship.{}.holds{}",
                relationship_name(*relationship_type),
                target(t)
            ),
            Self::FormulaDefined { formula } => format!("formula.defined{}", bracket(formula)),
            Self::FormulaCell { formula } => format!("formula.cell{}", bracket(formula)),
            Self::AbstractionDecided { id } => format!("abstraction.decided{}", bracket(id)),
            Self::AbstractionHolds { id } => format!("abstraction.holds{}", bracket(id)),
        }
    }

    /// The sort of the fact read from this origin.
    #[must_use]
    pub fn sort(&self) -> Sort {
        match self {
            Self::Age
            | Self::Income
            | Self::ResidencyMonths
            | Self::Duration { .. }
            | Self::Percentage { .. }
            | Self::NumberCell { .. }
            | Self::FormulaCell { .. } => Sort::Nat,
            Self::DateDay | Self::Timestamp | Self::NumberInteger { .. } => Sort::Int,
            Self::AttributeSymbol { .. } => Sort::Symbol,
            _ => Sort::Prop,
        }
    }

    /// The origin of the proposition that says whether this value is known
    /// at all, when there is one.
    #[must_use]
    pub fn known(&self) -> Option<Origin> {
        Some(match self {
            Self::Age => Self::AgeKnown,
            Self::Income => Self::IncomeKnown,
            Self::DateDay => Self::DateKnown,
            Self::Timestamp => Self::TimestampKnown,
            Self::ResidencyMonths => Self::ResidencyKnown,
            Self::Duration { unit } => Self::DurationKnown { unit: *unit },
            Self::Percentage { context } => Self::PercentageKnown {
                context: context.clone(),
            },
            Self::AttributeSymbol { key } | Self::AttributeMatches { key, .. } => {
                Self::AttributePresent { key: key.clone() }
            }
            Self::NumberCell { key } | Self::NumberInteger { key } => {
                Self::NumberKnown { key: key.clone() }
            }
            Self::NumberKnown { key } => Self::AttributePresent { key: key.clone() },
            Self::RegionIn {
                region_type,
                region_id,
            } => Self::RegionKnown {
                region_type: *region_type,
                region_id: region_id.clone(),
            },
            Self::RelationshipHolds {
                relationship_type,
                target,
            } => Self::RelationshipKnown {
                relationship_type: *relationship_type,
                target: target.clone(),
            },
            Self::FormulaCell { formula } => Self::FormulaDefined {
                formula: formula.clone(),
            },
            Self::AbstractionHolds { id } => Self::AbstractionDecided { id: id.clone() },
            _ => return None,
        })
    }
}

/// The day number of a date (see [`Origin::DateDay`]).
pub(crate) fn day_number(date: NaiveDate) -> i128 {
    i128::from(date.num_days_from_ce())
}

/// One test the evaluator makes on a floating-point quantity. The cuts of
/// a cell fact are exactly the places where the answer of one of its tests
/// changes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum CellTest {
    /// `0.0 + x * multiplier` compared with `constant` by
    /// [`ComparisonOp::compare_f64`].
    Compare {
        /// The multiplier (1 for the value of a formula).
        multiplier: Real,
        /// The comparison.
        operator: ComparisonOp,
        /// The constant.
        constant: Real,
    },
    /// The fuzzy membership of `x` in the function through `points` is at
    /// least `min_membership`.
    Fuzzy {
        /// The membership function.
        points: Vec<(Real, Real)>,
        /// The required degree.
        min_membership: Real,
    },
}

/// One fact of a case.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Fact {
    name: String,
    origin: Origin,
    symbols: Vec<String>,
    cuts: Vec<Real>,
    tests: Vec<CellTest>,
}

impl Fact {
    pub(crate) fn new(origin: Origin) -> Self {
        Self {
            name: origin.name(),
            origin,
            symbols: Vec::new(),
            cuts: Vec::new(),
            tests: Vec::new(),
        }
    }

    /// The stable name ([`Origin::name`]).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The sort.
    #[must_use]
    pub fn sort(&self) -> Sort {
        self.origin.sort()
    }

    /// Where the fact is read from.
    #[must_use]
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    /// The symbol table of a [`Sort::Symbol`] fact: code `i + 1` stands for
    /// `symbols()[i]`, code 0 for any other text or none.
    #[must_use]
    pub fn symbols(&self) -> &[String] {
        &self.symbols
    }

    /// The cuts of a cell fact, ascending. A finite number `x` lies in cell
    /// `n` when exactly `n` cuts are less than or equal to `x`.
    #[must_use]
    pub fn cuts(&self) -> &[Real] {
        &self.cuts
    }

    /// The tests of the evaluator that the cuts of a cell fact come from.
    #[must_use]
    pub fn tests(&self) -> &[CellTest] {
        &self.tests
    }

    /// The least value (0 for a proposition, meaning false).
    #[must_use]
    pub fn lower(&self) -> Int {
        Int::new(match &self.origin {
            Origin::DateDay => day_number(NaiveDate::MIN),
            Origin::Timestamp => i128::from(i64::MIN),
            Origin::NumberInteger { .. } => -INTEGER_ATTRIBUTE_BOUND,
            _ => 0,
        })
    }

    /// The greatest value (1 for a proposition, meaning true).
    #[must_use]
    pub fn upper(&self) -> Int {
        Int::new(match &self.origin {
            Origin::Age
            | Origin::ResidencyMonths
            | Origin::Duration { .. }
            | Origin::Percentage { .. } => i128::from(u32::MAX),
            Origin::Income => i128::from(u64::MAX),
            Origin::DateDay => day_number(NaiveDate::MAX),
            Origin::Timestamp => i128::from(i64::MAX),
            Origin::NumberInteger { .. } => INTEGER_ATTRIBUTE_BOUND,
            Origin::AttributeSymbol { .. } => self.symbols.len() as i128,
            Origin::NumberCell { .. } | Origin::FormulaCell { .. } => self.cuts.len() as i128,
            _ => 1,
        })
    }

    pub(crate) fn set_symbols(&mut self, symbols: Vec<String>) {
        self.symbols = symbols;
    }

    pub(crate) fn set_cells(&mut self, cuts: Vec<Real>, tests: Vec<CellTest>) {
        self.cuts = cuts;
        self.tests = tests;
    }
}

/// The facts of a specification, in a fixed order.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FactSchema {
    facts: Vec<Fact>,
    #[cfg_attr(feature = "serde", serde(skip))]
    index: HashMap<Origin, FactId>,
}

impl PartialEq for FactSchema {
    fn eq(&self, other: &Self) -> bool {
        self.facts == other.facts
    }
}
impl Eq for FactSchema {}

impl FactSchema {
    /// The facts; [`FactId::index`] is a position in this slice.
    #[must_use]
    pub fn facts(&self) -> &[Fact] {
        &self.facts
    }

    /// The fact with this id.
    #[must_use]
    pub fn get(&self, id: FactId) -> Option<&Fact> {
        self.facts.get(id.index())
    }

    /// The fact read from `origin`, when the specification talks about it.
    #[must_use]
    pub fn find(&self, origin: &Origin) -> Option<FactId> {
        if self.index.len() == self.facts.len() {
            return self.index.get(origin).copied();
        }
        self.facts
            .iter()
            .position(|f| &f.origin == origin)
            .map(|i| FactId(i as u32))
    }

    /// The number of facts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.facts.len()
    }

    /// Whether there is no fact.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
    }

    /// The code of `text` in the symbol table of attribute `key`.
    #[must_use]
    pub fn symbol_code(&self, key: &str, text: &str) -> Option<u32> {
        let id = self.find(&Origin::AttributeSymbol {
            key: key.to_string(),
        })?;
        let position = self.get(id)?.symbols.iter().position(|s| s == text)?;
        u32::try_from(position + 1).ok()
    }

    /// The fact read from `origin`, declared now if it is new.
    pub(crate) fn declare(&mut self, origin: Origin) -> FactId {
        if let Some(id) = self.find(&origin) {
            return id;
        }
        if self.index.len() != self.facts.len() {
            self.index = self
                .facts
                .iter()
                .enumerate()
                .map(|(i, f)| (f.origin.clone(), FactId(i as u32)))
                .collect();
        }
        let id = FactId(self.facts.len() as u32);
        self.index.insert(origin.clone(), id);
        self.facts.push(Fact::new(origin));
        id
    }

    pub(crate) fn fact_mut(&mut self, id: FactId) -> Option<&mut Fact> {
        self.facts.get_mut(id.index())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_injective_for_awkward_keys() {
        let a = Origin::AttributeMatches {
            key: "a]".to_string(),
            pattern: "[b".to_string(),
        };
        let b = Origin::AttributeMatches {
            key: "a".to_string(),
            pattern: "][b".to_string(),
        };
        assert_ne!(a.name(), b.name());
        assert_eq!(a.name(), "attr.matches[a\\]][[b]");
    }

    #[test]
    fn declaring_twice_gives_the_same_fact() {
        let mut schema = FactSchema::default();
        let a = schema.declare(Origin::Age);
        let b = schema.declare(Origin::AgeKnown);
        assert_eq!(schema.declare(Origin::Age), a);
        assert_ne!(a, b);
        assert_eq!(schema.find(&Origin::AgeKnown), Some(b));
        assert_eq!(schema.len(), 2);
    }
}
