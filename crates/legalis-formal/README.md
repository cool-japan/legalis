# legalis-formal

Formal verification back ends for Legalis-RS: SMT solving through OxiZ
and Lean kernel checking through OxiLean, both Pure Rust, for statutes
defined with legalis-core.

Status: work in progress for 0.1.7. Each back end is behind its own
feature, off by default.

## What the back ends reason about

Both back ends work on one formal reading of a statute, made by
`legalis_core::formal::lower`. It lists the facts a case consists of and
reads "the statute applies" as true, false or undetermined, exactly where
the ordinary evaluator of legalis-core answers yes, no or reports an
error. That agreement is tested on generated statutes and cases for every
kind of condition; it is tested, not proved, and it is what a user of any
proof still relies on.

- A case found by an engine is turned back into an evaluation context
  (`to_context`) and replayed through the evaluator (`replay`). Such a
  result rests on the evaluator alone.
- A statement about all cases rests on the engine and on the reading.
  `legalis_core::formal::Certificate` records which engine, and counts a
  result as established only when a proof kernel checked it, or when the
  evaluator replayed a case that settles it. Solver answers, results that
  hold only modulo an abstraction or an assumption, "unknown" and
  "unsupported" are never counted as established.
- A condition the reading does not look into (a matter of judgment, or
  arithmetic it cannot state exactly) becomes a named abstraction with a
  diagnostic. It is never read as true and never dropped.
- The reading is exact only inside its assumptions (for example, the
  attributes of a sum of several attributes are read as integers). A
  result about all cases holds only under them, exactly as a result over
  an abstraction holds only modulo it.

What a *case* is: an answer to each question an evaluation context can
be asked - the age, the income, the date, each attribute, each formula,
each region and relationship. The reading treats these answers as
independent of one another, as the `EvaluationContext` trait allows. The
usual `AttributeBasedContext`, the attributes of one entity, ties them
together: there the age is the attribute `age`, and a formula is
computed from the attributes it names. A case found for the reading may
therefore set the age to 65 and the formula `age` to 0: a case of the
evaluation context, but not the attributes of one person. The obligation
engine presents every confirmed case as the attributes of one entity as
well and notes on the result when it does not show the finding there; the
rendered report says what a case is in its first lines. A "no case"
covers every combination of answers, so it holds for entities too.

## Lean kernel check (feature `lean`)

`legalis_core::formal::lean::emit` writes the reading as Lean source in
a small "Core profile": one definition per reading (`applies`, `fails`,
each precondition and exception, the domain), facts as binders, numeric
comparisons as `Nat.blt` / `Nat.beq` equations. The same text, with
`legalis_core::formal::lean::LEAN4_SUPPORT` in front, also compiles with
Lean 4.

`legalis_formal::lean::check(source, &expected, &options)` runs the
OxiLean kernel in process and answers, for every expected definition and
theorem, whether it is proved, and if not, why. A theorem counts as
proved only when all of this holds:

1. the source passes the profile screen (no `sorry`, `axiom`, `opaque`,
   tactic block, `open`, notation, tab, byte order mark, over-size input,
   numeral of 2^64 or more, too many words or too long an application in
   one declaration, ...), and every expected statement passes the
   statement screen;
2. the file has no parse error and only `def` and `theorem` commands;
3. it declares nothing in `Legalis.Core` or the prelude, and the prelude
   and the Core lemmas are unchanged;
