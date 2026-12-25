#![allow(clippy::needless_range_loop)]
#![allow(clippy::format_in_format_args)]

//! # Legalis-Verifier: Formal Verification for Legalis-RS Legal Statutes
//!
//! `legalis-verifier` provides static analysis and formal-verification tools
//! that detect logical inconsistencies, circular references, dead statutes,
//! constitutional conflicts, and temporal-logic violations in collections of
//! [`Statute`] objects.
//!
//! ## Overview
//!
//! Legal rule sets grow complex: statutes reference each other, preconditions
//! overlap, and constitutional constraints limit what any rule may enact.
//! `legalis-verifier` automates the detection of:
//!
//! - **Circular references** — A → B → A dependency cycles that make statutes
//!   impossible to evaluate.
//! - **Dead statutes** — rules whose preconditions can never be satisfied.
//! - **Constitutional conflicts** — violations of equality, due-process, and
//!   other constitutional principles.
//! - **Logical contradictions** — two statutes that simultaneously grant and
//!   deny the same right under identical conditions.
//! - **Redundant conditions** — preconditions that are subsumed by others and
//!   add no discriminating power.
//! - **Cross-reference errors** — references to statutes that do not exist or
//!   that create ambiguous matches.
//!
//! ## Verification Engine
//!
//! The core engine is [`StatuteVerifier`]. It applies the checks of
//! [`checks`] to a slice of statutes:
//!
//! ```text
//! &[Statute]
//!      │
//!      ▼
//! ┌──────────────────────────────────────────────────────────────┐
//! │                       StatuteVerifier                        │
//! │  1. circular references   (iterative strongly connected      │
//! │                            components of the reference graph)│
//! │  2. dead statutes         (per statute, exact)               │
//! │  3. constitutional principles (per statute, documented rules)│
//! │  4. contradictions        (pairs with conflicting effects    │
//! │                            that can apply together, exact)   │
//! │  5. redundant conditions  (per statute, exact entailment)    │
//! │  6. unreachable branches  (per statute, exact)               │
//! └──────────────────────────────┬───────────────────────────────┘
//!                                │
//!        VerificationReport { result, unchecked }  (verify_report)
//!        VerificationResult { passed, errors, warnings, suggestions } (verify)
//! ```
//!
//! The logical checks need no solver: they use the exact decision procedures
//! of legalis-core, which reason over intervals of numeric answers, dates,
//! attributes, regions, relationships and `Custom` propositions (see
//! [`checks::logic`]). Conditions outside that fragment (`Pattern`,
//! `Calculation`, `Threshold`, `Fuzzy`, `Temporal`, nesting beyond the
//! limit) and principles that need legal judgement are **not checked**: the
//! report lists them in [`checks::VerificationReport::unchecked`], and the
//! 0.1.x [`VerificationResult`] fails with an
//! [`Ambiguity`](VerificationError::Ambiguity) error whose message starts
//! with `not checked:` or `undecided:` ([`checks::is_unchecked`]). A check
//! that did not run is never reported as passed.
//!
//! Results of the per-statute checks are cached when
//! [`StatuteVerifier::with_caching`] is used, keyed by the check and the
//! statute's canonical content digest.
//!
//! ## Quick Start
//!
//! ```no_run
//! use legalis_verifier::{StatuteVerifier, VerificationResult};
//! use legalis_core::{Statute, Effect, EffectType};
//!
//! // Build a simple statute
//! let statute = Statute::new(
//!     "welfare-benefit-101",
//!     "Welfare Benefit Act",
//!     Effect::new(EffectType::Grant, "Monthly welfare payment"),
//! );
//!
//! // Verify a set of statutes
//! let verifier = StatuteVerifier::new().with_caching();
//! let result: VerificationResult = verifier.verify(&[statute]);
//!
//! if result.passed {
//!     println!("All checks passed.");
//! } else {
//!     for error in &result.errors {
//!         eprintln!("Error ({}): {}", error.severity(), error);
//!     }
//! }
//! ```
//!
//! ## Key Types
//!
//! | Type | Description |
//! |------|-------------|
//! | [`StatuteVerifier`] | Main verification engine; runs all checks against a statute slice |
//! | [`VerificationResult`] | Aggregated outcome: `passed`, `errors`, `warnings`, `suggestions` |
//! | [`VerificationError`] | Enum of all detectable error kinds with severity annotations |
//! | [`BatchVerificationResult`] | Results from verifying many statute groups in one call |
//! | [`VerificationBudget`] | Resource limits (max statutes, checks, or wall-clock time) |
//! | [`StatuteConflict`] | Conflict record between two or more statutes |
//! | [`QualityMetrics`] | Composite quality score (clarity, readability, completeness, …) |
//!
//! ## SMT Integration
//!
//! With the `smt-solver` feature the crate also exports `SmtVerifier`, an
//! encoding of conditions for the embedded **OxiZ** solver (pure Rust).
//! `Calculation`, `Threshold`, `Composite`, `Fuzzy` and `Temporal`
//! conditions have no exact encoding in this release and are refused with
//! an error; the checks of [`StatuteVerifier`] do not rely on it.
//!
//! ## Errors, evidence and external provers
//!
//! * [`error::VerifierError`]: the error type of the fallible entry points,
//!   with typed `NotConfigured` / `Unsupported` / `ProverNotInstalled`.
//! * [`evidence`]: the canonical digest of a statute and a verification
//!   result, signed with legalis-crypto under one context per purpose;
//!   RFC 3161 time-stamps (feature `timestamp`) and OpenTimestamps anchors
//!   (feature `opentimestamps`) of that digest.
//! * [`prover`]: runs an external proof assistant with a time limit and
//!   bounded output.

#[cfg(feature = "smt-solver")]
mod smt;

#[cfg(feature = "smt-solver")]
pub use smt::SmtVerifier;

pub mod autonomous_agents;
pub mod certification_framework;
pub mod compliance_frameworks;
pub mod conflict_of_laws;
pub mod cross_domain_verification;
pub mod distributed_verification;
pub mod formal_methods;
pub mod game_theory;
pub mod ml_verification;
pub mod model_checking;
pub mod notifications;
pub mod quantum_verification;
pub mod realtime_verification;
pub mod report_scheduling;
pub mod self_healing;
pub mod streaming_verification;

mod budget_balance;
pub mod checks;
mod circular_proof;
mod content_hash;
pub mod differential_privacy;
pub mod error;
pub mod evidence;
mod functions;
mod functions_2;
mod functions_3;
mod functions_4;
mod functions_5;
mod functions_6;
pub mod homomorphic;
mod monte_carlo;
pub mod multiparty;
mod private_eval;
pub mod proof_certificate;
pub mod prover;
pub mod tee;
mod trait_impls;
mod types;
mod types_3;
mod types_4;
mod types_5;
pub mod zero_knowledge;

pub use circular_proof::try_generate_circular_reference_proof;
pub use differential_privacy::differential_private_analysis_with_rng;
pub use functions::*;
pub use functions_2::*;
pub use functions_3::*;
pub use functions_4::*;
pub use functions_5::*;
pub use functions_6::*;
pub use monte_carlo::monte_carlo_verification_with_rng;
pub use types::*;
pub use types_3::*;
pub use types_4::*;
pub use types_5::*;

// Re-export legalis_core types used by sub-crates
pub use legalis_core::Statute;

#[cfg(test)]
mod tests;
