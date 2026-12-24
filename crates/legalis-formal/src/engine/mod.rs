//! The obligation engine: everything Legalis can establish about a set of
//! statutes, one obligation at a time, each result with its evidence, its
//! trust label and a certificate that can be checked again.
//!
//! # The trust model, in plain words
//!
//! * **The evaluator is the meaning of a statute.** A statute means what
//!   the ordinary Legalis evaluator answers. Every example case this
//!   engine reports has been run through it and confirmed.
//! * **What a case is.** A case is an answer to each question an
//!   evaluation context can be asked: the age, the income, the date, each
//!   attribute, each formula, each region and relationship. The formal
//!   reading treats these answers as independent of one another, as the
//!   `EvaluationContext` trait allows. The usual `AttributeBasedContext`
//!   (the attributes of one entity) ties them together: there `get_age`
//!   reads the attribute `age`, and a formula is computed from the
//!   attributes it names. So a case the engine finds may set the age to 65
//!   and the formula `age` to 0 - a case of the evaluation context, but
//!   not of one person's attributes. Every confirmed case is therefore
//!   also presented as the attributes of one entity, and when it does not
//!   show the finding there, the result carries a note saying so (the
//!   label does not change). A "no case" covers every combination of
//!   answers, so it holds for entities as well.
//! * **"There is a case such that ..." is certified.** The solver
//!   (OxiZ, feature `smt`) only *finds* a case; it is not believed. The
//!   case is replayed through the evaluator, then Legalis writes the Lean
//!   statement of the claim (from the statutes alone) and a proof term
//!   for the case, and the OxiLean kernel (feature `lean`) checks it in
//!   process. Such a result is labelled *kernel-checked*. When the kernel
//!   is not in use, or the claim cannot be written for it, the result is
//!   labelled *evaluator-replayed* - still established, because the
//!   evaluator confirmed the case.
//! * **"There is no case such that ..." is the solver's word.** That a
//!   statute is dead, or that two formulations never differ, is never
//!   called proved. It is labelled *solver-reported* and carries the core
//!   of provisions that cannot hold together, and for each member a case,
//!   replayed through the evaluator, in which all the others hold.
//! * **Nothing unchecked counts.** An abstraction, an assumption, an
//!   unknown, an unsupported question, a timeout: each is reported as
//!   what it is. Whether a result counts is decided in one place only,
//!   `legalis_core::formal::Certificate::is_established`: yes for
//!   kernel-checked and evaluator-replayed, no for everything else.
//! * **What a user must still trust.** For a kernel-checked result: the
//!   OxiLean kernel, and the reading of statutes into logic
//!   (`legalis_core::formal::lower` and the Lean emitter - tested against
//!   the evaluator, not proved) for what the theorem says beyond the
//!   replayed case. For a replayed result: the evaluator only. For a
//!   solver-reported result: OxiZ, the lowering and the encoding.
//!
//! # The pipeline of one obligation
//!
//! 1. The statutes it names are lowered together, and only they (so a
//!    certificate does not depend on unrelated statutes).
//! 2. The supplied cases ([`ProveOptions::with_case`]) are tried in order;
//!    the first the evaluator confirms is the witness.
//! 3. Otherwise the solver is asked. A case it finds has already been
//!    replayed by the checker and is replayed again here. "No case" comes
//!    with a minimised core. "Unknown" stays unknown.
//! 4. A witness is sent to the kernel ([`ProveOptions::with_certify_cases`]):
//!    `legalis_core::formal::proof` writes the statement and the proof
//!    term, `crate::lean::check` checks them under its acceptance rule,
//!    with the statements of the claim taken from the claim, never from
//!    the script.
//! 5. The label follows from the evidence:
//!
//! | Path | Evidence | Label | Established |
//! |---|---|---|---|
//! | case found or supplied, kernel accepts, no abstraction | `KernelChecked` (proof digest) | kernel-checked | yes |
//! | case found or supplied, kernel off, refusing, undecided or modulo an abstraction | `Replayed` (the case) | evaluator-replayed | yes |
//! | solver: no case, no abstraction in the slices | `SolverReported` (core, cases) | solver-reported | no |
//! | solver: no case, depends on an abstraction or assumption | `SolverReported` | modulo abstractions | no |
//! | solver: unknown (budget, watchdog, model not replayed) | `Unknown` | unknown | no |
//! | no case supplied and no solver in use; question not asked | `Unsupported` | unsupported | no |
//!
//! A claim about every case (dead, equivalent) is refuted by a case: the
//! kernel then proves the claim about some case that is its negation
//! ([`case_statement`]: "it can apply", "the two differ").
//!
//! # What each feature set can do
//!
//! | Features | Engines | Results |
//! |---|---|---|
//! | `smt` and `lean` | solver and kernel | certified cases, solver-reported negatives |
//! | `smt` | solver | evaluator-replayed cases, solver-reported negatives |
//! | `lean` | kernel | certification of the cases the caller supplies; everything else "unsupported"; without any supplied case, [`EngineError::NothingToCertify`] |
//! | neither | none | [`EngineError::NoEngine`] naming both features |
//!
//! [`Engines`] switches a built engine off for one run.
//!
//! # Certificates
//!
//! Every result carries an [`EngineCertificate`]: the certificate of
//! `legalis_core::formal` (statement, digests of the statutes, verdict,
//! evidence, label, abstractions, digest of the formal reading), the
//! case, the proof text with its theorems, the core with its cases, the
//! budgets and the identities and versions of the checker and solver. It
//! is written as versioned JSON ([`EngineCertificate::to_json`]).
//! [`reverify`] checks it again from scratch against the statutes the
//! reader holds and refuses it when the statutes changed, when Legalis
//! reads them differently today, when a statement is not what Legalis
//! would write today, when the case does not replay, when the proof
//! does not check, when a solver's "no case" has no core, when the solver
//! asked again finds a case ([`Rejection::Contradicted`]), or when a
//! replayed case is stored with a proof that holds modulo nothing. A
//! solver-reported certificate re-verifies as solver-reported, never as
//! more; the abstractions and assumptions it depends on are recomputed
//! and joined to the stored ones, so leaving them out of a certificate
//! cannot raise its label. Without the solver the "no case" is taken on
//! trust, and [`Reverification::checks`] says so.
//!
//! # Determinism
//!
//! Nothing reads the clock or a random source. The obligations are in a
//! fixed order (statutes, then kinds, then pairs); certificates hold no
//! time. The solver's deterministic budget is its conflict and decision
//! limit; its time limit is a backstop, and only reaching it can make two
//! runs differ - and then only from a result into "unknown".
//!
//! ```
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//! use legalis_formal::engine::{Engines, ProveOptions, prove};
//!
//! let statute = Statute::new("aid", "Old-age aid", Effect::new(EffectType::Grant, "aid"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
//! let outcome = prove(std::slice::from_ref(&statute), &ProveOptions::new());
//! let engines = Engines::available();
//! if engines.solver() && engines.kernel() {
//!     let report = outcome.unwrap();
//!     // Can apply, can fail to apply, the age is needed: all certified.
//!     assert_eq!(report.results().len(), 3);
//!     assert!(report.results().iter().all(|r| r.is_established()));
//!     println!("{}", report.render());
//! } else if !engines.solver() && !engines.kernel() {
//!     // Without engines: a typed error, never an empty report.
//!     assert!(outcome.unwrap_err().to_string().contains("smt"));
//! }
//! ```

mod certificate;
mod error;
#[cfg(feature = "lean")]
mod kernel;
mod obligation;
mod options;
mod pipeline;
mod provision;
mod result;
#[cfg(feature = "smt")]
mod solver;
mod verify;
mod words;

pub use certificate::{
    CERTIFICATE_FORMAT, CERTIFICATE_VERSION, CoreMinimality, CoreRecord, EngineCertificate,
    KERNEL_CHECKER, KERNEL_VERSION, KernelRecord, LimitsRecord, PROOF_DOMAIN, TheoremRecord,
    TheoremRole, WitnessSource, proof_digest,
};
pub use error::{EngineError, Feature, Rejection};
pub use obligation::{Obligation, ObligationKind, case_statement};
pub use options::{EngineLimits, Engines, ProveOptions, SuppliedCase, VerifyOptions};
pub use pipeline::prove;
pub use provision::Provision;
pub use result::{AbstractionNote, KernelAttempt, ObligationResult, Report, StatuteSummary};
pub use verify::{Reverification, reverify};
