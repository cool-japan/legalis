# legalis-verifier

Formal verification for Legalis-RS legal statutes.

## Overview

This crate provides static analysis for collections of statutes: reference
cycles, statutes that can never apply, contradictions between statutes,
redundant preconditions, unreachable branches and checks against
constitutional principles. Every check either decides its question, or says
that it did not: a check that was not carried out is never reported as
passed.

## Features

- Circular reference detection (iterative strongly connected components; no
  recursion limit on long chains or deep conditions)
- Dead statute detection: statutes that can never apply, decided exactly
  without a solver (interval reasoning over numeric conditions, dates,
  attributes and propositions, through legalis-core)
- Contradiction detection: pairs of statutes whose effects conflict (Grant /
  Revoke or Obligation / Prohibition of the same thing) and that can apply
  together, unconditional statutes included, with a witness context
- Redundant precondition and unreachable branch detection (exact entailment)
- Constitutional principles as documented rules over the statute model, with
  application-registered predicates for principles that need legal judgement
- Three outcomes: `verify_report` lists the checks that were not carried out
  (conditions outside the decided fragment, principles without a rule)
- Signed verification evidence (`evidence`): one canonical digest of a
  statute and its result, signed with legalis-crypto (hybrid Ed25519 +
  ML-DSA by default, SLH-DSA for a hash-based scheme)
- RFC 3161 time-stamps of evidence digests (feature `timestamp`): token bound
  to the digest, certificate path checked at the time-stamp, CRL revocation
  on request
- OpenTimestamps anchoring of evidence digests in the Bitcoin block chain
  (feature `opentimestamps`); a confirmation trusts the configured header
  sources for the chain they report
- External proof assistants run as subprocesses with a time limit (`prover`)
- Consistency proofs of statutes (`formal_methods`): Lean 4 proofs made and
  kernel-checked in process by legalis-formal (feature `lean`); Coq,
  Isabelle/HOL, ACL2 and PVS files checked by the prover you configure
  (`with_prover`), with evidence beyond exit status 0. A proof is validated
  against its statute (`validate_proof_for`); what was not proved is reported
  as not checked
- Dense-time reachability of timed automata within a time bound (zones,
  `try_verify_timed_reachability`)
- Compliance games derived from statute parameters, with pure and two-by-two
  mixed Nash equilibria computed exactly (`game_theory`)
- Notifications (`notifications`): signed webhooks and SMTP (feature
  `notifications`) and callbacks, delivered only on acknowledgement
- Signed proof certificates (`proof_certificate`): the claim, the proof, the
  method and the statute's canonical digest under one signature;
  `verify_at` checks key, content, statute and validity period
- Zero-knowledge proofs of knowledge of a committed statute
  (`zero_knowledge`, on legalis-crypto `zk`): the statute stays hidden, the
  statement is bound to the proof but not proven by it; not post-quantum
  sound
- TEE attestation (`tee`, feature `tee-attestation`): Intel SGX DCAP v3
  quotes and AMD SEV-SNP reports verified against trust anchors you pin
  (certificate path, revocation as you choose, signatures, measurements,
  report data). SGX platforms and quoting enclaves are judged by Intel's
  signed TCB info and QE identity, which you supply; anything but
  `UpToDate` is refused unless you accept the status. SEV-SNP reports must
  be of the chip and TCB their VCEK certificate was issued for and reach
  your minimum TCB. Both paths are tested with evidence of a real platform
  (an SGX quote; an AMD Milan report, of a debug guest, which is refused
  unless you call `allow_debug_guests`). Running
  inside an enclave needs a `TeeBackend` built for the hardware; this crate
  has none and answers Unsupported
- Secure multi-party evaluation (`multiparty`, on legalis-crypto `sharing`):
  parties secret-share the subject's age and income, only the verdict of
  the statute is opened, inputs are committed and the transcript can be
  signed. Semi-honest parties, a trusted dealer, all parties in one
  process; no proof of correct computation; Age / Income comparisons with
  And / Or / Not only
