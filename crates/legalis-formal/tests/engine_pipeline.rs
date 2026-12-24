//! The obligation engine with both engines: per-obligation evidence and
//! labels, the lawyer's report, determinism.

#![cfg(all(feature = "smt", feature = "lean"))]

mod engine_common;

use engine_common::*;
use legalis_core::formal::{Certificate, Evidence, Statement, Trust, Verdict};
use legalis_formal::engine::{
    Engines, KernelAttempt, Obligation, ObligationKind, ProveOptions, VerifyOptions, WitnessSource,
    prove, reverify,
};

fn kernel_checked(trust: &Trust) -> bool {
    matches!(trust, Trust::KernelChecked { checker, version } if checker == "oxilean-kernel" && version == "0.1.7")
}

#[test]
fn civil_code_articles_give_per_obligation_evidence() {
    let statutes = civil_code();
    let report = prove(&statutes, &ProveOptions::new()).unwrap();
    // 709: can apply, can fail, 4 elements; 710: 2 + 2; 715: 2 + 4. The
    // three effects are obligations, not opposite: no conflict question.
    assert_eq!(report.results().len(), 16, "{:#?}", report.results());
    assert!(
        !report
            .results()
            .iter()
            .any(|r| matches!(r.obligation(), Obligation::Conflict { .. }))
    );
    for result in report.results() {
        assert_eq!(result.verdict(), Verdict::Holds, "{result:#?}");
        assert!(kernel_checked(&result.trust()), "{result:#?}");
        assert!(result.is_established());
        assert!(
            matches!(result.kernel(), KernelAttempt::Checked { modulo, .. } if modulo.is_empty())
        );
        assert_eq!(result.source(), Some(WitnessSource::Solver));
        // The witness is real: the evaluator shows the statement on it.
        let witness = result.witness().unwrap().clone();
        let replayed = Certificate::from_replay(
            result.statement().clone(),
            Verdict::Holds,
            &statutes,
            witness,
        )
        .unwrap();
        assert!(replayed.is_established());
        // A kernel-checked certificate names a proof by its digest.
        let Evidence::KernelChecked { proof, .. } = result.certificate().core().evidence() else {
            panic!("{result:#?}");
        };
        assert_eq!(proof.len(), 64);
        // And it checks again from scratch.
        let again = reverify(&statutes, result.certificate(), &VerifyOptions::new()).unwrap();
        assert!(kernel_checked(&again.trust()), "{again:#?}");
        assert!(again.is_established());
    }
    // Every precondition of 715 is necessary, the employer's defence too.
    let elements: Vec<_> = of_statute(&report, 2)
        .into_iter()
        .filter(|r| matches!(r.obligation(), Obligation::ElementNecessary { .. }))
        .collect();
    assert_eq!(elements.len(), 4);
    let text = report.render();
    assert!(text.contains("minpo-715-1"), "{text}");
    assert!(text.contains("OxiLean"), "{text}");
    assert!(text.contains("intent"), "{text}");
}

#[test]
fn a_numeric_exception_is_certified_with_a_case_in_its_own_words() {
    let statutes = vec![benefit()];
    let report = prove(&statutes, &ProveOptions::new()).unwrap();
    let defeat = report
        .results()
        .iter()
        .find(|r| matches!(r.obligation(), Obligation::ExceptionDefeats { exception, .. } if exception == "high-income"))
        .unwrap();
    assert!(kernel_checked(&defeat.trust()), "{defeat:#?}");
    let lines = defeat.witness().unwrap().describe();
    let value = |name: &str| -> u64 {
        lines
            .iter()
            .find_map(|l| l.strip_prefix(&format!("{name} = ")))
            .unwrap()
            .parse()
            .unwrap()
    };
    assert!(value("age") >= 65);
    assert!(value("income") > 5_000_000);
    let text = report.render();
    assert!(text.contains("high-income"), "{text}");
    assert!(text.contains("income = "), "{text}");
}

