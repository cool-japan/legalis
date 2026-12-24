//! Certificates of the obligation engine: serialisation, re-verification
//! from scratch, and refusal of tampered certificates and changed
//! statutes.

#![cfg(all(feature = "smt", feature = "lean"))]

mod engine_common;

use engine_common::*;
use legalis_core::formal::{Trust, Verdict};
use legalis_core::{ComparisonOp, Condition, Statute};
use legalis_formal::engine::{
    CERTIFICATE_VERSION, EngineCertificate, Obligation, ObligationKind, ProveOptions, Rejection,
    VerifyOptions, proof_digest, prove, reverify,
};
use serde_json::Value;

fn certificate(
    statutes: &[Statute],
    kind: ObligationKind,
    pick: impl Fn(&Obligation) -> bool,
) -> EngineCertificate {
    let report = prove(statutes, &ProveOptions::new().with_kinds(&[kind])).unwrap();
    report
        .results()
        .iter()
        .find(|r| pick(r.obligation()))
        .unwrap()
        .certificate()
        .clone()
}

fn kernel_certificate() -> (Vec<Statute>, EngineCertificate) {
    let statutes = vec![benefit()];
    let c = certificate(&statutes, ObligationKind::ExceptionDefeats, |_| true);
    (statutes, c)
}

fn edit(
    certificate: &EngineCertificate,
    change: impl FnOnce(&mut Value),
) -> Result<EngineCertificate, String> {
    let mut value: Value = serde_json::from_str(&certificate.to_json().unwrap()).unwrap();
    change(&mut value);
    EngineCertificate::from_json(&value.to_string()).map_err(|e| e.to_string())
}

fn refused(statutes: &[Statute], certificate: &EngineCertificate) -> Rejection {
    reverify(statutes, certificate, &VerifyOptions::new()).unwrap_err()
}

#[test]
fn a_certificate_survives_its_json_and_checks_again() {
    let (statutes, c) = kernel_certificate();
    let text = c.to_json().unwrap();
    assert!(text.contains("legalis-formal/certificate"));
    let back = EngineCertificate::from_json(&text).unwrap();
    assert_eq!(back, c);
    let again = reverify(&statutes, &back, &VerifyOptions::new()).unwrap();
    assert!(matches!(again.trust(), Trust::KernelChecked { .. }));
    assert!(again.is_established());
    assert!(!again.checks().is_empty());
}

#[test]
fn an_edited_proof_is_refused() {
    let (statutes, c) = kernel_certificate();
    let text = c.kernel().unwrap().text().to_string();
    assert!(text.contains("Eq.refl true"), "{text}");
    let forged = text.replacen("Eq.refl true", "Eq.refl false", 1);
    // With the old digest: the digest no longer matches.
    let stale = edit(&c, |v| v["kernel"]["text"] = Value::String(forged.clone())).unwrap();
    assert!(matches!(
        refused(&statutes, &stale),
        Rejection::ProofDigest { .. }
    ));
    // With a fresh digest everywhere: the kernel refuses the proof.
    let digest = proof_digest(&forged).unwrap();
    let fresh = edit(&c, |v| {
        v["kernel"]["text"] = Value::String(forged.clone());
        v["kernel"]["digest"] = Value::String(digest.clone());
        v["certificate"]["evidence"]["KernelChecked"]["proof"] = Value::String(digest.clone());
    })
    .unwrap();
    assert!(
        matches!(refused(&statutes, &fresh), Rejection::ProofFails { .. }),
        "{:?}",
        refused(&statutes, &fresh)
    );
}

#[test]
fn a_swapped_witness_is_refused() {
    let (statutes, c) = kernel_certificate();
    let other = certificate(&statutes, ObligationKind::CanFailToApply, |_| true);
    let witness = serde_json::to_value(other.witness().unwrap()).unwrap();
    let swapped = edit(&c, |v| v["witness"] = witness).unwrap();
    assert!(matches!(
        refused(&statutes, &swapped),
        Rejection::WitnessFails { .. }
    ));
}