- Encrypted statutes (`homomorphic`): `EncryptedStatute::seal` / `open`
  (AEAD envelope under your key), and evaluation with Paillier-encrypted
  thresholds (`EncryptedConditions`): an evaluator computes blinded
  encrypted differences, only the key holder decrypts the verdict (and
  learns each comparison's outcome); Paillier is not post-quantum
- Differential privacy (`differential_privacy`, on legalis-crypto `dp`):
  count, average complexity and error rate with exact discrete Laplace
  noise, ε split in thirds, budgets charged to a `PrivacyAccountant`
- Signed third-party attestations
  (`CertificationFramework::issue_attestation`,
  `ThirdPartyAttestation::verify_at`)
- Certification checks (`certification_framework`): ISO 27001, SOC 2 and
  GDPR controls judged one by one from what statutes state in structured
  form (effect parameters, required attributes, declared mappings; the
  table is in `certification_framework::controls`). A control that cannot
  be judged is "not checked" and prevents compliance; SOC 2 Type II needs a
  stated period of operation. Algorithm names and availability figures are
  found by a lexicon that ignores prohibited algorithms. It checks texts,
  not organisations
- Model checks (`ml_verification`): fairness and drift. Equal opportunity,
  equalized odds and calibration need actual labels
  (`verify_fairness_with_labels`), concept and label drift need labelled
  samples (`detect_drift_with_predictions`); without them they are reported
  as not checked
- Budget balance in `verify_mechanism_design`: credits minus debits per
  jurisdiction and currency, exact decimals, each transfer counted once
- Jurisdictional rule sets (`PrincipleRegistry::verify_for_jurisdiction`,
  `verify_for_jurisdiction_report` with predicates by principle id): an
  unknown jurisdiction, a principle without a rule and a composite over
  undefined or undecided principles are not checked, never passed
- Verification agents (`autonomous_agents`): the agent runs the verifier's
  checks in an order chosen by its strategy (UCB1 over earlier rewards; the
  verdict never depends on the order), trains its heuristics on the real
  outcomes, decides "can the statute apply?" also by counterexample-guided
  abstraction refinement with unsatisfiable-core lemmas (`cegar`), builds
  goal trees discharged by exact checks (`goals`), and meta-verifies its
  decider by differential testing against brute-force evaluation and CEGAR
  (`meta`; evidence, not a proof)
- Report schedules (`report_scheduling`): a schedule runs only when its cron
  expression (UTC, to the minute) is due, missed firings coalesce into one
  run, an unreadable schedule is reported and not run; output file names
  cannot leave the output directory; recipients are mailed through a
  `NotificationDispatcher` (`ReportScheduler::notify_recipients`)

## Usage

### Basic Verification

```rust
use legalis_verifier::StatuteVerifier;
use legalis_verifier::checks::Outcome;
use legalis_core::{Statute, Effect, EffectType};

let statutes = vec![
    Statute::new("statute-1", "First Law", Effect::new(EffectType::Grant, "Permission")),
    Statute::new(
        "statute-2",
        "Second Law",
        Effect::new(EffectType::Revoke, "Permission").with_parameter("appeal", "administrative court"),
    ),
];

let verifier = StatuteVerifier::new();

// Three outcomes: passed, failed, or incomplete (some checks not carried out).
let report = verifier.verify_report(&statutes);
match report.outcome() {
    Outcome::Passed => println!("All checks passed"),
    Outcome::Failed => println!("Errors: {:?}", report.result.errors),
    Outcome::Incomplete => {
        for item in &report.unchecked {
            println!("not carried out: {}", item.message());
        }
    }
    _ => {}
}

// The 0.1.x result: unchecked items make it fail with an Ambiguity error
// whose message starts with "not checked:" or "undecided:".
let result = verifier.verify(&statutes);
assert!(!result.passed); // the grant and the revocation contradict
```

## Verification Checks

### 1. Circular Reference Detection

A statute refers to another through a `Condition::Custom` whose description
is `statute:<id>`, in a precondition or an exception:
```
Statute A references Statute B
Statute B references Statute A
```

### 2. Dead Statute Detection

Statutes whose period of validity, preconditions and exceptions can never
hold together:
```
WHEN AGE >= 18 AND AGE < 18  // Always false
```

### 3. Constitutional Compliance

Each `PrincipleCheck` is a rule documented in `checks::principles`:

| Check | Rule |
|---|---|
| `NoDiscrimination`, `EqualityCheck`, `EqualProtection` | no condition on a protected characteristic (race, religion, sex, gender, disability, ...) unless the effect names a `justification` |
| `RequiresProcedure`, `DueProcess` | a `Revoke` effect or a sanction (`sanction` parameter) needs discretion logic or a `procedure` / `appeal` / `hearing` / `review` parameter |
| `ProceduralDueProcess` | an adverse effect needs `notice` and `hearing` or `appeal` |
| `NoRetroactivity` | a restrictive effect must not be `retroactive`, apply before its effective date, or take effect before enactment |
| `PrivacyImpact` | special-category personal data needs a `legal_basis` |
| `Proportionality`, `Accessibility`, `FreedomOfExpression`, `PropertyRights`, `Custom` | not checked unless the application registers a predicate |

```rust
use legalis_verifier::{ConstitutionalPrinciple, PrincipleCheck, StatuteVerifier};
use legalis_verifier::checks::principles::PrincipleFinding;

let principles = vec![ConstitutionalPrinciple {
    id: "dignity".to_string(),
    name: "Human Dignity".to_string(),
    description: "Human dignity is inviolable".to_string(),
    check: PrincipleCheck::Custom { description: "dignity".to_string() },
}];

let verifier = StatuteVerifier::with_principles(principles)
    .with_principle_predicate("dignity", |statute: &legalis_core::Statute| {
        if statute.effect.parameters.contains_key("degrading_treatment") {
            PrincipleFinding::Violates { reasons: vec!["degrading treatment".to_string()] }
        } else {
            PrincipleFinding::Complies
        }
    });
```

### 4. Logical Contradiction Detection

Pairs of statutes with conflicting effects on the same subject that can apply
in one context (decided exactly by `legalis_core::contradiction`).

## SMT Solver

With the `smt-solver` feature the crate exports `SmtVerifier` (OxiZ, pure
Rust):

```toml
[dependencies]
legalis-verifier = { version = "0.1.7", features = ["smt-solver"] }
```

`Calculation`, `Threshold`, `Composite`, `Fuzzy` and `Temporal` conditions
have no exact encoding yet (phase 4b) and are refused with an error, as are
conditions nested deeper than `MAX_CONDITION_DEPTH`; `Probabilistic`
conditions are encoded exactly as the evaluator reads them. String values are
numbered injectively (no hashing), and `find_unsat_core` returns a core from
which no condition can be dropped, or an error. The checks of
`StatuteVerifier` do not depend on the feature and do not fall back to
guesses: what they cannot decide is reported as not checked.

## Model checking, distribution, treaties, self-healing

- `verify_ltl`, `verify_ctl` and `verify_ctl_star` are exact (Buchi automata
  with nested depth-first search for LTL, symbolic fixpoints for CTL, the
  labelling reduction for CTL*); `try_verify_*` report a system or formula
  that cannot be checked (no initial state, formula over the size limit) as an
  error instead of false. A state without successor stutters.
- `DistributedCoordinator` runs one thread per worker, retries transient
  worker failures, bounds each attempt by a timeout, replicates statutes over
  several workers, caches by content digest and runs the whole-set checks
  (cycles, contradictions) once over all statutes. Workers are pluggable
  (`VerificationWorker`).
- `CrossDomainVerifier` ships no treaty text: register a `TreatyInstrument`
  of requirements, each decided on the statute model (effect, parameters,
  discretion, applicability entailment or overlap); an unregistered treaty
  or an undecided requirement is never compliance.
- The self-healing components derive conflicts, corrections, predictions and
  cost-benefit figures from the statutes, their recorded history and
  caller-supplied cost models; there is no trained model. Edits are verified
  by exact entailment before they are offered or applied, and unpriced
  figures are `NaN` or an error, never invented.

## Complexity Analysis

The verifier includes comprehensive complexity metrics for statutes:

```rust
use legalis_verifier::{analyze_complexity, complexity_report};

let metrics = analyze_complexity(&statute);
println!("Complexity Level: {}", metrics.complexity_level);
println!("Score: {}/100", metrics.complexity_score);

// Generate report for multiple statutes
let report = complexity_report(&statutes);
println!("{}", report);
```

### Complexity Metrics

- **condition_count**: Number of preconditions
- **condition_depth**: Maximum nesting level
- **logical_operator_count**: AND, OR, NOT operations
- **condition_type_count**: Number of distinct condition types
- **has_discretion**: Whether discretionary logic is present
- **cyclomatic_complexity**: Measure of code paths (1 + decisions)
- **complexity_score**: Overall score (0-100)
- **complexity_level**: Simple, Moderate, Complex, or Very Complex

### Complexity Levels

- **Simple (0-25)**: Few conditions, minimal complexity
- **Moderate (26-50)**: Some nesting or multiple conditions
- **Complex (51-75)**: Deep nesting or many logical operators
- **Very Complex (76-100)**: Consider simplification

## License

Apache-2.0