4. every declared name is one that was expected, and none twice;
5. the kernel checked the declaration;
6. its axioms, followed through every constant it uses, are among
   `Nat.beq`, `Nat.ble` and `Nat.blt`, the built-in comparisons of the
   prelude whose values the kernel computes (never `sorryAx`, and none of
   the prelude's other axioms, see `trusted_axioms`);
7. its definitions are the emitted ones and its statement is the one
   asked for, compared as kernel terms;
8. every other expected declaration passes too.

A deadline or fuel limit that runs out, a caller timeout, or too many
abandoned workers gives "unknown", never "proved". The check runs on its
own large-stack thread; only owned data crosses to it. The thread's slot
is reserved on a `WorkerGauge` before it starts, so at most
`DEFAULT_MAX_WORKERS` workers (running or abandoned) live at once however
many callers check at the same moment, and so at most that many are ever
abandoned; no new one starts while `DEFAULT_MAX_ABANDONED` are abandoned
(workers already running can still be abandoned after that). The emitter, the
kernel of OxiLean and the prelude are trusted; the faithfulness of the
emitter to the reading is tested, not proved.

## Proof-carrying statutes (feature `lean`)

`legalis_core::formal::proof` writes the theorems this check is given. A
claim "there is a case in which ..." comes with a case, from a solver or
from anywhere; the case is not believed. `Prover::claim` derives the
statement from the specification alone, `Prover::prove` writes a proof
term for the case, and the kernel accepts the theorem exactly when the
case really satisfies the statement.

```rust,ignore
let lowered = lower(&statutes)?;
let module = emit(lowered.spec(), &LeanOptions::new())?;
let prover = Prover::new(lowered.spec(), &module)?;
let claim = prover.claim(&Statement::CanApply { statute })?;
let script = prover.prove(&claim, &case, &ProofOptions::new())?;
// A claim with abstractions or assumptions holds only modulo them: a
// checked theorem of such a claim is a conditional result.
let modulo = claim.modulo();

// The statements that carry the claim are taken from the claim, never
// from the script; the statements of lemmas are the script's own.
let mut expected = Expected::from_module(&module);
for theorem in script.theorems() {
    let statement = match theorem.role() {
        Role::Instance => claim.instance_statement(&case)?,
        Role::Existential | Role::Universal => claim.closed_statement().to_string(),
        _ => theorem.statement().to_string(),
    };
    expected = expected.with_theorem(theorem.name(), &statement);
}
let report = check(&module.with_theorems(&script.text()), &expected, &options)?;
let proved = report.all_proved() && report.is_proved(script.conclusion().qualified_name());
let established = proved && modulo.is_empty();
```

`check` screens every expected statement on its own before anything is
elaborated (`screen_statement`: one proposition, no comment, no command
keyword, no `:=`, balanced brackets), so a lemma statement taken from a
script someone else wrote cannot change what another statement says; the
statements that carry the claim still come from the claim. The profile
screen also bounds the words, numerals and applications of every
declaration, so proof text from a party that is not trusted cannot
overflow the checker's stack.

- **What is claimed.** The statute can apply; it can fail to apply; an
  element is necessary (the case satisfies every other element and no
  exception, falsifies this one, and the statute does not apply); an
  exception defeats the rule; two statutes with opposite effects both
  apply; an amendment changes the answer. Each statement also says that
  every number is within the range of its fact and that the domain
  formulas of the statutes hold. `Proposition` builds other claims from
  the definitions with `¬`, `∧`, `∨`, `→` and `↔`.
- **Two theorems per claim.** The instance theorem states the
  proposition with the values of the case as arguments (a substitution
  cannot weaken a statement). The existential theorem `∃ facts, ...`
  does not mention the case and is closed with it as witness; it is
  written for up to 24 facts (configurable) and when it fits the limits
  of the profile, and `ProofScript::closing` says whether it was.
- **Equivalence without a case.** `Prover::prove_every_case` proves
  `∀ facts, (A.applies ↔ B.applies) ∧ (A.fails ↔ B.fails)` when the two
  formulations have the same normal form in the specification, by
  identity, and "never applies" for a reading that is the constant
  `False`. Otherwise it answers `NotEstablished`: nothing is proved or
  refuted, and the question goes to the solver. Such a theorem is about
  the reading: when `Claim::holds_only_modulo` is true it holds only
  under `Claim::modulo` (the statute `a + b == 0.3` is "never applies"
  on integers, and the evaluator applies it at a = 0.1, b = 0.2).
- **What can go wrong, and where it stops.** A wrong case, a formula of
  another statute or a defect of the term builder gives a term that does
  not have the type of its statement: the kernel rejects it. The
  generator's own evaluation only saves the trip (`NotShown`: no script
  is written for a case it finds not to show the claim). Trusted are the
  derivation of the statement (one file, `proof/claim.rs`), lowering, the
  emitter, and the kernel with the acceptance rule above.
