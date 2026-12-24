//! The flat SMT encoding of a specification, and its SMT-LIB text.
//!
//! # What this module is for
//!
//! A solver answers questions of the form "is there a case such that
//! ...": the statute applies, a precondition is needed, two statutes with
//! opposite effects both apply. This module states such a question over a
//! [`crate::formal::FormalSpec`] as a [`FlatProblem`]: integer and Boolean
//! constants for the facts, the domain formulas of the specification as
//! axioms, and the parts of the question as named assertions. [`script`]
//! writes it as SMT-LIB 2.6, so that a statute can be taken to any solver.
//! The OxiZ back end of `legalis-formal` solves the very same table.
//!
//! # The encoding
//!
//! * Every fact is a constant: a proposition is `Bool`, every other fact
//!   is `Int` with the bounds of [`crate::formal::Fact::lower`] and
//!   [`crate::formal::Fact::upper`] as axioms, except a bound beyond
//!   [`MAX_BOUND_MAGNITUDE`] (income up to `u64::MAX`, timestamps down to
//!   `i64::MIN`), which OxiZ cannot take and which is left out and
//!   recorded. A symbol fact is the code of a listed text, `0` for any
//!   other text.
//! * Floating-point tests were turned into cells by lowering, sums into
//!   exact integer sums; a linear atom here is merged, has no zero
//!   coefficient and no common divisor (the bound is tightened over the
//!   integers, which is exact). `!=` is the negation of `=`.
//! * No reals, no division, no datatypes, no uninterpreted functions, no
//!   strings: the fragment in which the OxiZ spike found no wrong answer.
//! * An abstraction is two free `Bool` constants, with one exception the
//!   evaluator itself guarantees: a `Custom` condition is an error in
//!   every context, so "the evaluator decides it" is asserted false. A
//!   problem lists the abstractions and assumptions its facts depend on
//!   ([`FlatProblem::abstractions`], [`FlatProblem::assumptions`]).
//!
//! # The trust model, in plain words
//!
//! * A solver's "sat" is not believed. The model is written over
//!   [`baseline`] with [`FlatProblem::apply`], checked with the pure
//!   evaluator of the specification, turned into a case and replayed
//!   through the ordinary evaluator; `legalis-formal` does all three
//!   before it calls anything a witness.
//! * A solver's "unsat" rests on the solver, on [`crate::formal::lower`]
//!   and on this encoding. Slicing only leaves out facts and axioms, which
//!   makes a problem weaker: an unsat slice means an unsat whole. Such a
//!   result is reported as the solver's word, never as a proof.
//! * A script is text: whoever runs it elsewhere trusts that solver.
//!
//! ```
//! use legalis_core::formal::lower;
//! use legalis_core::formal::smtlib::{script, FlatBuilder, ScriptOptions};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "g"))
//!     .with_precondition(Condition::income(ComparisonOp::LessThan, 10));
//! let lowered = lower(&[statute]).unwrap();
//! let spec = lowered.spec();
//! let mut builder = FlatBuilder::new(spec);
//! let applies = builder.formula(spec.statutes()[0].applies()).unwrap();
//! builder.member("applies", applies).unwrap();
//! let problem = builder.finish().unwrap();
//! let text = script(&problem, &ScriptOptions::default().with_get_model(true));
//! // income is at least 0; its upper bound u64::MAX is beyond what OxiZ takes.
//! assert!(text.contains("(assert (<= 0 x1))"));
//! assert!(!text.contains("18446744073709551615"));
//! assert!(problem.declarations()[1].omits_bounds());
//! ```

mod flat;
mod script;

pub use flat::{
    Axiom, Declaration, FlatBuilder, FlatNode, FlatProblem, FlatRel, FlatTerm, FlatVar,
    MAX_BOUND_MAGNITUDE, MAX_FLAT_NODES, Member, SliceReport, SmtSort, baseline,
};
pub use script::{SCRIPT_DEFINITION_HEIGHT, ScriptOptions, script};

#[cfg(test)]
mod tests;