#[test]
fn a_changed_verdict_is_refused() {
    let (statutes, c) = kernel_certificate();
    let changed = edit(&c, |v| {
        v["certificate"]["verdict"] = Value::String("Refuted".into())
    })
    .unwrap();
    assert_eq!(changed.core().verdict(), Verdict::Refuted);
    assert!(reverify(&statutes, &changed, &VerifyOptions::new()).is_err());
}

#[test]
fn a_relabelled_theorem_is_refused() {
    let (statutes, c) = kernel_certificate();
    let relabelled = edit(&c, |v| {
        for t in v["kernel"]["theorems"].as_array_mut().unwrap() {
            t["role"] = Value::String("Lemma".into());
        }
    })
    .unwrap();
    assert!(matches!(
        refused(&statutes, &relabelled),
        Rejection::Malformed { .. }
    ));
}

#[test]
fn a_changed_statement_is_refused() {
    let (statutes, c) = kernel_certificate();
    let restated = edit(&c, |v| {
        for t in v["kernel"]["theorems"].as_array_mut().unwrap() {
            if t["role"] == "Instance" {
                t["statement"] = Value::String("True".into());
            }
        }
    })
    .unwrap();
    assert!(matches!(
        refused(&statutes, &restated),
        Rejection::StatementChanged { .. }
    ));
}

#[test]
fn a_solver_report_never_reverifies_as_more() {
    let statutes = vec![dead()];
    let c = certificate(&statutes, ObligationKind::Dead, |_| true);
    assert_eq!(c.core().trust(), Trust::SolverReported);
    let again = reverify(&statutes, &c, &VerifyOptions::new()).unwrap();
    assert_eq!(again.trust(), Trust::SolverReported);
    assert!(!again.is_established());
    // Rewritten as kernel-checked, without a proof.
    let promoted = edit(&c, |v| {
        v["certificate"]["evidence"] = serde_json::json!({
            "KernelChecked": {"checker": "oxilean-kernel", "version": "0.1.7", "proof": "00"}
        });
    })
    .unwrap();
    assert!(promoted.core().is_established());
    assert!(matches!(
        refused(&statutes, &promoted),
        Rejection::Malformed { .. }
    ));
    // Rewritten as replayed, with a case that does not show it.
    let replayed = edit(&c, |v| {
        let case = v["core"][0]["needed_by"].clone();
        v["certificate"]["evidence"] = serde_json::json!({"Replayed": {"witness": case}});
    })
    .unwrap();
    assert!(reverify(&statutes, &replayed, &VerifyOptions::new()).is_err());
    // A case of the core that does not show what it is said to show.
    let wrong = edit(&c, |v| {
        let first = v["core"][0]["needed_by"].clone();
        v["core"][1]["needed_by"] = first;
    })
    .unwrap();
    assert!(matches!(
        refused(&statutes, &wrong),
        Rejection::CoreWitnessFails { .. }
    ));
}

#[test]
fn a_foreign_version_is_refused() {
    let (_, c) = kernel_certificate();
    let error = edit(&c, |v| v["version"] = Value::from(CERTIFICATE_VERSION + 1)).unwrap_err();
    assert!(error.contains("version"), "{error}");
    let error = edit(&c, |v| v["format"] = Value::String("something-else".into())).unwrap_err();
    assert!(error.contains("format"), "{error}");
    let core = edit(&c, |v| v["certificate"]["version"] = Value::from(99)).unwrap();
    assert!(!core.core().is_established());
}

#[test]
fn a_changed_statute_is_refused() {
    let (_, c) = kernel_certificate();
    let mut changed = benefit();
    changed.preconditions[0] = Condition::age(ComparisonOp::GreaterOrEqual, 66);
    assert!(matches!(
        refused(&[changed], &c),
        Rejection::StatutesChanged { .. }
    ));
    assert!(matches!(
        refused(&[dead()], &c),
        Rejection::StatutesChanged { .. }
    ));
}

#[test]
fn without_the_kernel_a_proof_reverifies_only_as_a_replay() {
    let (statutes, c) = kernel_certificate();
    let again = reverify(&statutes, &c, &VerifyOptions::new().with_kernel(false)).unwrap();
    assert_eq!(again.trust(), Trust::EvaluatorReplayed);
    assert!(
        again.checks().iter().any(|l| l.contains("not re-run")),
        "{:?}",
        again.checks()
    );
}

