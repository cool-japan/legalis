//! Proof-carrying statutes: for a claim about statutes and a case that
//! shows it, the Lean theorem that states the claim and a proof term a
//! kernel can check.
//!
//! This module writes text. It checks nothing and depends on no engine:
//! the judge is the kernel (`legalis-formal`, feature `lean`, runs OxiLean
//! in process; the same text compiles with Lean 4).
//!
//! # The trust model, in plain words
//!
//! * **A case is a suggestion.** "There is a case in which the statute
//!   applies" comes with a case - from a solver, from a user, from
//!   anywhere. The case is not believed. The generator writes a theorem
//!   whose statement is derived from the specification alone and a proof
//!   term built for the case; the kernel accepts the theorem exactly when
//!   the case really satisfies the statement.
//! * **What is claimed is decided in one small place.** [`Prover::claim`]
//!   turns a [`crate::formal::Statement`] into a [`Claim`]: a Lean
//!   proposition over the definitions the emitter wrote. That derivation
//!   is trusted code, like lowering and the emitter. The case enters a
//!   statement in one way only - as the arguments of those definitions
//!   ([`Claim::instance_statement`]) - and a substitution cannot weaken a
//!   proposition.
//! * **Everything else may be wrong without harm.** The term builder, its
//!   lemmas, the way a large obligation is split, the generator's own
//!   evaluation of the case: a defect in any of them gives a term that
//!   does not have the type of its statement, and the kernel rejects it.
//!   The statements of lemmas are written by the generator and claim
//!   nothing; only the instance, existential and universal theorems state
//!   the claim, and a consumer takes *their* statements from the
//!   [`Claim`], never from the script.
//! * **A script is not a result.** [`Prover::prove`] returns text. It
//!   counts when the checker has accepted every theorem of it under its
//!   acceptance rule; until then it is "not proved", whatever the
//!   generator believed. When the generator itself finds the claim false
//!   on the case it writes nothing ([`ProofError::NotShown`]).
//! * **What the theorem says, and what it does not.** The theorem is about
//!   the formal reading: there are fact values within the ranges of the
//!   facts, satisfying the domain formulas, for which the definitions
//!   hold. That these values are a case the ordinary evaluator reads the
//!   same way is what [`crate::formal::replay`] shows, and it needs no
//!   trust in lowering at all. A claim over an abstraction
//!   ([`Claim::abstractions`]) holds only modulo it.
//!
//! # What is claimed
//!
//! `S.x` is the definition `x` of statute `S` applied to the facts; every
//! "in some case" claim also says `R ∧ D`: each number is at most the
//! greatest value of its fact (`(Nat.blt upper x = false)`; the emitted
//! definitions do not state these bounds, and without them a number no
//! case can have would be a witness), and the `domain` definition of each
//! statute involved holds.
//!
//! | Statement | Proposition |
//! |---|---|
//! | `CanApply` | `S.applies` |
//! | `CanFailToApply` | `S.fails` |
//! | `ElementNecessary(i)` | `S.in_force_holds ∧ S.pre<i>_fails ∧ S.pre<j>_holds` (every `j ≠ i`) `∧ S.exc<k>_fails` (every `k`) `∧ S.fails` |
//! | `ExceptionDefeats(e)` | `S.in_force_holds ∧ S.pre<j>_holds` (every `j`) `∧ S.exc<k>_holds` (the exception `e`) `∧ S.fails` |
//! | `OppositeEffectsOverlap` | `A.applies ∧ B.applies`, and the effects are opposite (checked when the claim is made) |
//! | `AmendmentDiffers` | `¬ ((A.applies ↔ B.applies) ∧ (A.fails ↔ B.fails))` |
//! | `Equivalent` (every case) | `∀ facts, (A.applies ↔ B.applies) ∧ (A.fails ↔ B.fails)` |
//! | `Dead` (every case) | `∀ facts, S.applies → False` |
//!
//! A claim about some case has two theorems. The *instance* theorem states
//! the proposition with the values of the case as arguments; it is always
//! written, and its size does not grow with a quantifier prefix. The
//! *existential* theorem `∃ facts, ...` closes it with the case as
//! witness; it does not mention the case at all, and is written when the
//! claim has at most [`DEFAULT_EXISTENTIAL_BINDERS`] facts (configurable)
//! and fits the profile ([`ProofScript::closing`] says which).
//!
//! A claim about every case has no witness. [`Prover::prove_every_case`]
//! proves it only by identity - the two sides are the same formula of the
//! specification, whose constructors flatten, sort and deduplicate
//! conjunctions and disjunctions, fold constants and remove double
//! negations - and otherwise answers [`ProofError::NotEstablished`]: the
//! question goes to a solver.
//!
//! # The proof schemas
//!
//! The term builder follows the shape the emitter gives a formula. A goal
//! the generator believes true gets a closed term; a goal it believes
//! false gets a *refuter*, a term of type `False` over one hypothesis `h`
//! of the goal.
//!
//! | Goal | Believed true: proof | Believed false: refuter over `h` |
//! |---|---|---|
//! | `True`, a proposition fact that is true | `True.intro` | - |
//! | `False`, a proposition fact that is false | - | `h` |
//! | `(Nat.blt k n = b)`, `(Nat.beq n k = b)` | `Eq.refl b` | `Legalis.Core.ne_true_of_eq_false (Nat.blt k n) (Eq.refl false) h` (for `b` = `true`; `ne_false_of_eq_true` and `Eq.refl true` for `false`) |
//! | `(a ∧ b ∧ ...)` | `⟨pa, pb, ...⟩` | the refuter of the first false part over `h.2. ... .1` |
//! | `(a ∨ b ∨ ...)` | `Or.inr (... (Or.inl p))` for the first true part | `Or.elim h fa (fun h' => Or.elim h' fb ...)`, each `f` the refutation of one part |
//! | `(¬ a)` | `fun h => ` the refuter of `a` | `h pa` |
//! | `(a → b)` | `fun h => pb`, or `fun h => False.elim (`refuter of `a``)` | `fb (h pa)` |
//! | `(a ↔ b)` | `⟨fun h => pb, fun h => pa⟩`, or both by `False.elim` | `fb (h.1 pa)` or `fa (h.2 pb)` |
//! | a definition applied to the case | the name of a lemma `D v... := ` proof of its body | `L h`, with a lemma `L : D v... → False` |
//!
//! Numeric atoms are closed by reflexivity on the literal the comparison
//! evaluates to (never `rfl`); a false one goes through one of the two
//! lemmas `legalis-formal` builds as kernel terms. Every definition that
//! occurs is proved or refuted once, in a lemma of its own, and referred
//! to by name: definitions are never unfolded inside a larger term, and a
//! shared definition is never proved twice.
//!
//! Three things the OxiLean 0.1.7 elaborator does not do are routed
//! around, each by a lemma:
//!
//! * it gives the argument of a hypothesis no expected type, so `h ⟨..⟩`
//!   and `h (fun ..)` fail: such an argument is always a name;
//! * it does not elaborate a redex `(fun h => ..) x`: a function applied
//!   to something that is not a hypothesis is always a name or a Core
//!   lemma;
//! * a theorem whose statement begins with `¬` gives the hypothesis of its
//!   `fun` no type: a refuting lemma is stated as `goal → False`.
//!
//! (It also mistypes the branch `fun h => h` of an `Or.elim`; the branch
//! for a false constant is written `fun h => False.elim h`.)
//!
//! # Size
//!
//! Every theorem is held to the limits of the profile
//! ([`ProofOptions::with_limits`]). The script is first built whole, one
//! lemma per definition and one combining theorem. If a theorem passes a
//! limit it is built again with every part whose evidence is large in a
//! lemma of its own (the tail of a long conjunction or disjunction is such
//! a part). If a theorem still does not fit - its statement alone can be
//! too large - the answer is [`ProofError::LimitExceeded`]. Nothing here
//! recurses over a formula, a proposition or a term: goals are visited
//! front to back and texts are written with an explicit stack.
//!
//! ```
//! use legalis_core::formal::lean::{emit, screen, LeanOptions, ProfileLimits};
//! use legalis_core::formal::proof::{ProofOptions, Prover, Role};
//! use legalis_core::formal::{from_context, lower, Statement, StatuteRef};
//! use legalis_core::{
//!     AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute,
//!     StatuteException,
//! };
//! use std::collections::HashMap;
//!
//! let statute = Statute::new("benefit", "Benefit", Effect::new(EffectType::Grant, "benefit"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
//!     .with_exception(StatuteException::new(
//!         "high-income",
//!         "income above 5,000,000",
//!         Condition::income(ComparisonOp::GreaterThan, 5_000_000),
//!     ));
//! let lowered = lower(std::slice::from_ref(&statute)).unwrap();
//! let module = emit(lowered.spec(), &LeanOptions::new()).unwrap();
//! let prover = Prover::new(lowered.spec(), &module).unwrap();
//!
//! // "The exception defeats the rule", shown by a rich adult.
//! let statement = Statement::ExceptionDefeats {
//!     statute: StatuteRef::of(&statute).unwrap(),
//!     exception: "high-income".to_string(),
//! };
//! let claim = prover.claim(&statement).unwrap();
//! let attributes = HashMap::from([
//!     ("age".to_string(), "40".to_string()),
//!     ("income".to_string(), "9000000".to_string()),
//! ]);
//! let case = from_context(lowered.spec(), &AttributeBasedContext::new(attributes)).unwrap();
//! let script = prover.prove(&claim, &case, &ProofOptions::new()).unwrap();
//!
//! // The statements that carry the claim are the ones the claim gives.
//! let instance = script.instance().unwrap();
//! assert_eq!(instance.statement(), claim.instance_statement(&case).unwrap());
//! assert_eq!(script.existential().unwrap().statement(), claim.closed_statement());
//! // Lemmas first, then the instance, then the existential theorem.
//! let roles: Vec<Role> = script.theorems().map(|t| t.role()).collect();
//! assert_eq!(roles.last(), Some(&Role::Existential));
//! // The text is in the profile; a checker is given the module followed by it.
//! let source = module.with_theorems(&script.text());
//! assert!(screen(&source, &ProfileLimits::default()).is_ok());
//! ```

mod claim;
mod error;
mod goal;
mod prover;
mod script;
mod term;
#[cfg(test)]
mod tests;

pub use claim::{Claim, MAX_PROPOSITION_NODES, Part, Proposition};
pub use error::ProofError;
pub use prover::Prover;
pub use script::{
    Closing, DEFAULT_EXISTENTIAL_BINDERS, DEFAULT_LABEL, MAX_LABEL_BYTES, ProofOptions,
    ProofScript, Role, Theorem,
};