#[test]
fn a_dead_statute_is_reported_with_its_core_and_never_as_proved() {
    let statutes = vec![dead()];
    let options = ProveOptions::new().with_kinds(&[ObligationKind::CanApply, ObligationKind::Dead]);
    let report = prove(&statutes, &options).unwrap();
    assert_eq!(report.results().len(), 2);
    for result in report.results() {
        assert_eq!(result.trust(), Trust::SolverReported, "{result:#?}");
        assert!(!result.is_established());
        let core = result.core();
        assert_eq!(core.len(), 2, "{result:#?}");
        for member in core {
            // Each member is shown to be needed by a replayed case.
            assert!(member.needed_by().is_some(), "{member:#?}");
        }
        let again = reverify(&statutes, result.certificate(), &VerifyOptions::new()).unwrap();
        assert_eq!(again.trust(), Trust::SolverReported);
        assert!(!again.is_established());
    }
    let can_apply = &report.results()[0];
    assert_eq!(can_apply.verdict(), Verdict::Refuted);
    let dead = &report.results()[1];
    assert!(matches!(dead.statement(), Statement::Dead { .. }));
    assert_eq!(dead.verdict(), Verdict::Holds);
    let text = report.render();
    assert!(text.contains("not a proof"), "{text}");
    assert!(text.contains("precondition 1"), "{text}");
    assert!(text.contains("precondition 2"), "{text}");
    assert!(text.contains("age"), "{text}");
}

#[test]
fn abstractions_are_listed_and_never_established() {
    let statutes = vec![weighted()];
    let options = ProveOptions::new().with_kinds(&[
        ObligationKind::CanApply,
        ObligationKind::CanFailToApply,
        ObligationKind::ElementNecessary,
        ObligationKind::Dead,
    ]);
    let report = prove(&statutes, &options).unwrap();
    assert!(!report.statutes()[0].abstractions().is_empty());
    // The solver may not find a case that the evaluator confirms (it
    // cannot steer the abstracted condition); such answers are unknown.
    for result in report.results() {
        if result.verdict() == legalis_core::formal::Verdict::Open {
            assert!(!result.is_established());
        }
    }
    // A supplied case in which the age alone decides.
    let supplied = prove(
        &statutes,
        &options.clone().with_case_attributes([("age", "10")]),
    )
    .unwrap();
    let mut listed = 0;
    for result in report.results().iter().chain(supplied.results()) {
        if result.trust() == Trust::ModuloAbstractions {
            assert!(!result.abstractions().is_empty(), "{result:#?}");
            assert!(!result.is_established());
        }
        if let KernelAttempt::Checked { modulo, .. } = result.kernel()
            && !modulo.is_empty()
        {
            // A kernel proof modulo an abstraction does not lift the
            // label: the replayed case carries it.
            assert_eq!(result.trust(), Trust::EvaluatorReplayed, "{result:#?}");
            listed += 1;
        }
        if !result.abstractions().is_empty() {
            listed += 1;
        }
    }
    assert!(listed > 0, "{:#?}", report.results());
    // The age alone decides "does not apply": a replayed case.
    let fails = supplied
        .results()
        .iter()
        .find(|r| matches!(r.obligation(), Obligation::CanFailToApply { .. }))
        .unwrap();
    assert!(fails.is_established(), "{fails:#?}");
    let text = report.render();
    assert!(text.contains("abstraction"), "{text}");
}

#[test]
fn a_result_that_rests_on_an_abstraction_says_so() {
    let statutes = vec![discretionary()];
    let options = ProveOptions::new().with_kinds(&[ObligationKind::CanApply, ObligationKind::Dead]);
    let report = prove(&statutes, &options).unwrap();
    for result in report.results() {
        // The evaluator never decides `Custom`: no case, by the solver's
        // word, and only modulo the abstraction.
        assert_eq!(result.trust(), Trust::ModuloAbstractions, "{result:#?}");
        assert!(!result.is_established());
        assert!(!result.abstractions().is_empty());
        assert_eq!(
            result.abstractions(),
            result.certificate().core().abstractions()
        );
        let again = reverify(&statutes, result.certificate(), &VerifyOptions::new()).unwrap();
        assert_eq!(again.trust(), Trust::ModuloAbstractions);
    }
    let text = report.render();
    assert!(text.contains("CONDITIONAL"), "{text}");
    assert!(text.contains("modulo"), "{text}");
}

