//! The formal reading of statutes: one intermediate representation for
//! every proof and solver back end.
//!
//! # What this module is
//!
//! [`lower`] turns statutes into a [`FormalSpec`]: a list of *facts* a
//! case consists of ([`FactSchema`]), exact formulas over those facts
//! ([`FormulaPool`]), and for each statute a three-valued *reading*
//! ([`Reading`]) of "it applies". [`eval`] computes the value of a
//! specification on one case. The contract of the module is that this
//! value is the answer of the ordinary evaluator
//! ([`crate::applicability::assess`], [`crate::Condition::evaluate`]) on
//! the same case: true where the evaluator says yes, false where it says
//! no, undetermined where it reports an error. The contract is tested on
//! generated statutes and cases for every condition variant
//! (`tests/formal_faithfulness.rs`).
//!
//! # The trust model, in plain words
//!
//! * **The evaluator is the meaning.** A statute means what `assess`
//!   answers. The specification is a second description of the same
//!   answers, made so that engines can reason about *all* cases.
//! * **Lowering is trusted code, and it is tested, not proved.** Whoever
//!   relies on a proof about a specification relies on [`lower`] having
//!   read the statute correctly. The faithfulness tests are the evidence
//!   for that; they are evidence, not a proof.
//! * **A case can always be checked.** When an engine claims "here is a
//!   case in which the statute applies", [`to_context`] turns its
//!   assignment into a context and [`replay`] asks the evaluator. Nothing
//!   about the engine or about lowering has to be believed for such a
//!   result.
//! * **"There is no case" cannot be replayed.** It rests on the engine
//!   (a proof kernel, or a solver) *and* on lowering. [`Certificate`]
//!   records which, and [`Certificate::is_established`] accepts only a
//!   kernel-checked proof free of abstractions and assumptions.
//! * **What the specification does not look into is listed.** An
//!   [`Abstraction`] is a condition read as two free propositions; an
//!   [`Assumption`] restricts the cases covered. Results that depend on
//!   either hold "modulo" them and are labelled so;
//!   [`FormalSpec::assumptions_of`] gives the assumptions a statement about
//!   some statutes depends on, read from the readings as they were built
//!   (a test that folds to a constant on the restricted cases still
//!   counts).
//!
//! # How each condition is read
//!
//! "known" facts say whether an accessor of the context answers; where it
//! does not, the evaluator reports an error and the reading is
//! undetermined.
//!
//! | Condition | Reading | Mirrors |
//! |---|---|---|
//! | `Age`, `Income` | `age.known` guards an integer comparison | `get_age` / `get_income`, `compare_u32` / `compare_u64` |
//! | `ResidencyDuration`, `Duration`, `Percentage` | the same with their accessor; each duration unit is its own fact | `get_residency_months`, `get_duration(unit)`, `get_percentage(context)` |
//! | `HasAttribute` | the proposition "present"; never undetermined | `get_attribute(key).is_some()` |
//! | `AttributeEquals` | the symbol fact of the key equals the text; false when absent | `get_attribute(key) == Some(value)` |
//! | `SetMembership` | "present" guards a disjunction of symbol tests, negated or not | `values.contains(..)`, error when absent |
//! | `Pattern` | "present" guards the fact "matches this expression"; never evaluable if the expression does not compile | [`crate::pattern::is_match`] |
//! | `DateRange` | `date.known` guards bounds on the day number | `get_current_date` |
//! | `Geographic`, `EntityRelationship` | "known" guards "yes" for that region or relationship | `try_check_geographic`, `try_check_relationship` |
//! | `Calculation` | "the formula has a finite value" guards the cell of that value | `try_evaluate_formula`, `compare_f64` |
//! | `Threshold` | no attribute: a constant; one attribute: the cell of its number; several with multipliers that are multiples of 1/1024: an exact integer sum; otherwise an abstraction | the `f64` loop `total += value * multiplier`, `compare_f64` |
//! | `Fuzzy` | "is a finite number" guards the cell of that number | `fuzzy_membership(..) >= min_membership`, compared without tolerance |
//! | `Temporal` | constant when `1.0 + rate == 1.0`, guarded by `timestamp.known`; otherwise an abstraction | `temporal_value` (uses `powf`) |
//! | `And`, `Or` | left to right, stopping early | the evaluator's short circuit |
//! | `Not` | negation; undetermined stays | |
//! | `Composite` | undetermined if any operand is; else true when the true operands contain an accepting set (up to 12 operands, else an abstraction) | `validate_composite`, ordered `f64` sum, `approx_ge` |
//! | `Probabilistic` | the operand, its negation, or a constant once the operand has a value | `validate_probabilistic`, `probabilistic_holds` |
//! | `Custom` | an abstraction of kind "discretionary" | the evaluator always reports an error |
//! | a node deeper than [`crate::MAX_CONDITION_DEPTH`] | undetermined in every case in which it is reached | the evaluator's depth check |
//!
//! A statute applies when it is in force, then every precondition is true,
//! then no exception is true - the three steps of `assess`, including its
//! rule that one false precondition decides even next to an undetermined
//! one.
//!
//! # Where the reading and the evaluator agree
//!
//! For every specification made by [`lower`] and every
//! [`crate::EvaluationContext`] that [`from_context`] accepts, [`eval`]
//! gives for each statute, precondition and exception what the evaluator
//! gives. [`from_context`] refuses a case - it never guesses - in one
//! situation only: a case outside an [`Assumption`] of the specification.
//! An [`Abstraction`] does not weaken this statement, because the bridge
//! reads its two propositions by running the evaluator on the abstracted
//! condition; it weakens what an engine may conclude about *all* cases.
//!
//! In the other direction, [`to_context`] builds a case from an assignment
//! only if reading that case back gives the same assignment; where no such
//! case exists (the assignment violates a domain formula, or asks for an
//! attribute text that cannot exist, or none was found) it answers
//! [`FormalError::Unrealizable`]. A text that must match a regular
//! expression is looked for among candidates written from the expression
//! itself (a subset of the syntax: literals, classes, repetitions,
//! alternatives, groups, anchors); each candidate is tested with
//! [`crate::pattern::is_match`], so a missed construct only means "not
//! found". An expression that can match the empty string without an
//! assertion matches every text, and the reading says so by a domain
//! formula. The two propositions of an abstraction
//! are the exception: no context can impose them on the evaluator, so
//! they are not part of the case. [`replay`] then asks the evaluator, and
//! the evaluator is the arbiter: a case counts because the evaluator
//! confirms it, not because a formula said so.
//!
//! # What the evaluator does that a reader may not expect
//!
//! The reading reproduces all of it; a proof about a specification is a
//! proof about these rules, not about tidier ones.
//!
//! * `And` and `Or` stop at the first operand that decides, left to
//!   right: `And(error, false)` is an error, `And(false, error)` is false.
//!   The preconditions of a statute are not a chain of `And`: one false
//!   precondition decides even after an undetermined one.
//! * A statute with a first or last day of validity is undetermined when
//!   the context has no date, whatever its preconditions say.
//! * Numbers are compared with a tolerance (`crate::numeric`): `0.1 + 0.2`
//!   reaches `0.3`, and near large constants the tolerance spans several
//!   integers. `Fuzzy` alone compares without it.
//! * An attribute that does not parse as a number is reported as missing;
//!   one that parses as `inf` or `NaN` is an error of another kind. A
//!   multiplier of zero still requires the attribute to be a number.
//! * `AttributeEquals` on an absent attribute is false; `SetMembership`
//!   and `Pattern` on an absent attribute are errors, negated or not.
//! * `Probabilistic` with threshold 0 is true even where its operand is
//!   false - and still an error where the operand is one. `Composite`
//!   evaluates every operand; one error makes it an error even if the
//!   others already decide it.
//! * The value of a formula is whatever the context returns for its text;
//!   nothing ties it to the attributes the text mentions.
//! * Duration units are separate facts; 12 months are not 1 year.
//! * `Custom` is an error under every connective, `Not` included.
//! * The nesting limit applies to a node only when the evaluator reaches
//!   it; an operand skipped by a short circuit is never measured.
//!
//! # Normal forms, raising and certificates
//!
//! * [`FormulaPool::nnf`], [`FormulaPool::substitute`],
//!   [`FormulaPool::facts_of`], [`FormulaPool::size`]: negation normal
//!   form, substitution of known facts, the facts a formula depends on, a
//!   size measure. [`FormalSpec::normalized`] and [`FormalSpec::digests`]:
//!   the canonical form of a specification and stable structural hashes.
//! * [`raise`] turns a specification back into statutes. A statute is
//!   returned only if lowering it gives back the reading it was raised
//!   from; anything else is named in a diagnostic and left out.
//! * [`Certificate`] binds a [`Statement`] about statutes to their
//!   digests and to its [`Evidence`]. [`Certificate::is_established`] is
//!   the one place that says whether a result counts as checked.
//!
//! # Limits
//!
//! Nothing here recurses over a condition or a specification without a
//! bound. A formula pool holds at most [`MAX_FORMULA_NODES`] nodes and a
//! specification at most [`MAX_READING_NODES`] readings; past either,
//! [`FormalError::LimitExceeded`] is returned. A weighted combination of
//! more than [`MAX_WEIGHTED_OPERANDS`] operands is an abstraction.
//!
//! # Numbers
//!
//! Integers of the context (age, income, months, percentages, day
//! numbers, timestamps) are integers of the specification. A
//! floating-point quantity is never treated as a real number: for each
//! test the evaluator makes on it, lowering finds the doubles at which the
//! answer changes, by running the evaluator's own arithmetic and its
//! tolerant comparison, and the specification talks about the *cell*
//! between two such cuts ([`Fact::cuts`]). This is exact for every finite
//! double. Only a sum of several attributes needs arithmetic; it is read
//! exactly on integer attribute values up to
//! [`INTEGER_ATTRIBUTE_BOUND`], and a case outside that domain is refused
//! by the bridge with [`FormalError::OutOfDomain`].
//!
//! ```
//! use legalis_core::formal::{eval, from_context, lower, replay, to_context, Truth};
//! use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
//! use std::collections::HashMap;
//!
//! let statutes = vec![
//!     Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"))
//!         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65))
//!         .with_precondition(Condition::calculation("income * 0.2", ComparisonOp::LessThan, 5000.0)),
//! ];
//! let lowered = lower(&statutes).unwrap();
//! assert!(lowered.diagnostics().is_empty());
//!
//! let attributes = HashMap::from([
//!     ("age".to_string(), "70".to_string()),
//!     ("income".to_string(), "20000".to_string()),
//! ]);
//! let assignment = from_context(lowered.spec(), &AttributeBasedContext::new(attributes)).unwrap();
//! assert_eq!(eval(lowered.spec(), &assignment).unwrap().statutes(), &[Truth::True]);
//!
//! // The same case as a context of its own, replayed through the evaluator.
//! let case = to_context(lowered.spec(), &assignment).unwrap();
//! assert_eq!(replay(&statutes, &case), vec![Truth::True]);
//! ```

