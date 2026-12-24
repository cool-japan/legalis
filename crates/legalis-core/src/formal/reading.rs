//! Three-valued readings: what the evaluator answers, as a term.
//!
//! [`crate::Condition::evaluate`] answers `Ok(true)`, `Ok(false)` or an
//! error. A [`Reading`] has the same three values - true, false,
//! undetermined - and the same rules for combining them: `And` and `Or` go
//! from left to right and stop early, exactly as the evaluator does, so
//! `false AND <undetermined>` is false while `<undetermined> AND false` is
//! undetermined. `All` and `Any` are the order-free combinations that
//! [`crate::applicability::assess`] uses across the preconditions and the
//! exceptions of a statute.
//!
//! Every reading comes with two classical formulas ([`Pair`]): `holds` is
//! true exactly in the cases where the reading is true, `fails` exactly
//! where it is false; where both are false the reading is undetermined.
//!
//! ```
//! use legalis_core::formal::{lower, Reading};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("s", "t", Effect::new(EffectType::Grant, "g"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
//! let lowered = lower(&[statute]).unwrap();
//! let spec = lowered.spec();
//! let precondition = spec.statutes()[0].preconditions()[0];
//! // "the age is known" guards "the age is at least 18".
//! assert!(matches!(spec.reading(precondition), Some(Reading::Atom { .. })));
//! ```

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::formula::FormulaId;
use super::number::Real;

/// The most reading nodes one specification holds.
pub const MAX_READING_NODES: usize = 1 << 20;

/// The most operands of a weighted combination that is read exactly (its
/// accepting sets are enumerated).
pub const MAX_WEIGHTED_OPERANDS: usize = 12;

/// The index of a reading in its specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct ReadingId(pub(crate) u32);

impl ReadingId {
    /// The position in the reading table of the specification.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Why a reading is undetermined: the kind of error the evaluator reports
/// in such a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Reason {
    /// An attribute is absent or is not the number the condition needs.
    MissingAttribute,
    /// The context does not know (age aside: date, region, relationship,
    /// duration, percentage, timestamp).
    MissingContext,
    /// The formula has no finite value.
    InvalidFormula,
    /// The regular expression does not compile.
    PatternError,
    /// The condition lies deeper than [`crate::MAX_CONDITION_DEPTH`].
    DepthLimit,
    /// The condition can never be evaluated (invalid weights, probability
    /// outside `[0, 1]`, a non-finite sum).
    Invalid,
    /// The condition is an abstraction and the evaluator does not decide
    /// it.
    Abstraction,
    /// Reported by the evaluator in a replay, without a finer reason.
    Evaluator,
}

/// One node of the reading table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Reading {
    /// Undetermined (for `reason`) unless `defined` is true; then the value
    /// of `holds`.
    Atom {
        /// When the reading has a value.
        defined: FormulaId,
        /// The value it then has.
        holds: FormulaId,
        /// Why it has none otherwise.
        reason: Reason,
    },
    /// Negation; undetermined stays undetermined.
    Not(ReadingId),
    /// Conjunction from left to right: the first operand that is not true
    /// is the answer.
    And(Vec<ReadingId>),
    /// Disjunction from left to right: the first operand that is not false
    /// is the answer.
    Or(Vec<ReadingId>),
    /// Order-free conjunction: false if any operand is false, else
    /// undetermined if any is undetermined, else true.
    All(Vec<ReadingId>),
    /// Order-free disjunction: true if any operand is true, else
    /// undetermined if any is undetermined, else false.
    Any(Vec<ReadingId>),
    /// Undetermined when `operand` is; otherwise the constant `value`.
    Decided {
        /// The operand that must have a value.
        operand: ReadingId,
        /// The answer once it has.
        value: bool,
    },
    /// The weighted combination of [`crate::Condition::Composite`]:
    /// undetermined when any operand is; otherwise true exactly when the
    /// set of true operands contains one of the `accepting` sets.
    Weighted {
        /// The operands, in order.
        operands: Vec<ReadingId>,
        /// The weights of the source, one for each operand.
        weights: Vec<Real>,
        /// The threshold of the source.
        threshold: Real,
        /// The minimal sets of operand positions whose weights reach the
        /// threshold, computed with the evaluator's own `f64` sum.
        accepting: Vec<Vec<u32>>,
    },
}

/// The two classical formulas of a reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct Pair {
    /// True exactly where the reading is true.
    pub holds: FormulaId,
    /// True exactly where the reading is false.
    pub fails: FormulaId,
}

impl From<Pair> for (FormulaId, FormulaId) {
    fn from(p: Pair) -> Self {
        (p.holds, p.fails)
    }
}