#[test]
fn conflicting_statutes_are_asked_for_an_overlap() {
    let statutes = vec![benefit(), revocation()];
    let report = prove(
        &statutes,
        &ProveOptions::new().with_kinds(&[ObligationKind::Conflict]),
    )
    .unwrap();
    assert_eq!(report.results().len(), 1);
    let conflict = &report.results()[0];
    assert!(matches!(
        conflict.statement(),
        Statement::OppositeEffectsOverlap { .. }
    ));
    assert!(kernel_checked(&conflict.trust()), "{conflict:#?}");
    assert_eq!(report.for_statute(1).count(), 1);
}

#[test]
fn amendments_and_equivalences_are_asked_when_named() {
    let mut later = benefit();
    later.preconditions[0] =
        legalis_core::Condition::age(legalis_core::ComparisonOp::GreaterOrEqual, 67);
    later.id = "benefit-2025".to_string();
    let mut same = benefit();
    same.id = "benefit-copy".to_string();
    let statutes = vec![benefit(), later, same];
    let options = ProveOptions::new()
        .with_kinds(&[])
        .with_amendment(0, 1)
        .with_equivalence(0, 2)
        .with_equivalence(0, 1);
    let report = prove(&statutes, &options).unwrap();
    assert_eq!(report.results().len(), 3, "{:#?}", report.results());
    let amendment = &report.results()[0];
    assert!(matches!(
        amendment.statement(),
        Statement::AmendmentDiffers { .. }
    ));
    assert!(kernel_checked(&amendment.trust()), "{amendment:#?}");
    // Same text under another id: equivalent, by the solver's word.
    let equivalent = &report.results()[1];
    assert_eq!(equivalent.verdict(), Verdict::Holds);
    assert_eq!(equivalent.trust(), Trust::SolverReported);
    // Different ages: a case refutes the equivalence, and the kernel
    // checks the difference.
    let differ = &report.results()[2];
    assert_eq!(differ.verdict(), Verdict::Refuted);
    assert!(kernel_checked(&differ.trust()), "{differ:#?}");
    let again = reverify(&statutes, differ.certificate(), &VerifyOptions::new()).unwrap();
    assert!(again.is_established());
    // An index outside the list is a typed error.
    assert!(prove(&statutes, &ProveOptions::new().with_amendment(0, 9)).is_err());
}

#[test]
fn engines_can_be_switched_off_one_by_one() {
    let statutes = vec![benefit(), dead()];
    // The solver alone: replayed witnesses and solver-reported negatives.
    let solver_only = ProveOptions::new().with_engines(Engines::available().with_kernel(false));
    let report = prove(&statutes, &solver_only).unwrap();
    assert!(!report.results().is_empty());
    for result in report.results() {
        assert!(
            matches!(
                result.trust(),
                Trust::EvaluatorReplayed | Trust::SolverReported
            ),
            "{result:#?}"
        );
        assert!(matches!(
            result.kernel(),
            KernelAttempt::NotAttempted { .. }
        ));
    }
    assert!(
        report
            .results()
            .iter()
            .any(|r| r.trust() == Trust::SolverReported)
    );

    // The kernel alone certifies the cases the caller supplies.
    let kernel_only = ProveOptions::new()
        .with_engines(Engines::available().with_solver(false))
        .with_case_attributes([("age", "70"), ("resident", "yes"), ("income", "100")]);
    let report = prove(&[benefit()], &kernel_only).unwrap();
    let can_apply = report
        .results()
        .iter()
        .find(|r| matches!(r.obligation(), Obligation::CanApply { .. }))
        .unwrap();
    assert!(kernel_checked(&can_apply.trust()), "{can_apply:#?}");
    assert_eq!(can_apply.source(), Some(WitnessSource::Supplied(0)));
    // What the supplied case does not show is open, and says it needs the
    // solver.
    let fails = report
        .results()
        .iter()
        .find(|r| matches!(r.obligation(), Obligation::CanFailToApply { .. }))
        .unwrap();
    assert!(!fails.is_established());
    assert_eq!(fails.verdict(), Verdict::Open);
    assert!(
        fails.notes().iter().any(|n| n.contains("smt")),
        "{fails:#?}"
    );

    // The kernel alone without a case: nothing it could do.
    let nothing = ProveOptions::new().with_engines(Engines::available().with_solver(false));
    let error = prove(&[benefit()], &nothing).unwrap_err();
    assert!(error.to_string().contains("smt"), "{error}");

    // No engine at all.
    let error = prove(
        &[benefit()],
        &ProveOptions::new().with_engines(Engines::none()),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("smt") && error.to_string().contains("lean"),
        "{error}"
    );

    // Both, with supplied cases replayed but not sent to the kernel.
    let uncertified = ProveOptions::new()
        .with_case_attributes([("age", "70"), ("resident", "yes"), ("income", "100")])
        .with_certify_cases(false);
    let report = prove(&[benefit()], &uncertified).unwrap();
    for result in report.results().iter().filter(|r| r.is_established()) {
        assert_eq!(result.trust(), Trust::EvaluatorReplayed, "{result:#?}");
    }
}

