//! Priority between conflicting statutes: which rule yields when two
//! statutes with opposite effects both apply.
//!
//! # What it answers
//!
//! Legal method decides a conflict by three principles, in this order:
//! **lex superior** (the statute of the higher source prevails), **lex
//! specialis** (the more specific statute prevails), **lex posterior**
//! (the statute that takes effect later prevails). [`PriorityResolver`]
//! applies them to every pair of statutes that apply and have opposite
//! effects ([`legalis_core::formal::EffectSpec::opposes`]), puts the
//! statutes of each group of conflicts in strata (a statute that prevails
//! is in a higher stratum than the one that yields; tied statutes share a
//! stratum), and then finds the smallest set of statutes to set aside,
//! stratum by stratum from the top: as many statutes of the top stratum
//! as possible are kept, then as many of the next, and so on, never two
//! opposed statutes together. The answer says for each statute in a
//! conflict whether it prevails, yields (to whom, by which principle),
//! or is left unresolved ([`Fate`]).
//!
//! * [`PriorityResolver::resolve_case`] takes one case: the ordinary
//!   evaluator decides which statutes apply. If a conflicting statute is
//!   undetermined on the case, nothing is resolved
//!   ([`Outcome::Undetermined`]).
//! * [`PriorityResolver::resolve_class`] takes a class of cases (a list
//!   of [`crate::smt::Requirement`]s) and the competing statutes: the
//!   solver looks for a case of the class in which they all apply, and
//!   that case is replayed before it is used ([`PriorityAnswer::witness`]).
//!
//! The standing of a statute is [`legalis_core::formal::Standing`]: the
//! rank of its source, its number of conditions, the day it takes effect.
//! With [`SpecificityMode::Derived`] lex specialis uses the derived notion
//! instead: statute A is more specific than B when every case in which A
//! applies is one in which B applies, and not the other way round
//! ([`PriorityResolver::derived_specificity`]).
//!
//! # The trust model, in plain words
//!
//! * **Which statutes apply is the evaluator's answer.** On a given case
//!   the ordinary evaluator of legalis-core decides it; on a class the
//!   solver only finds a case, which is replayed through the evaluator.
//! * **The order of the principles is plain data.** Rank, number of
//!   conditions and effective day are compared as recorded. A missing
//!   effective day never decides lex posterior: such a pair is tied.
//! * **The derived specificity rests on the solver.** "Every case in which
//!   A applies is one in which B applies" is a "no case" answer of the
//!   solver: solver-reported, with its core, never proved. A comparison
//!   that depends on it says so ([`Comparison::rests_on_solver`]).
//! * **The optimisation is checked where it can be.** Every set of kept
//!   statutes the solver returns is checked here (no two opposed statutes,
//!   the counts pinned so far). "No better set exists" and "no best set
//!   makes the other choice for this statute" are the solver's word. For
//!   groups of up to [`PriorityOptions::max_enumerated`] statutes the
//!   whole result is checked again by enumerating every set of statutes,
//!   independently of the solver ([`Optimality::Enumerated`]); a
//!   disagreement makes the answer unknown.
//! * **Ties are never decided arbitrarily.** A statute that one best
//!   resolution keeps and another sets aside is [`Fate::Unresolved`]. A
//!   statute that every best resolution sets aside although nothing of
//!   higher priority opposes it is [`Fate::SetAsideByCount`]: that comes
//!   from the minimality of the resolution, not from a principle, and is
//!   labelled so; a statute kept only because such an opponent is set
//!   aside is [`Fate::PrevailsByCount`], never the plain
//!   [`Fate::Prevails`] of a statute the principles keep. Priorities that cannot be put in strata (a chain of ties
//!   joining two statutes one of which prevails) give [`Fate::Unordered`]
//!   and no claim.
//! * **Unknown is never a pass.** A solver call that is not decided, a
//!   budget that runs out, a model that is rejected or a disagreement
//!   stops the whole question: [`Outcome::Unknown`], with the stage, the
//!   bounds reached and what was settled before ([`Stalled`]).
//! * [`PriorityAnswer::is_established`] says yes only when every conflict
//!   is resolved (no statute [`Fate::Unresolved`]) and nothing rests on the
//!   solver's word: every group cross-checked by enumeration, no
//!   comparison resting on a derived implication, and, for a class, a
//!   replayed witness. [`PriorityAnswer::is_verified`] is the second part
//!   alone: a tie that enumeration shows no principle decides is verified,
//!   not established. No [`legalis_core::formal::Certificate`] is issued:
//!   legalis-core has no statement about priority.
//!
//! # Compared with `StatuteConflictAnalyzer`
//!
//! [`legalis_core::StatuteConflictAnalyzer`] is the heuristic resolver of
//! legalis-core. Where they agree and where they differ:
//!
//! * **The same data.** Both read the rank from
//!   [`legalis_core::StatuteConflictAnalyzer::jurisdiction_level`], the
//!   specificity as the number of conditions of the preconditions
//!   (`Condition::count_conditions`) and the effective date. When only one
//!   of the three tells two statutes apart, both name the same winner by
//!   the same principle.
//! * **The order of the principles.** `StatuteConflictAnalyzer::resolve`
//!   tries the later date first, then specificity, then hierarchy; this
//!   resolver follows legal method: superior, then specialis, then
//!   posterior. A federal statute against a later state statute: the
//!   analyzer lets the later state statute prevail; here the federal one
//!   does.
//! * **What a conflict is.** The analyzer counts Grant against
//!   Prohibition or Revoke and Obligation against Prohibition, whatever
//!   their descriptions; this resolver, like
//!   [`crate::smt::SmtChecker::conflict`], uses
//!   [`legalis_core::contradiction::effects_conflict`]: the same
//!   description, and Grant against Revoke or Obligation against
//!   Prohibition. Grant against Prohibition is not a conflict here.
//! * **Whether they apply.** The analyzer compares two statutes as texts;
//!   this resolver only resolves statutes that apply, on the case or on a
//!   replayed case of the class.
//! * **Pairs against groups.** The analyzer decides each pair alone. In a
//!   chain where A prevails over B and B over C, it says that C yields to
//!   B; here B is set aside by A, so nothing that stays opposes C, and C
//!   is kept.
//! * **Ties.** The analyzer answers `Unresolvable` for a pair that no
//!   principle separates; this resolver reports such statutes as
//!   unresolved too, unless the minimality of the whole resolution
//!   settles them ([`Fate::SetAsideByCount`], and
//!   [`Fate::PrevailsByCount`] for the statutes kept in their place).
//!
//! ```
//! use legalis_core::{AttributeBasedContext, Effect, EffectType, Statute};
//! use legalis_formal::smt::SmtEngine;
//! use legalis_formal::smt::priority::{Fate, PriorityOptions, PriorityResolver};
//! use std::collections::HashMap;
//!
//! // Two statutes with the same standing and opposite effects.
//! let grant = Statute::new("grant", "Grant", Effect::new(EffectType::Grant, "licence"));
//! let revoke = Statute::new("revoke", "Revoke", Effect::new(EffectType::Revoke, "licence"));
//! let resolver = PriorityResolver::new(&[grant, revoke], SmtEngine::default()).unwrap();
//! let case = AttributeBasedContext::new(HashMap::new());
//! let answer = resolver.resolve_case(&case, &PriorityOptions::default()).unwrap();
//! let resolution = answer.resolution().unwrap();
//! // A tie is reported as unresolved, never decided arbitrarily.
//! assert_eq!(resolution.unresolved(), vec![0, 1]);
//! assert!(matches!(resolution.fate(0), Some(Fate::Unresolved { .. })));
//! ```

mod answer;
mod encode;
mod enumerate;
mod options;
mod order;
mod resolver;
mod stratified;

#[cfg(test)]
mod tests;

pub use answer::{
    Comparison, ComponentResolution, DerivedSpecificity, Fate, Optimality, Outcome, Precedence,
    Principle, PriorityAnswer, Resolution, SpecificityRelation, Stage, StallCause, Stalled,
    Undecided, Yield,
};
pub use options::{MAX_ENUMERATED, PriorityOptions, SpecificityMode};
pub use resolver::PriorityResolver;