mod bridge;
mod certificate;
mod error;
mod eval;
mod exact;
mod fact;
mod formula;
pub mod lean;
mod lower;
mod normal;
mod number;
pub mod proof;
mod raise;
mod reading;
mod regex_text;
pub mod smtlib;
mod spec;

pub use bridge::{CaseContext, from_context, replay, to_context};
pub use certificate::{Certificate, Evidence, Statement, StatuteRef, Trust, Verdict};
pub use error::FormalError;
pub use eval::{Assignment, Evaluation, Truth, Value, eval};
pub use fact::{CellTest, Fact, FactId, FactSchema, INTEGER_ATTRIBUTE_BOUND, Origin, Sort};
pub use formula::{Cmp, Formula, FormulaId, FormulaPool, MAX_FORMULA_NODES, Rel};
pub use lower::lower;
pub use normal::{Digests, FORMULA_DOMAIN, READING_DOMAIN, SPEC_DOMAIN, STATUTE_DOMAIN};
pub use number::{Int, Real};
pub use raise::{Raised, raise};
pub use reading::{MAX_READING_NODES, MAX_WEIGHTED_OPERANDS, Pair, Reading, ReadingId, Reason};
pub use spec::{
    Abstraction, AbstractionKind, Assumption, Diagnostic, DiagnosticKind, DomainFormula,
    EffectSpec, ExceptionSpec, FORMAL_VERSION, FormalSpec, Lowered, Standing, StatuteMeta,
    StatuteSpec,
};