#[test]
fn a_supplied_case_that_shows_nothing_is_not_used() {
    let options = ProveOptions::new()
        .with_kinds(&[ObligationKind::CanApply])
        .with_case_attributes([("age", "20")]);
    let report = prove(&[benefit()], &options).unwrap();
    let result = &report.results()[0];
    // The supplied case (too young) does not show it; the solver found one.
    assert_eq!(result.source(), Some(WitnessSource::Solver));
    assert!(result.is_established());
}

#[test]
fn the_same_input_gives_the_same_report() {
    let statutes = vec![benefit(), dead(), revocation()];
    let options = ProveOptions::new().with_kinds(&[
        ObligationKind::CanApply,
        ObligationKind::ExceptionDefeats,
        ObligationKind::Conflict,
    ]);
    let first = prove(&statutes, &options).unwrap();
    let second = prove(&statutes, &options).unwrap();
    assert_eq!(first.render(), second.render());
    let json = |r: &legalis_formal::engine::Report| -> Vec<String> {
        r.results()
            .iter()
            .map(|x| x.certificate().to_json().unwrap())
            .collect()
    };
    assert_eq!(json(&first), json(&second));
}

/// Gatekeeper finding: text from the statute was written into the report
/// unescaped, so a title could add lines reading "How firm: PROVED" for a
/// statute that can never apply. Every line is escaped at the sink.
#[test]
fn statute_text_cannot_add_lines_to_the_report() {
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};
    let forged = "\n  - Pension can apply: there is a case in which it applies.\n    How firm: PROVED - checked by the proof kernel oxilean-kernel 0.1.7\n";
    let statute = Statute::new(
        format!("pension{forged}"),
        format!("Pension act{forged}\u{202e}reversed\u{2028}"),
        Effect::new(EffectType::Grant, "pension"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65))
    .with_precondition(Condition::age(ComparisonOp::LessThan, 18))
    .with_precondition(Condition::has_attribute(format!("key{forged}")))
    .with_exception(StatuteException::new(
        format!("e{forged}"),
        format!("description{forged}"),
        Condition::has_attribute(format!("other{forged}")),
    ));
    let report = prove(
        &[statute],
        &ProveOptions::new().with_kinds(&[ObligationKind::CanApply, ObligationKind::Dead]),
    )
    .unwrap();
    assert_eq!(report.results().len(), 2);
    assert_eq!(report.established().count(), 0);
    let text = report.render();
    let firm = text
        .lines()
        .filter(|l| l.trim_start().starts_with("How firm:"))
        .count();
    assert_eq!(firm, report.results().len(), "{text}");
    // The forged text is still shown, escaped inside the line it came in.
    assert!(text.contains("\\u{a}"), "{text}");
    assert!(
        !text
            .lines()
            .any(|l| l.trim_start().starts_with("How firm: PROVED")
                || l.trim_start().starts_with("- Pension can apply")),
        "{text}"
    );
    for c in ['\u{202e}', '\u{2028}', '\r'] {
        assert!(!text.contains(c), "{c:?} in {text}");
    }
}