- **Size.** Every definition that occurs is proved or refuted once, in a
  lemma of its own. A theorem past the limits of the profile is built
  again with its large parts in further lemmas; what still does not fit
  is a typed error (`LimitExceeded`), never a truncated proof.
- **What the theorem does not say.** It is about the formal reading.
  That the witness is a case the ordinary evaluator reads the same way
  is shown by replaying it (`to_context`, `replay`,
  `Certificate::from_replay`), and a claim over an abstraction or with
  an assumption (`Claim::abstractions`, `Claim::assumptions`, both in
  `Claim::modulo`) holds only modulo them.

The tests generate every obligation kind for a numeric statute with an
exception and for Civil Code article 709 and check them with the kernel;
on generated statutes and cases they compare the kernel's verdict with
the ordinary evaluator, also for almost-right cases (one fact flipped, a
number moved by one or put on a threshold, a comparison swapped) and
tampered terms and statements. The generated text also compiles with
Lean 4 (`#[ignore]`d test; set `LEGALIS_LEAN` to the lean binary).

## SMT questions (feature `smt`)

`legalis_formal::smt::SmtChecker::new(&statutes, SmtEngine::default())`
lowers the statutes once and asks questions about them: `can_apply`,
`can_fail_to_apply`, `element_necessary`, `exception_defeats`, `overlap`,
`conflict` (opposite effects), `amendment` (does the outcome change, and
is it widened or narrowed), `equivalent`, `dead` and
`jointly_satisfiable`; `ask` takes any list of requirements.

Each question is written as a flat problem
(`legalis_core::formal::smtlib`): integer and Boolean constants only,
symbols as integer codes with a domain axiom, bounds as axioms, linear
atoms merged and normalised by their GCD; no datatypes, uninterpreted
functions, reals or division. Only the facts the question needs are
declared, and the problem is cut into groups that share no fact; the
answer reports what each group kept. The same problem is also available as
SMT-LIB text (`legalis_core::formal::smtlib::script`), and the tests run
those scripts through OxiZ and compare them with the direct path.

- **A case found** is completed (the constants the solver left open take
  their value in the empty case, and are counted), checked against the
  problem, evaluated by the reading, turned into a real case and replayed
  through the ordinary evaluator. Only then is it reported; a model that
  fails is "unknown".
- **"No case exists"** is the solver's word, labelled solver-reported. It
  comes with a core: the requirements that cannot all hold, minimised by
  deletion, each with a replayed case showing the others alone can hold,
  or marked unproven where a check was unknown; the final set is asked
  again.
- **Exceptions sharing an id.** "Does exception e defeat the rule" is
  about every exception with the id e. Each is asked in turn and the
  first replayed case answers; when none has one, no single core covers
  them all and the answer is "unsupported", never the solver's "no case".
- **"Unknown"** comes with its reason (a conflict or decision limit, the
  watchdog, a panic, a model that did not replay, a problem too large) and
  is never a pass.

Every solver call runs with a fresh solver, logic `ALL`, conflict and
decision limits as the deterministic budget and a time limit, on a worker
thread under a watchdog: OxiZ does not honour its limits inside its
integer branch and bound. A worker the watchdog gave up on keeps running,
and no new call starts while too many of them are (`SmtLimits`). Every
engine counts its workers on one gauge of the process (unless given its
own, `SmtEngine::with_gauge`), and a slot is reserved before a worker
starts, so at most `SmtLimits::max_workers` solver threads live at once
across engines and concurrent callers (abandoned ones included);
`max_abandoned` stops new starts.
OxiZ 0.3.4 answers "unknown" to any problem with an integer constant of
2^63 or more. A fact whose range reaches that far (income up to
`u64::MAX`, a timestamp from `i64::MIN`) is therefore written in two
halves of 32 bits within its exact range, and its comparisons
lexicographically, so questions about the largest incomes are decided.
The SMT-LIB text keeps the plain form and leaves such bounds out, and
the declaration says so.