/// The impossible pension with a weighted score read as an abstraction.
fn dead_with_an_abstraction() -> Statute {
    let mut s = dead();
    s.id = "deadw".to_string();
    s.preconditions.push(Condition::Threshold {
        attributes: vec![("a".to_string(), 0.3), ("b".to_string(), 0.7)],
        operator: ComparisonOp::GreaterOrEqual,
        value: 100.0,
    });
    s
}

/// "a + b == 0.3": no pair of integers, so dead on the integer domain of
/// a sum; the evaluator applies it at a = 0.1, b = 0.2.
fn integer_sum() -> Statute {
    Statute::new(
        "sum",
        "Sum statute",
        legalis_core::Effect::new(legalis_core::EffectType::Grant, "g"),
    )
    .with_precondition(Condition::Threshold {
        attributes: vec![("a".to_string(), 1.0), ("b".to_string(), 1.0)],
        operator: ComparisonOp::Equal,
        value: 0.3,
    })
}

#[test]
fn stripped_abstractions_are_restored_by_reverification() {
    let statutes = vec![dead_with_an_abstraction()];
    let c = certificate(&statutes, ObligationKind::Dead, |_| true);
    assert_eq!(c.core().trust(), Trust::ModuloAbstractions);
    let honest = reverify(&statutes, &c, &VerifyOptions::new()).unwrap();
    assert_eq!(honest.trust(), Trust::ModuloAbstractions);
    let stripped = edit(&c, |v| {
        v["certificate"]["abstractions"] = serde_json::json!([]);
    })
    .unwrap();
    assert_eq!(stripped.core().trust(), Trust::SolverReported);
    for options in [
        VerifyOptions::new(),
        VerifyOptions::new().with_solver(false),
    ] {
        let again = reverify(&statutes, &stripped, &options).unwrap();
        assert_eq!(
            again.trust(),
            Trust::ModuloAbstractions,
            "{:?}",
            again.checks()
        );
        assert!(!again.certificate().abstractions().is_empty());
    }
}

#[test]
fn a_no_case_on_the_integer_domain_is_conditional_and_stays_so() {
    let statutes = vec![integer_sum()];
    let options = ProveOptions::new()
        .with_kinds(&[ObligationKind::CanApply, ObligationKind::Dead])
        .with_case_attributes([("a", "0.1"), ("b", "0.2")]);
    let report = prove(&statutes, &options).unwrap();
    let dead = report
        .results()
        .iter()
        .find(|r| matches!(r.obligation(), Obligation::Dead { .. }))
        .unwrap();
    assert_eq!(dead.trust(), Trust::ModuloAbstractions);
    assert!(!dead.certificate().core().assumptions().is_empty());
    let text = report.render();
    assert!(!text.contains("How firm: REPORTED"), "{text}");
    // The assumption the conditional sentence refers to is in the report.
    assert!(
        text.contains("Under the abstractions and assumptions"),
        "{text}"
    );
    for assumption in dead.certificate().core().assumptions() {
        assert!(text.contains(assumption.as_str()), "{assumption}\n{text}");
    }
    let stripped = edit(dead.certificate(), |v| {
        v["certificate"]["assumptions"] = serde_json::json!([]);
    })
    .unwrap();
    for options in [
        VerifyOptions::new(),
        VerifyOptions::new().with_solver(false),
    ] {
        let again = reverify(&statutes, &stripped, &options).unwrap();
        assert_eq!(
            again.trust(),
            Trust::ModuloAbstractions,
            "{:?}",
            again.checks()
        );
    }
}

/// The kernel-checked "can apply" of the benefit, rewritten as a solver's
/// "no case" with the given core.
fn forged_no_case(core: Value) -> (Vec<Statute>, EngineCertificate) {
    let statutes = vec![benefit()];
    let c = certificate(&statutes, ObligationKind::CanApply, |_| true);
    assert!(matches!(c.core().trust(), Trust::KernelChecked { .. }));
    let forged = edit(&c, |v| {
        v["certificate"]["verdict"] = Value::String("Refuted".into());
        v["certificate"]["evidence"] = serde_json::json!({
            "SolverReported": {"solver": "oxiz-solver", "version": "0.3.4", "core": [], "witnesses": []}
        });
        v["kernel"] = Value::Null;
        v["witness"] = Value::Null;
        v["source"] = Value::Null;
        v["core"] = core;
    })
    .unwrap();
    (statutes, forged)
}

