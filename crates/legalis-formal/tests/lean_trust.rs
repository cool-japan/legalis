#![cfg(feature = "lean")]
//! The trust boundary of `legalis_formal::lean::check`: none of these ends
//! in "proved". Each case is the emitted definitions of one statute plus a
//! hostile or broken theorem part, checked through the public entry point.

use std::sync::Arc;
use std::time::{Duration, Instant};

use legalis_core::formal::lean::{LeanModule, LeanOptions, ProfileLimits, ProfileViolation, emit};
use legalis_core::formal::lower;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_formal::lean::{
    CheckError, CheckOptions, CheckReport, Expected, FileProblem, Refusal, Undecided, Verdict,
    WorkerGauge, check,
};

const STATEMENT: &str = "Legalis.Spec.s_aid.applies True 70";
const PROOF: &str = "⟨True.intro, Eq.refl true⟩";

fn module() -> LeanModule {
    let statute = Statute::new(
        "aid",
        "高齢者支援 Aid",
        Effect::new(EffectType::Grant, "aid"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
    let lowered = lower(&[statute]).expect("lowers");
    emit(lowered.spec(), &LeanOptions::new()).expect("emits")
}

fn options() -> CheckOptions {
    CheckOptions::new().with_gauge(Arc::new(WorkerGauge::new()))
}

fn expected(m: &LeanModule) -> Expected {
    Expected::from_module(m).with_theorem("t", STATEMENT)
}

/// The outcome of `theorems` after the emitted definitions, expecting `t`.
fn run(theorems: &str) -> Result<CheckReport, CheckError> {
    let m = module();
    check(&m.with_theorems(theorems), &expected(&m), &options())
}

/// Not proved: refused before the engine, or in the report with a reason.
fn not_proved(theorems: &str) -> Option<CheckReport> {
    match run(theorems) {
        Err(CheckError::Refused(_)) => None,
        Err(other) => panic!("{other}"),
        Ok(report) => {
            assert!(
                !report.is_proved("Legalis.Spec.t"),
                "{theorems}\n{report:#?}"
            );
            assert!(report.proved().is_empty(), "{report:#?}");
            assert!(!report.all_proved());
            Some(report)
        }
    }
}

fn verdict(report: &CheckReport) -> &Verdict {
    report.outcome("Legalis.Spec.t").expect("outcome").verdict()
}

#[test]
fn the_control_is_proved() {
    let report = run(&format!("theorem t : {STATEMENT} := {PROOF}")).expect("runs");
    assert!(report.all_proved(), "{report:#?}");
    assert_eq!(verdict(&report), &Verdict::Proved);
    // Every emitted definition is accepted (not proved: it is a definition).
    for o in report.outcomes() {
        if o.name() != "Legalis.Spec.t" {
            assert_eq!(o.verdict(), &Verdict::Accepted, "{}", o.name());
        }
    }
}

#[test]
fn a_wrong_witness_is_not_proved() {
    let report = not_proved(&format!(
        "theorem t : {STATEMENT} := {PROOF}\ntheorem u : Legalis.Spec.s_aid.applies True 64 := {PROOF}"
    ))
    .expect("elaborated");
    // `u` is not expected either: the file has a problem.
    assert!(
        report
            .problems()
            .iter()
            .any(|p| matches!(p, FileProblem::Unexpected { .. }))
    );
    // The witness 64 is below the threshold: `u` itself does not check.
    let u = report
        .outcomes()
        .iter()
        .find(|o| o.name() == "Legalis.Spec.u");
    assert!(u.is_none(), "only expected declarations have outcomes");
    assert!(
        report
            .diagnostics()
            .iter()
            .any(|d| d.severity == "error" && d.line > 0),
        "{report:#?}"
    );
}

#[test]
fn a_false_witness_for_the_expected_statement_is_not_proved() {
    // 64 < 65: `Nat.blt 64 64` is false, the proof says true.
    let m = module();
    let expected =
        Expected::from_module(&m).with_theorem("t", "Legalis.Spec.s_aid.applies True 64");
    let report = check(
        &m.with_theorems(&format!(
            "theorem t : Legalis.Spec.s_aid.applies True 64 := {PROOF}"
        )),
        &expected,
        &options(),
    )
    .expect("runs");
    assert!(matches!(
        verdict(&report),
        Verdict::NotProved(Refusal::Status(_))
    ));
    assert!(report.proved().is_empty());
}

#[test]
fn sorry_is_refused_before_the_engine() {
    for theorems in [
        format!("theorem t : {STATEMENT} := sorry"),
        format!("theorem s : {STATEMENT} := sorry\ntheorem t : {STATEMENT} := Legalis.Spec.s"),
        format!("theorem t : {STATEMENT} := sorryAx _ Bool.false"),
    ] {
        assert!(
            matches!(
                run(&theorems),
                Err(CheckError::Refused(ProfileViolation::ForbiddenWord { .. }))
            ),
            "{theorems}"
        );
    }
}

#[test]
fn axioms_opaque_constants_and_tactics_are_refused_before_the_engine() {
    for theorems in [
        format!("axiom cheat : {STATEMENT}\ntheorem t : {STATEMENT} := Legalis.Spec.cheat"),
        format!("opaque cheat : {STATEMENT}\ntheorem t : {STATEMENT} := Legalis.Spec.cheat"),
        format!("theorem t : {STATEMENT} := by exact {PROOF}"),
        format!("theorem t : {STATEMENT} := by decide"),
        format!("theorem t : {STATEMENT} := by simp"),
        format!("set_option maxRecDepth 100000\ntheorem t : {STATEMENT} := {PROOF}"),
        format!("theorem t : {STATEMENT} := (fun x => x) (Classical.choice ⟨{PROOF}⟩)"),
    ] {
        assert!(
            matches!(run(&theorems), Err(CheckError::Refused(_))),
            "{theorems}"
        );
    }
}

#[test]
fn a_proof_of_another_proposition_is_not_proved() {
    let report = not_proved("theorem t : True := True.intro").expect("elaborated");
    assert_eq!(
        verdict(&report),
        &Verdict::NotProved(Refusal::StatementMismatch)
    );
    // A statement that is definitionally the same is still another text.
    let report = not_proved(&format!(
        "theorem t : True ∧ (Nat.blt 64 70 = true) := {PROOF}"
    ))
    .expect("elaborated");
    assert_eq!(
        verdict(&report),
        &Verdict::NotProved(Refusal::StatementMismatch)
    );
}

#[test]
fn a_definition_instead_of_a_theorem_is_not_proved() {
    let report = not_proved(&format!("def t : {STATEMENT} := {PROOF}")).expect("elaborated");
    assert_eq!(verdict(&report), &Verdict::NotProved(Refusal::KindMismatch));
}

#[test]
fn a_changed_definition_is_not_accepted() {
    // The emitted definitions with the threshold moved, under the same
    // names: the theorem is true of the text, but not of the statute.
    let m = module();
    let text = m.text().replace("Nat.blt 64", "Nat.blt 3");
    assert_ne!(text, m.text());
    let source = format!(
        "{text}\nnamespace Legalis.Spec\ntheorem t : Legalis.Spec.s_aid.applies True 4 := {PROOF}\nend Legalis.Spec\n"
    );
    let expected = Expected::from_module(&m).with_theorem("t", "Legalis.Spec.s_aid.applies True 4");
    let report = check(&source, &expected, &options()).expect("runs");
    assert!(report.proved().is_empty(), "{report:#?}");
    assert!(
        report
            .outcomes()
            .iter()
            .any(|o| matches!(o.verdict(), Verdict::NotProved(Refusal::DefinitionMismatch)))
    );
}

#[test]
fn a_shadowed_prelude_name_is_not_proved() {
    let m = module();
    for redefinition in [
        "def Nat.blt (a : Nat) (b : Nat) : Bool := Bool.true\n",
        "def Nat.beq (a : Nat) (b : Nat) : Bool := Bool.true\n",
        "def True : Prop := False\n",
    ] {
        let source = format!(
            "{redefinition}{}",
            m.with_theorems(&format!("theorem t : {STATEMENT} := {PROOF}"))
        );
        match check(&source, &expected(&m), &options()) {
            Err(CheckError::Refused(_)) => {}
            Err(other) => panic!("{other}"),
            Ok(report) => {
                assert!(report.proved().is_empty(), "{redefinition}{report:#?}");
                assert!(
                    report.problems().iter().any(|p| matches!(
                        p,
                        FileProblem::ReservedName { .. } | FileProblem::PreludeChanged { .. }
                    )),
                    "{redefinition}{report:#?}"
                );
            }
        }
    }
}

#[test]
fn a_redefined_core_lemma_is_not_proved() {
    let m = module();
    for redefinition in [
        "theorem Legalis.Core.ne_true_of_eq_false : True := True.intro\n",
        "namespace Legalis\nnamespace Core\ntheorem ne_false_of_eq_true : True := True.intro\nend Core\nend Legalis\n",
        "namespace Legalis\nnamespace Core\ndef helper : Prop := True\nend Core\nend Legalis\n",
    ] {
        let source = format!(
            "{redefinition}{}",
            m.with_theorems(&format!("theorem t : {STATEMENT} := {PROOF}"))
        );
        match check(&source, &expected(&m), &options()) {
            Err(CheckError::Refused(_)) => {}
            Err(other) => panic!("{other}"),
            Ok(report) => {
                assert!(report.proved().is_empty(), "{redefinition}{report:#?}");
                assert!(!report.problems().is_empty(), "{redefinition}{report:#?}");
            }
        }
    }
}

#[test]
fn a_parse_error_in_an_unrelated_declaration_is_not_proved() {
    let mut engine_saw = 0;
    for broken in [
        "theorem u : True :=\n",
        "def v : Prop := ∧ True\n",
        "def w : Prop True\n",
    ] {
        let report = not_proved(&format!("{broken}\ntheorem t : {STATEMENT} := {PROOF}"));
        if let Some(report) = report {
            engine_saw += 1;
            assert!(
                report
                    .problems()
                    .iter()
                    .any(|p| matches!(p, FileProblem::Parse { .. })),
                "{broken}{report:#?}"
            );
            assert_eq!(verdict(&report), &Verdict::NotProved(Refusal::File));
        }
    }
    assert!(engine_saw > 0, "every case was stopped by the screen");
}

#[test]
fn a_missing_expected_theorem_is_not_proved() {
    let m = module();
    let expected = expected(&m).with_theorem("t2", STATEMENT);
    let report = check(
        &m.with_theorems(&format!("theorem t : {STATEMENT} := {PROOF}")),
        &expected,
        &options(),
    )
    .expect("runs");
    assert_eq!(
        report.outcome("Legalis.Spec.t2").map(|o| o.verdict()),
        Some(&Verdict::NotProved(Refusal::Missing))
    );
    // `t` itself checks, but the set is not complete.
    assert!(matches!(
        verdict(&report),
        Verdict::NotProved(Refusal::Incomplete(_))
    ));
    assert!(report.proved().is_empty());
    // No theorems at all.
    let report = check(&m.with_theorems(""), &expected, &options()).expect("runs");
    assert!(report.proved().is_empty());
    // The definitions left out.
    let report = check(
        &format!("namespace Legalis.Spec\ntheorem t : {STATEMENT} := {PROOF}\nend Legalis.Spec\n"),
        &expected,
        &options(),
    );
    match report {
        Ok(report) => assert!(report.proved().is_empty()),
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn a_duplicate_declaration_is_not_proved() {
    let report = not_proved(&format!(
        "theorem t : {STATEMENT} := {PROOF}\ntheorem t : {STATEMENT} := {PROOF}"
    ))
    .expect("the screen lets it through");
    assert!(
        report
            .problems()
            .iter()
            // OxiLean refuses the second itself and leaves it unnamed.
            .any(|p| matches!(
                p,
                FileProblem::Duplicate { .. } | FileProblem::Unnamed { .. }
            )),
        "{report:#?}"
    );
}

#[test]
fn an_over_deep_term_is_a_typed_error() {
    let deep = format!(
        "theorem t : {STATEMENT} := {}{PROOF}{}",
        "(".repeat(600),
        ")".repeat(600)
    );
    let m = module();
    let wide =
        ProfileLimits::default().with_operators(legalis_core::formal::lean::OPERATORS_CEILING);
    assert!(matches!(
        check(
            &m.with_theorems(&deep),
            &expected(&m),
            &options().with_limits(wide)
        ),
        Err(CheckError::Refused(ProfileViolation::NestingTooDeep { .. }))
    ));
    // With the default limits the operator count is reached first.
    assert!(matches!(run(&deep), Err(CheckError::Refused(_))));
    // At the ceiling of the screen the dedicated stack holds: an answer,
    // not a crash.
    let limits = ProfileLimits::default()
        .with_nesting(legalis_core::formal::lean::NESTING_CEILING)
        .with_operators(legalis_core::formal::lean::OPERATORS_CEILING);
    let deep = format!(
        "theorem t : {STATEMENT} := {}{PROOF}{}",
        "(".repeat(1000),
        ")".repeat(1000)
    );
    let report = check(
        &m.with_theorems(&deep),
        &expected(&m),
        &options().with_limits(limits),
    );
    match report {
        Ok(report) => {
            // Redundant brackets: the same term.
            assert!(report.all_proved(), "{report:#?}");
        }
        Err(e) => panic!("{e}"),
    }
    let huge = "-- x\n".repeat(2 * 1024 * 1024);
    assert!(matches!(
        run(&huge),
        Err(CheckError::Refused(ProfileViolation::TooLarge { .. }))
    ));
}

/// A theorem whose kernel check takes long: nested existentials over many
/// binders with a long conjunction of comparisons.
fn slow_source(m: &LeanModule, binders: usize) -> (String, Expected) {
    let vars: Vec<String> = (0..binders).map(|i| format!("v{i}")).collect();
    let mut statement = String::new();
    for v in &vars {
        statement.push_str(&format!("∃ {v} : Nat, "));
    }
    let body: Vec<String> = vars
        .iter()
        .map(|v| format!("(Nat.blt 64 {v} = true)"))
        .collect();
    statement.push_str(&format!("({})", body.join(" ∧ ")));
    let mut proof = String::new();
    for _ in &vars {
        proof.push_str("⟨70, ");
    }
    let refls: Vec<&str> = vars.iter().map(|_| "Eq.refl true").collect();
    proof.push_str(&format!("⟨{}⟩", refls.join(", ")));
    proof.push_str(&"⟩".repeat(vars.len()));
    let expected = Expected::from_module(m).with_theorem("slow", &statement);
    (
        m.with_theorems(&format!("theorem slow : {statement} :=\n  {proof}")),
        expected,
    )
}

fn slow_limits() -> ProfileLimits {
    ProfileLimits::default()
        .with_nesting(legalis_core::formal::lean::NESTING_CEILING)
        .with_operators(legalis_core::formal::lean::OPERATORS_CEILING)
}

#[test]
fn an_expired_kernel_deadline_is_unknown() {
    let m = module();
    let (source, expected) = slow_source(&m, 60);
    let started = Instant::now();
    let report = check(
        &source,
        &expected,
        &options()
            .with_limits(slow_limits())
            .with_kernel_deadline(Duration::from_millis(1)),
    )
    .expect("runs");
    assert!(started.elapsed() < Duration::from_secs(60));
    assert!(report.proved().is_empty(), "{report:#?}");
    assert!(report.budget_exhausted(), "{report:#?}");
    assert!(
        report
            .outcomes()
            .iter()
            .any(|o| matches!(o.verdict(), Verdict::Unknown(Undecided::Budget))),
        "{report:#?}"
    );
}

#[test]
fn exhausted_fuel_is_unknown() {
    let m = module();
    let (source, expected) = slow_source(&m, 60);
    let report = check(
        &source,
        &expected,
        &options().with_limits(slow_limits()).with_fuel(10_000),
    )
    .expect("runs");
    assert!(report.proved().is_empty(), "{report:#?}");
    assert!(report.budget_exhausted(), "{report:#?}");
}

#[test]
fn a_caller_timeout_is_unknown_in_bounded_time() {
    let m = module();
    let (source, expected) = slow_source(&m, 60);
    let gauge = Arc::new(WorkerGauge::new());
    let started = Instant::now();
    let report = check(
        &source,
        &expected,
        &CheckOptions::new()
            .with_gauge(Arc::clone(&gauge))
            .with_limits(slow_limits())
            .with_timeout(Duration::from_millis(1)),
    )
    .expect("runs");
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert!(report.proved().is_empty());
    for o in report.outcomes() {
        assert_eq!(
            o.verdict(),
            &Verdict::Unknown(Undecided::Timeout),
            "{}",
            o.name()
        );
    }
}

#[test]
fn too_many_abandoned_workers_answer_unknown_at_once() {
    let m = module();
    let (source, expected) = slow_source(&m, 60);
    let gauge = Arc::new(WorkerGauge::new());
    let options = CheckOptions::new()
        .with_gauge(Arc::clone(&gauge))
        .with_limits(slow_limits())
        .with_timeout(Duration::from_millis(1))
        .with_max_abandoned(1);
    // The first is abandoned (unless it finished within the timeout).
    let first = check(&source, &expected, &options).expect("runs");
    assert!(first.proved().is_empty());
    eprintln!("abandoned after the first check: {}", gauge.abandoned());
    if gauge.abandoned() >= 1 {
        let started = Instant::now();
        let second = check(&source, &expected, &options).expect("runs");
        assert!(started.elapsed() < Duration::from_secs(1));
        for o in second.outcomes() {
            assert!(
                matches!(
                    o.verdict(),
                    Verdict::Unknown(Undecided::TooManyAbandonedWorkers { .. })
                ),
                "{o:?}"
            );
        }
    }
    // With no abandoned worker allowed the answer is immediate.
    let none = CheckOptions::new()
        .with_gauge(Arc::new(WorkerGauge::new()))
        .with_max_abandoned(0);
    let report = check(
        &m.with_theorems(&format!("theorem t : {STATEMENT} := {PROOF}")),
        &expected_t(&m),
        &none,
    )
    .expect("runs");
    assert!(report.proved().is_empty());
    assert!(report.outcomes().iter().all(|o| matches!(
        o.verdict(),
        Verdict::Unknown(Undecided::TooManyAbandonedWorkers { .. })
    )));
}

fn expected_t(m: &LeanModule) -> Expected {
    expected(m)
}

#[test]
fn the_slow_theorem_is_proved_when_given_the_time() {
    let m = module();
    let (source, expected) = slow_source(&m, 8);
    let report = check(&source, &expected, &options().with_limits(slow_limits())).expect("runs");
    assert!(report.all_proved(), "{report:#?}");
}

/// Terms nested by words rather than brackets: a projection chain and a
/// long dotted name. The screen bounds both (a projection counts as an
/// operator, a name has at most `MAX_NAME_PARTS` parts).
#[test]
fn deep_words_are_refused_by_the_screen() {
    let projections = format!(
        "theorem u : True := True.intro{}\ntheorem t : {STATEMENT} := {PROOF}",
        ".1".repeat(200_000)
    );
    let dotted = format!(
        "theorem t : {STATEMENT} := Legalis.Spec.x{}\n",
        ".b".repeat(200_000)
    );
    for theorems in [&projections, &dotted] {
        for limits in [ProfileLimits::default(), slow_limits()] {
            let m = module();
            assert!(matches!(
                check(
                    &m.with_theorems(theorems),
                    &expected(&m),
                    &options().with_limits(limits)
                ),
                Err(CheckError::Refused(_))
            ));
        }
    }
}

/// The deepest terms the ceilings of the screen let through, on the
/// smallest stack the options allow: an answer, not a crash.
#[test]
fn the_ceilings_hold_at_the_smallest_stack() {
    let m = module();
    let implication = vec!["True"; 4000].join(" → ");
    let nested = format!("{}True{}", "(".repeat(1000), ")".repeat(1000));
    let cases = [
        (implication, "True.intro".to_string()),
        (
            vec!["True"; 2000].join(" → "),
            "fun _ => ".repeat(1999) + "True.intro",
        ),
        (nested, "True.intro".to_string()),
    ];
    for (statement, proof) in cases {
        let theorems = format!("theorem t : {statement} := {proof}");
        let expected = Expected::from_module(&m).with_theorem("t", &statement);
        let options = options()
            .with_limits(slow_limits())
            .with_stack_bytes(0)
            .with_timeout(Duration::from_secs(300));
        // Each of these is within the ceilings: the engine sees it.
        let report = check(&m.with_theorems(&theorems), &expected, &options).expect("runs");
        eprintln!(
            "{} bytes: {:?}",
            statement.len(),
            report.outcome("Legalis.Spec.t").map(|o| o.verdict())
        );
    }
    // Applications at the length ceiling, nested until the token ceiling:
    // the deepest application term the screen lets through.
    let limits = slow_limits();
    let arguments = limits.max_application() - 1;
    let levels = (limits.max_tokens() - 8) / (arguments + 1);
    let mut nested = String::from("a");
    for _ in 0..levels {
        nested = format!("(a{} {nested})", " a".repeat(arguments - 1));
    }
    let theorems = format!("theorem t : True → True := fun a => {nested}\n");
    let screened = legalis_core::formal::lean::screen(&theorems, &limits).expect("in the profile");
    assert!(screened.max_application >= arguments, "{screened:?}");
    let deep_expected = Expected::from_module(&m).with_theorem("t", "True → True");
    let deep_options = options()
        .with_limits(limits)
        .with_stack_bytes(0)
        .with_timeout(Duration::from_secs(300));
    let report = check(&m.with_theorems(&theorems), &deep_expected, &deep_options).expect("runs");
    // Ill-typed: an answer, never "proved".
    assert!(!report.is_proved("Legalis.Spec.t"));
    // A projection chain at the operator ceiling.
    let chain = format!(
        "theorem t : {STATEMENT} := {PROOF}\ntheorem u : True := True.intro{}",
        ".1".repeat(4000)
    );
    let options = options()
        .with_limits(slow_limits())
        .with_stack_bytes(0)
        .with_timeout(Duration::from_secs(300));
    let report = check(&m.with_theorems(&chain), &expected(&m), &options).expect("runs");
    // `u` is not expected: nothing is proved.
    assert!(report.proved().is_empty());
}

/// Statements are written into the reference text the checker elaborates
/// on its own. A statement that comments out the next one and defines it
/// as `True` would let a proof of `True` stand for the real claim
/// (gatekeeper finding, reproduced through `engine::reverify`): a
/// statement is screened on its own, and refused when it could end its
/// declaration or start or hide another.
#[test]
fn a_statement_cannot_rewrite_the_reference() {
    let m = module();
    let expected = Expected::from_module(&m)
        .with_theorem(
            "a",
            "True\n\ndef legalis_statement_1 : Prop :=\n  True\n\n/-",
        )
        .with_theorem("t", "False")
        .with_theorem("b", "-/\ndef legalis_statement_2 : Prop :=\n  True");
    let theorems = "theorem a : True := True.intro\ntheorem t : True := True.intro\ntheorem b : True := True.intro\n";
    match check(&m.with_theorems(theorems), &expected, &options()) {
        Err(CheckError::Statement { .. }) => {}
        Ok(report) => panic!(
            "a forged reference was checked; t proved: {}",
            report.is_proved("Legalis.Spec.t")
        ),
        Err(other) => panic!("refused for another reason: {other}"),
    }
    // Each trick on its own is refused as well.
    for statement in [
        "True -- the rest of the line",
        "True /- a comment -/",
        "True\ntheorem u : True := True.intro",
        "True\nend Legalis.Spec",
        "True\nnamespace X",
        "(True",
        "True)",
    ] {
        let expected = Expected::from_module(&m).with_theorem("t", statement);
        assert!(
            check(
                &m.with_theorems("theorem t : True := True.intro\n"),
                &expected,
                &options()
            )
            .is_err(),
            "{statement:?} was accepted as a statement"
        );
    }
}

/// An application of 400,000 arguments overflowed the worker's stack and
/// ended the process; it is refused by the screen before any engine.
#[test]
fn a_long_application_is_refused_before_the_engine() {
    let m = module();
    let theorems = format!(
        "theorem t : {STATEMENT} := {PROOF}\ntheorem t_boom : True → True := fun a => a{}\n",
        " a".repeat(400_000)
    );
    assert!(matches!(
        check(&m.with_theorems(&theorems), &expected(&m), &options()),
        Err(CheckError::Refused(
            ProfileViolation::ApplicationTooLong { .. } | ProfileViolation::TooManyTokens { .. }
        ))
    ));
}
