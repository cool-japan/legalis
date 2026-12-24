//! The Lean reading of a specification: text in the Lean Core profile.
//!
//! [`emit`] writes a [`crate::formal::FormalSpec`] as Lean source that two
//! checkers accept: the OxiLean kernel, which `legalis-formal` runs in
//! process (feature `lean`), and Lean 4 itself (with [`LEAN4_SUPPORT`] in
//! front, see [`lean4_file`]). This module only writes text; it checks
//! nothing and depends on no engine.
//!
//! # The trust model, in plain words
//!
//! * **What is written is the reading, and only the reading.** Every
//!   definition is printed from one formula of the specification, one
//!   rule per formula node. Nothing is simplified on the way except two
//!   exact rules: the negation of a comparison is written as the
//!   comparison with the other Boolean answer (`¬ (t = false)` as
//!   `t = true`), and a comparison of a natural number with a negative
//!   bound is written as the constant it is.
//! * **The emitter is trusted code.** A proof about the emitted text is a
//!   proof about the specification only because this printer is right.
//!   It is small and tested (every definition, read back from the text,
//!   is compared with the value of its formulas on generated statutes and
//!   cases); it is not proved.
//! * **The checker is the judge of proofs, not this module.** A theorem
//!   counts only when the kernel has checked it under the acceptance rule
//!   of `legalis-formal` (status checked, no axiom but the built-in comparisons,
//!   no `sorry`, only definitions and theorems, nothing redeclared, the
//!   statements those Legalis asked for). [`screen`] is the lexical part
//!   of that rule; this module runs it on everything it writes.
//! * **What the profile cannot express is refused, never approximated.**
//!   A sum of several facts (it would need `Nat.add`), a numeral of `2^64`
//!   or more, or a declaration past a size limit gives a typed
//!   [`LeanError`]. A specification with abstractions or assumptions is
//!   written as it is - the abstraction is a free proposition - and the
//!   header says so; a result that uses one holds only modulo it.
//!
//! # The Core profile (version [`LEAN_PROFILE_VERSION`])
//!
//! ```text
//! file      ::= comment* 'namespace' NS def* ('namespace' S def* 'end' S)* 'end' NS
//! def       ::= docComment 'def' ident binder* ':' 'Prop' ':=' prop
//! binder    ::= '(' ident ':' ('Prop' | 'Nat') ')'
//! prop      ::= 'True' | 'False' | ident                -- a Prop binder
//!             | '(' 'Nat.blt' k ident '=' bool ')'       -- x <= k as false, x > k as true
//!             | '(' 'Nat.beq' ident k '=' bool ')'       -- x = k / x ≠ k; symbol codes
//!             | '(' '¬' prop ')'
//!             | '(' prop ('∧' prop)+ ')' | '(' prop ('∨' prop)+ ')'
//!             | '(' qident ident* ')' | qident           -- an earlier shared definition
//! qident    ::= NS '.' ident                             -- always written in full
//! k         ::= decimal numeral 0 ..= 2^64 - 1
//! bool      ::= 'true' | 'false'
//! ```
//!
//! The header comment holds the fact table (binder, sort, fact, offset),
//! the symbol tables, the cells, abstractions and assumptions; each
//! definition has a doc comment with the statute id and title (any
//! script; comment text is sanitised so that it cannot close a comment).
//! Identifiers are ASCII: a statute id is written with [`mangle`], which is
//! injective and undone by [`unmangle`].
//!
//! Theorems about the definitions (written by hand or by a generator) use
//! the proof forms the checker accepts: `True.intro`, `Eq.refl true`,
//! `Eq.refl false` (never `rfl`), `fun h => ...`, `⟨...⟩` (also for an
//! `∃` witness), the projections `.1` / `.2`, `Or.inl` / `Or.inr` /
//! `Or.elim`, earlier theorems, and the lemmas of [`CORE_LEMMAS`] for a
//! comparison that is false. Every reference to a definition is written
//! with its full name (`Legalis.Spec.s_aid.applies`): OxiLean 0.1.7 does
//! not resolve a name through the enclosing namespace.
//!
//! # Where the two checkers differ
//!
//! The profile is the part both accept. Outside it they differ, and the
//! screen refuses each of these:
//!
//! | construct | Lean 4 (4.37) | OxiLean 0.1.7 |
//! |---|---|---|
//! | `rfl` for a `Nat.ble` / `Nat.blt` goal | accepted | unsupported |
//! | a numeral of `2^64` or more | accepted | parse error, declaration dropped |
//! | a tab | refused | accepted |
//! | a byte order mark | refused | parse error, the rest still checked |
//! | a CJK identifier (either checker refuses it; the screen refuses it first) | refused | parse error |
//! | a name relative to the enclosing namespace | resolved | not resolved |
//! | `Bool.noConfusion`, recursors | accepted | not elaborated (the [`CORE_LEMMAS`] are built as kernel terms there) |
//! | `opaque x : False` | refused (not inhabited) | elaborated, no error |
//! | `lemma` | refused (Mathlib only) | elaborated as `theorem` |
//!
//! # Facts as binders
//!
//! A proposition fact is a `Prop` binder; every other fact a `Nat` binder.
//! A fact that can be negative (a day number, a timestamp, an integer
//! attribute) is shifted by its least value ([`LeanBinder::offset`]): the
//! binder holds `value - offset`, which lies in `0 ..= 2^64 - 1` for every
//! fact of the specification. The upper bounds of the facts are not stated
//! in Lean: a theorem for every natural number covers every case, and a
//! witness found by a solver is replayed through the evaluator anyway.
//!
//! ```
//! use legalis_core::formal::{lower, lean::{emit, screen, LeanOptions, ProfileLimits}};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
//! let lowered = lower(&[statute]).unwrap();
//! let module = emit(lowered.spec(), &LeanOptions::new()).unwrap();
//! assert!(module.text().contains("(Nat.blt 64 x1_age = true)"));
//! assert!(module.definitions().contains(&"Legalis.Spec.s_aid.applies"));
//! assert!(screen(module.text(), &ProfileLimits::default()).is_ok());
//! ```

mod emit;
mod error;
mod mangle;
mod model;
mod profile;
mod support;
#[cfg(test)]
mod tests;

pub use emit::{DEFAULT_NAMESPACE, LEAN_PROFILE_VERSION, LeanOptions, emit};
pub use error::LeanError;
pub use mangle::{mangle, unmangle};
pub use model::{
    LeanBinder, LeanDefinition, LeanException, LeanModule, LeanPair, LeanSort, LeanStatute,
};
pub use profile::{
    APPLICATION_SLACK, CORE_LEMMAS, FORBIDDEN_WORDS, MAX_DEFINITION_CHAIN, MAX_NAME_PARTS,
    MAX_NESTING, MAX_NUMERAL, MAX_OPERATORS_PER_DECLARATION, MAX_SOURCE_BYTES, NESTING_CEILING,
    OPERATORS_CEILING, PROFILE_BUILTINS, ProfileLimits, ProfileViolation, RESERVED_NAMESPACE,
    ScreenReport, TOKEN_SLACK, TOKENS_CEILING, TOKENS_PER_OPERATOR, screen, screen_statement,
};
pub use support::{LEAN4_SUPPORT, lean4_file};
