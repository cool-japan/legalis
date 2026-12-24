//! Legalis-Formal: formal verification back ends for Legalis-RS.
//!
//! This crate will host the SMT back end (OxiZ) and Lean kernel checking
//! (OxiLean) for statutes defined with `legalis-core`.
//!
//! Status: work in progress for 0.1.7. Each back end is behind its own
//! feature, off by default:
//!
//! * `lean` - `lean::check`: Lean Core profile text (written by
//!   `legalis_core::formal::lean::emit`) checked by the OxiLean kernel in
//!   process, under an acceptance rule that never counts `sorry`, an axiom,
//!   a changed definition or another statement as a proof. The theorems it
//!   is given can be generated: `legalis_core::formal::proof` writes, for a
//!   claim about statutes and a case offered as its witness, the statement
//!   (from the specification alone) and a proof term that this kernel
//!   accepts exactly when the case shows the claim.
//! * `smt` - [`smt::SmtChecker`]: questions about statutes (can apply, can
//!   fail to apply, element necessary, exception defeats, overlap,
//!   conflict, amendment, equivalence, dead, jointly satisfiable) answered
//!   by OxiZ under a watchdog. A case it finds is replayed through the
//!   ordinary evaluator before it is reported; "no case exists" is the
//!   solver's word, with a minimised core, and is never counted as proved;
//!   "unknown" is never a pass. [`smt::priority::PriorityResolver`]
//!   decides which of two conflicting statutes yields (lex superior, then
//!   specialis, then posterior) with a stratified loop over the same
//!   guarded solver; ties are reported as unresolved.
//!
//! On top of both, [`engine`]: [`engine::prove`] runs every obligation
//! about a set of statutes through the pipeline - solver finds a case,
//! the evaluator replays it, Legalis writes the Lean statement and proof
//! term, the kernel checks it - and labels each result (kernel-checked,
//! evaluator-replayed, solver-reported, modulo abstractions, unknown,
//! unsupported). Its certificates are versioned JSON and are checked
//! again from scratch by [`engine::reverify`]; [`engine::Report::render`]
//! writes the results in plain sentences. Without either feature it
//! answers with a typed error naming them.

#![forbid(unsafe_code)]

// In-process kernel check of Lean Core profile text (feature `lean`). The
// module documents itself: an outer doc comment here would resolve its
// links from the crate root.
#[cfg(feature = "lean")]
pub mod lean;

#[cfg(feature = "smt")]
pub mod smt;

// The bound on the worker threads of both back ends.
#[cfg(any(feature = "lean", feature = "smt"))]
mod gauge;

// The obligation engine: prove, certificates, re-verification, the
// lawyer's report. Built in every configuration; what it can do depends
// on the features above.
pub mod engine;