#[test]
fn a_made_up_no_case_with_an_empty_core_is_refused() {
    let (statutes, forged) = forged_no_case(serde_json::json!([]));
    for options in [
        VerifyOptions::new(),
        VerifyOptions::new().with_solver(false),
    ] {
        assert!(
            matches!(
                reverify(&statutes, &forged, &options),
                Err(Rejection::Malformed { .. })
            ),
            "{:?}",
            reverify(&statutes, &forged, &options)
        );
    }
}

#[test]
fn a_made_up_no_case_the_solver_contradicts_is_refused() {
    let core = serde_json::json!([{
        "provision": {"InForce": {"statute": 0}},
        "text": "the statute is in force",
        "minimality": "NotExamined",
        "needed_by": null
    }]);
    let (statutes, forged) = forged_no_case(core);
    assert!(
        matches!(
            reverify(&statutes, &forged, &VerifyOptions::new()),
            Err(Rejection::Contradicted { .. })
        ),
        "{:?}",
        reverify(&statutes, &forged, &VerifyOptions::new())
    );
    // Without the solver the report is taken as reported, and said to be.
    let taken = reverify(&statutes, &forged, &VerifyOptions::new().with_solver(false)).unwrap();
    assert_eq!(taken.trust(), Trust::SolverReported);
    assert!(!taken.is_established());
    assert!(
        taken.checks().iter().any(|l| l.contains("on trust")),
        "{:?}",
        taken.checks()
    );
}

#[test]
fn an_honest_no_case_is_asked_again_and_stands() {
    let statutes = vec![dead()];
    let c = certificate(&statutes, ObligationKind::Dead, |_| true);
    let again = reverify(&statutes, &c, &VerifyOptions::new()).unwrap();
    assert_eq!(again.trust(), Trust::SolverReported);
    assert!(
        again.checks().iter().any(|l| l.contains("asked again")),
        "{:?}",
        again.checks()
    );
}

#[test]
fn a_kernel_proof_relabelled_as_a_replay_is_refused() {
    let (statutes, c) = kernel_certificate();
    let witness = serde_json::to_value(c.witness().unwrap()).unwrap();
    let lowered = edit(&c, |v| {
        v["certificate"]["evidence"] = serde_json::json!({"Replayed": {"witness": witness}});
    })
    .unwrap();
    assert_eq!(lowered.core().trust(), Trust::EvaluatorReplayed);
    assert!(
        matches!(refused(&statutes, &lowered), Rejection::Malformed { .. }),
        "{:?}",
        refused(&statutes, &lowered)
    );
    // Also without the kernel: the stored proof holds modulo nothing, so
    // the lower label contradicts it on its face.
    let without = VerifyOptions::new().with_kernel(false);
    assert!(
        matches!(
            reverify(&statutes, &lowered, &without),
            Err(Rejection::Malformed { .. })
        ),
        "{:?}",
        reverify(&statutes, &lowered, &without)
    );
}

/// Gatekeeper finding: a lemma statement that redefines the instance
/// statement as `True` in the checker's reference text and comments out
/// the real one. The forged proof is three theorems `: True :=
/// True.intro`; with a fresh digest it must not re-verify, least of all
/// as kernel-checked.
#[test]
fn a_lemma_statement_cannot_rewrite_the_instance_statement() {
    let (statutes, c) = kernel_certificate();
    let record = c.kernel().unwrap();
    let instance = record
        .theorems()
        .iter()
        .find(|t| t.role() == legalis_formal::engine::TheoremRole::Instance)
        .unwrap();
    let theorems = serde_json::json!([
        {
            "name": "t_fa",
            "role": "Lemma",
            "statement": "True\n\ndef legalis_statement_1 : Prop :=\n  True\n\n/-",
        },
        {
            "name": instance.name(),
            "role": "Instance",
            "statement": instance.statement(),
        },
        {
            "name": "t_fb",
            "role": "Lemma",
            "statement": "-/\ndef legalis_statement_2 : Prop :=\n  True",
        },
    ]);
    let text = format!(
        "theorem t_fa : True := True.intro\n\ntheorem {} : True := True.intro\n\ntheorem t_fb : True := True.intro\n",
        instance.name()
    );
    let digest = proof_digest(&text).unwrap();
    let forged = edit(&c, |v| {
        v["kernel"]["theorems"] = theorems;
        v["kernel"]["text"] = Value::String(text.clone());
        v["kernel"]["digest"] = Value::String(digest.clone());
        v["certificate"]["evidence"]["KernelChecked"]["proof"] = Value::String(digest.clone());
    })
    .unwrap();
    match reverify(&statutes, &forged, &VerifyOptions::new()) {
        Err(Rejection::ProofFails { .. }) => {}
        Err(other) => panic!("refused for another reason: {other:?}"),
        Ok(again) => panic!(
            "the forged proof re-verified as {:?}: {:#?}",
            again.trust(),
            again.checks()
        ),
    }
}