A text is found for an attribute that must match a regular expression
by writing candidates from the expression itself (literals, classes,
repetitions, alternatives, groups); each is tested by the evaluator's
own matcher before it is used. An expression that matches every text
(one that can match the empty string without an assertion) is stated as
such in the reading.

A "no case" lists every assumption of the reading it depends on, also
when the question folded to a constant and no fact of the attribute was
left to declare: an attribute in a sum of several attributes is read as
an integer, and a "no case" about a statute that tests that attribute
holds only on integers (labelled modulo abstractions).

## Priority between conflicting statutes (feature `smt`)

`legalis_formal::smt::priority::PriorityResolver` decides which statute
yields when two statutes with opposite effects both apply: lex superior
(the higher source), then lex specialis (the more specific statute),
then lex posterior (the later statute). `resolve_case` takes one case,
on which the ordinary evaluator decides what applies; `resolve_class`
takes a class of cases and the competing statutes, and the solver finds
a case of the class in which they all apply, replayed before it is used.

The statutes of each group of conflicts are put in strata, and a
stratified loop finds the smallest set of statutes to set aside, stratum
by stratum from the top, never keeping two opposed statutes. Every solver
call is guarded like the questions above; any "unknown", a budget that
runs out or a disagreement makes the whole answer unknown, with the stage
and what was settled before. The loop does not use `oxiz-opt`, whose
groups are ignored and which reports a satisfiable problem unsatisfiable
on a timeout.

- Each statute in a conflict prevails, yields (to whom, by which
  principle), is set aside by the minimality of the whole resolution
  (labelled so, not called a principle), or is unresolved: a tie is never
  decided arbitrarily. A statute kept only because an opponent tied with
  it, or above it, is set aside by that minimality is labelled
  `PrevailsByCount`, never the plain `Prevails` of a statute the
  principles keep. A missing effective date never decides lex
  posterior.
- Every set of kept statutes the solver returns is checked. "No better
  set" and "no best set with the other choice" are the solver's word; for
  groups of up to 12 statutes (configurable, at most 20) the result is
  checked again by enumerating every set, independently of the solver.
- Specificity comes from the standing data (the number of conditions) by
  default. `SpecificityMode::Derived` uses the derived notion instead: A is
  more specific than B when every case in which A applies is one in which
  B applies (a solver-reported "no case") and not the other way round (a
  replayed case). A comparison that depends on it says so.
- No certificate is issued (legalis-core has no statement about
  priority). `is_verified` is true when nothing rests on the solver's
  word; `is_established` asks besides that every conflict is resolved,
  so a tie left `Unresolved` is verified but never established.

The module documentation compares the resolver with
`legalis_core::StatuteConflictAnalyzer`: the analyzer tries the later date
before specificity and hierarchy, counts Grant against Prohibition as a
conflict whatever the descriptions, ignores whether the statutes apply,
and decides each pair alone.

## The obligation engine (every build)

`legalis_formal::engine::prove(statutes, options)` asks everything
Legalis can establish about a set of statutes and returns one result per
obligation: for each statute "can apply" (and so whether it is dead),
"can fail to apply", "is each precondition needed", "does each exception
defeat the rule"; for each pair with opposite effects "do they conflict";
and the amendments and equivalences the caller names. Each obligation
goes through one pipeline. The statutes it names are lowered together,
and only they. A supplied case is tried, or else the solver finds a case
(it is not believed). The case is replayed through the evaluator. Legalis
writes the Lean statement and the proof term, and the OxiLean kernel
checks them. Then the result is labelled:

| Path | Label | Established |
|---|---|---|
| a case, kernel accepts the proof, no abstraction | kernel-checked | yes |
| a case, kernel off, refusing, undecided or modulo an abstraction | evaluator-replayed | yes |
| the solver reports that no case exists | solver-reported, with the core and a replayed case for each member | no |
| the same, depending on an abstraction or assumption | modulo abstractions, listed | no |
| the solver reached no answer | unknown | no |
| no supplied case shows it and no solver is in use | unsupported | no |

"There is no case" (a dead statute, two formulations that never differ)
is never called proved, and the report says whose word it is: "the solver
reports no case in which ...", preceded by "under the abstractions and
assumptions of the reading" when it holds only under them. An empty list of statutes is an error in
every build; a run in which no question applies says "nothing was
examined". What the features allow:

| Features | What the engine does |
|---|---|
| `smt` and `lean` | certified cases, solver-reported negatives |
| `smt` | evaluator-replayed cases, solver-reported negatives |
| `lean` | certifies the cases the caller supplies; anything else is "unsupported"; with no supplied case it returns a typed error |
| neither | a typed error naming both features |

`Engines` switches a built engine off for one run, so every combination
can be tested in one build.

Every result carries an `EngineCertificate`, written as versioned JSON.
It holds the core certificate: the statement, the content digests of the
statutes, the verdict, the evidence, the label, the abstractions and the
digest of the formal reading. It also holds the case, the proof text and
its theorems, the core with its cases, the checker's and the solver's
names and versions, and the budgets. It holds no time and no random
value.

`engine::reverify` checks a certificate again from scratch against the
statutes the reader holds. It refuses the certificate in these cases:

- the statutes changed;
- Legalis reads them differently today;
- the stored proof does not match its digest;
- the instance or existential statement is not what Legalis writes today
  for this claim and case, or the stored proof text and theorem table are
  not exactly the proof Legalis writes again for them (so no stored lemma
  statement is taken on its word);
- the case does not replay;
- the kernel refuses the proof;
- a solver's "no case" has no core, or a case of its core does not show
  what it is said to show;
- the solver, asked the question again with the verifier's own budgets,
  finds a case the evaluator confirms (`Rejection::Contradicted`);
- a replayed case is stored with a proof that holds modulo nothing (the
  label is lower than its own proof).

A solver-reported certificate re-verifies as solver-reported, never as
more: the abstractions and assumptions it depends on are those stored
together with those found today, so a certificate that leaves them out
gains nothing. Without the solver (feature `smt` off, or
`VerifyOptions::with_solver(false)`) the "no case" is taken on trust,
every abstraction and assumption of the statutes is counted, and the
checks say so. Without the kernel, a kernel-checked certificate
re-verifies as a replayed case at most.

`Report::render` writes the results in plain sentences, one section for
each statute:

- what was established, and how firmly;
- the example case, in the vocabulary of the statute (ages, amounts,
  attribute names);
- for a negative result, the core of provisions the solver reports
  cannot hold together, with the case that shows each one is needed.

Every line is written through one escaping step: line breaks, control
characters and characters that change the direction of text in an id, a
title, a condition, an attribute or a note are shown as escapes, so text
from a statute cannot add a line of its own to the report.

```rust,ignore
use legalis_formal::engine::{prove, reverify, EngineCertificate, ProveOptions, VerifyOptions};

let report = prove(&statutes, &ProveOptions::new())?;
println!("{}", report.render());
let json = report.results()[0].certificate().to_json()?;
let again = reverify(&statutes, &EngineCertificate::from_json(&json)?, &VerifyOptions::new())?;
assert!(again.is_established());
```

`cargo run -p legalis-formal --example prove_statutes --features smt,lean`
prints the report for article 709 of the Civil Code, a benefit with an
exception and a statute that can never apply.

License: Apache-2.0. Part of [Legalis-RS](https://github.com/cool-japan/legalis).
