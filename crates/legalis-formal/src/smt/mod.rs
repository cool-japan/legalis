//! The SMT back end: questions about statutes answered with OxiZ.
//!
//! # What it answers
//!
//! [`SmtChecker`] asks "is there a case such that ...": the statute can
//! apply ([`SmtChecker::can_apply`]), can fail to apply, a precondition is
//! needed, an exception defeats the rule, two statutes overlap or - with
//! opposite effects - conflict, an amendment changes the outcome (and in
//! which direction), two formulations differ, a statute is dead, a set of
//! statutes cannot all apply together. Each is a list of [`Requirement`]s,
//! and [`SmtChecker::ask`] takes any such list.
//!
//! # The trust model, in plain words
//!
//! * **The solver finds; it is not believed.** When OxiZ says a case
//!   exists, its model is completed (constants it left open get their
//!   value in the empty case, and are counted), checked against the
//!   problem, evaluated by the specification's own evaluator, turned into
//!   a real case and replayed through the ordinary evaluator of
//!   legalis-core. Only a case that passes all of this is a [`Witness`];
//!   a model that fails is "unknown", never "a case exists". Such an
//!   answer rests on the evaluator alone - it is established
//!   ([`SmtAnswer::is_established`]).
//! * **"No case exists" is the solver's word.** It rests on OxiZ, on
//!   `legalis_core::formal::lower` and on the flat encoding. It is
//!   labelled solver-reported in its certificate and never called proved.
//!   It comes with an [`UnsatCore`]: the requirements that cannot hold
//!   together, minimised by deletion, and for each member a replayed case
//!   showing that the others alone can hold - or a mark that this is
//!   unproven. If the slice depends on an abstraction or an assumption,
//!   the certificate says so and the answer holds only modulo it. The
//!   assumptions are those of the facts the problem declares together
//!   with those of the statutes the question names
//!   (`FormalSpec::assumptions_of`), so a question whose formula folded to
//!   a constant still lists the assumption that made it fold.
//! * **Unknown is never a pass.** A limit reached, a watchdog that stopped
//!   waiting, a panic, a model that does not replay, a slice too large to
//!   ask: each is [`Finding::Unknown`] with its [`UnknownReason`].
//!
//! # How a question is asked
//!
//! The requirements are written as one flat problem
//! (`legalis_core::formal::smtlib`): only the facts they mention, closed
//! under the domain formulas, then cut into groups that share no fact.
//! Each group is one call to a fresh solver with logic `ALL`, conflict and
//! decision limits as the deterministic budget and a time limit as a
//! backstop; every call runs on a worker thread under a watchdog
//! ([`SmtEngine`]), because OxiZ does not honour its limits inside its
//! arithmetic branch and bound. [`SmtAnswer::slices`] says what each group
//! kept. [`SmtEngine::run_script`] runs SMT-LIB text under the same
//! watchdog; the scripts of `legalis_core::formal::smtlib::script` are the
//! same problems as text.
//!
//! ```
//! use legalis_formal::smt::{Finding, SmtChecker, SmtEngine};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"))
//!     .with_precondition(Condition::calculation("hours", ComparisonOp::GreaterOrEqual, 10.5))
//!     .with_precondition(Condition::calculation("hours", ComparisonOp::LessThan, 10.9));
//! let checker = SmtChecker::new(std::slice::from_ref(&statute), SmtEngine::default()).unwrap();
//! let answer = checker.can_apply(0).unwrap();
//! let Finding::Case(witness) = answer.finding() else { panic!("{:?}", answer.finding()) };
//! // The case is real: the evaluator itself says the statute applies.
//! assert_eq!(legalis_core::formal::replay(&[statute], witness.case())[0],
//!            legalis_core::formal::Truth::True);
//! assert!(answer.is_established());
//! ```

mod answer;
mod checker;
mod core;
mod encode;
mod engine;
mod limits;
pub mod priority;
mod requirement;
mod solve;

pub use crate::gauge::WorkerGauge;
pub use answer::{
    AmendmentAnswer, CoreMember, Finding, Minimality, Recheck, SmtAnswer, SmtError, UnknownReason,
    UnsatCore, Witness,
};
pub use checker::{SOLVER, SOLVER_VERSION, SmtChecker};
pub use engine::{ScriptOutcome, ScriptVerdict, SmtEngine};
pub use limits::SmtLimits;
pub use requirement::Requirement;