/// Gatekeeper finding: a stored proof text carrying an application of
/// 400,000 arguments aborted the verifier with a stack overflow. It is a
/// rejection, not a crash.
#[test]
fn a_stored_proof_with_a_long_application_is_refused() {
    let (statutes, c) = kernel_certificate();
    let text = format!(
        "{}\ntheorem t_boom : True → True := fun a => a{}\n",
        c.kernel().unwrap().text(),
        " a".repeat(400_000)
    );
    let digest = proof_digest(&text).unwrap();
    let forged = edit(&c, |v| {
        v["kernel"]["text"] = Value::String(text.clone());
        v["kernel"]["digest"] = Value::String(digest.clone());
        v["certificate"]["evidence"]["KernelChecked"]["proof"] = Value::String(digest.clone());
    })
    .unwrap();
    assert!(reverify(&statutes, &forged, &VerifyOptions::new()).is_err());
}

/// Gatekeeper finding: with two exceptions sharing an id, the engine
/// reported "exception e never defeats s" (solver-reported) although the
/// second exception does. The engine now finds the case; and a forged
/// solver report about the shared id has no question it answers.
#[test]
fn exceptions_sharing_an_id_are_all_asked_about() {
    use legalis_core::StatuteException;
    let s = Statute::new(
        "s",
        "S",
        legalis_core::Effect::new(legalis_core::EffectType::Grant, "s"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    .with_exception(StatuteException::new(
        "e",
        "too young",
        Condition::age(ComparisonOp::LessThan, 10),
    ))
    .with_exception(StatuteException::new(
        "e",
        "rich",
        Condition::income(ComparisonOp::GreaterThan, 100),
    ));
    let statutes = vec![s];
    let report = prove(
        &statutes,
        &ProveOptions::new().with_kinds(&[ObligationKind::ExceptionDefeats]),
    )
    .unwrap();
    let result = report
        .results()
        .iter()
        .find(|r| matches!(r.obligation(), Obligation::ExceptionDefeats { .. }))
        .unwrap();
    assert_eq!(result.verdict(), Verdict::Holds, "{}", report.render());
    assert!(result.is_established());
    let again = reverify(&statutes, result.certificate(), &VerifyOptions::new()).unwrap();
    assert!(again.is_established());
    // A solver report of "no case" for the shared id: refused.
    let forged = edit(result.certificate(), |v| {
        v["certificate"]["verdict"] = Value::String("Refuted".into());
        v["certificate"]["evidence"] = serde_json::json!({
            "SolverReported": {
                "solver": "oxiz-solver",
                "version": "0.3.4",
                "core": ["statute s is in force"],
                "witnesses": []
            }
        });
        v["kernel"] = Value::Null;
        v["witness"] = Value::Null;
        v["source"] = Value::Null;
        v["core"] = serde_json::json!([{
            "provision": { "InForce": { "statute": 0 } },
            "text": "statute s is in force",
            "minimality": "NotExamined",
            "needed_by": null
        }]);
    })
    .unwrap();
    assert!(
        matches!(
            reverify(&statutes, &forged, &VerifyOptions::new()),
            Err(Rejection::Malformed { .. })
        ),
        "{:?}",
        reverify(&statutes, &forged, &VerifyOptions::new())
    );
}