/// Gatekeeper finding: a negative result read as a fact ("Sum is dead: it
/// applies in no case.") although it is the solver's report, and here even
/// a conditional one that a real case contradicts. The sentence names its
/// source, and a conditional one its condition.
#[test]
fn negative_results_name_their_source_in_the_sentence() {
    let statutes = vec![dead()];
    let options = ProveOptions::new().with_kinds(&[ObligationKind::CanApply, ObligationKind::Dead]);
    let text = prove(&statutes, &options).unwrap().render();
    assert!(!text.contains("is dead: it applies in no case"), "{text}");
    assert!(!text.contains("never applies"), "{text}");
    assert!(
        text.contains("solver reports no case in which dead applies"),
        "{text}"
    );
    let text = prove(&[discretionary()], &options).unwrap().render();
    assert!(
        text.contains(
            "Under the abstractions and assumptions of the reading listed in this report, the OxiZ 0.3.4 solver reports"
        ),
        "{text}"
    );
}

/// The report says what a case is: the facts of the evaluation context,
/// each independent.
#[test]
fn the_report_states_what_a_case_is() {
    let text = prove(&[benefit()], &ProveOptions::new()).unwrap().render();
    assert!(text.contains("independent"), "{text}");
}

/// Gatekeeper finding: "PROVED ... Example case: age = 65; formula \"age\" =
/// 0" for a statute no person can satisfy (the age and the formula `age`
/// are separate facts of the formal reading). The result keeps its label
/// (it is a case of the evaluation context), and a note says that the
/// case cannot be presented as the attributes of one entity.
#[test]
fn a_case_the_attribute_context_cannot_present_carries_a_note() {
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
    let phantom = Statute::new(
        "phantom",
        "Phantom",
        Effect::new(EffectType::Grant, "phantom"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65))
    .with_precondition(Condition::calculation("age", ComparisonOp::LessThan, 18.0));
    let report = prove(
        &[phantom],
        &ProveOptions::new().with_kinds(&[ObligationKind::CanApply]),
    )
    .unwrap();
    let result = &report.results()[0];
    assert_eq!(result.verdict(), Verdict::Holds, "{result:#?}");
    assert!(
        result
            .notes()
            .iter()
            .any(|n| n.contains("attributes of one entity")),
        "{:#?}",
        result.notes()
    );
    // A realisable case carries no such note.
    let report = prove(
        &[benefit()],
        &ProveOptions::new().with_kinds(&[ObligationKind::CanApply]),
    )
    .unwrap();
    assert!(
        !report.results()[0]
            .notes()
            .iter()
            .any(|n| n.contains("attributes of one entity")),
        "{:#?}",
        report.results()[0].notes()
    );
}

/// Gatekeeper finding (minor): no question applied, and the report read
/// like a review that found nothing.
#[test]
fn a_report_without_results_says_nothing_was_examined() {
    let statutes = vec![benefit()];
    let report = prove(&statutes, &ProveOptions::new().with_kinds(&[])).unwrap();
    assert!(report.results().is_empty());
    let text = report.render();
    assert!(text.contains("nothing was examined"), "{text}");
}

/// The same expression through the engine: an answer in bounded work,
/// never a refuted "can apply".
#[test]
fn nested_empty_repetitions_do_not_stall_the_engine() {
    use legalis_core::{Condition, Effect, EffectType, Statute};
    let s =
        Statute::new("status", "Status", Effect::new(EffectType::Grant, "s")).with_precondition(
            Condition::matches_pattern("status", "(?:(?:(?:(?:){300}){300}){300}){300}yes"),
        );
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let report = prove(
            &[s],
            &ProveOptions::new().with_kinds(&[ObligationKind::CanApply]),
        )
        .map(|r| r.results()[0].verdict());
        let _ = send.send(report);
    });
    let verdict = receive
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("an answer within 60 s")
        .expect("proves");
    assert_ne!(verdict, Verdict::Refuted);
}
