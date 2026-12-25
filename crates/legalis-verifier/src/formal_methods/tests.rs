//! Tests of the formal-methods generators and validators.
//!
//! The provers themselves are not installed where these tests run; their
//! runs are played by shell scripts under the temporary directory, which
//! check what Legalis gives them and answer as the prover would. The
//! printed formulas are checked against the exact evaluator of
//! legalis-core with an independent evaluator of the ACL2 / Coq prefix
//! syntax written here.

use super::reading::{find_witness, module_name, obligation};
use super::targets::{Target, texts};
use super::*;
use legalis_core::formal::{Value, eval, from_context};
use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException,
};
use std::collections::BTreeMap;

fn yes(key: &str) -> Condition {
    Condition::AttributeEquals {
        key: key.to_string(),
        value: "true".to_string(),
    }
}

fn create_test_statute() -> Statute {
    Statute::new(
        "TEST-001",
        "Test Statute *) (* Fake *)",
        Effect::new(EffectType::Grant, "Allow test action"),
    )
    .with_jurisdiction("TestJurisdiction")
    .with_precondition(Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    })
}

/// Civil Code article 709 (tort liability), as in jurisdictions/jp.
fn article_709() -> Statute {
    Statute::new(
        "minpo-709",
        "民法第709条 不法行為による損害賠償 / Article 709: Tort Liability",
        Effect::new(
            EffectType::Obligation,
            "損害賠償責任 (Liability for Damages)",
        ),
    )
    .with_jurisdiction("JP")
    .with_version(1)
    .with_precondition(Condition::Or(
        Box::new(yes("intent")),
        Box::new(yes("negligence")),
    ))
    .with_precondition(yes("infringement"))
    .with_precondition(yes("causation"))
    .with_precondition(yes("damages_exist"))
}

fn tort_case() -> BTreeMap<String, String> {
    [
        ("negligence", "true"),
        ("infringement", "true"),
        ("causation", "true"),
        ("damages_exist", "true"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

fn adult() -> BTreeMap<String, String> {
    BTreeMap::from([("age".to_string(), "40".to_string())])
}

fn auto() -> FormalMethodsConfig {
    FormalMethodsConfig {
        auto_generate: true,
        timeout_seconds: 20,
        ..FormalMethodsConfig::default()
    }
}

// ---------------------------------------------------------------------
// An independent evaluator of the prefix syntax of the ACL2 and Coq text.

#[derive(Debug, Clone, Copy, PartialEq)]
enum V {
    B(bool),
    I(i128),
}

#[derive(Debug)]
enum S {
    Atom(String),
    List(Vec<S>),
}

fn parse(text: &str) -> Result<S, String> {
    let spaced = text.replace('(', " ( ").replace(')', " ) ");
    let mut stack: Vec<Vec<S>> = vec![Vec::new()];
    for token in spaced.split_whitespace() {
        match token {
            "(" => stack.push(Vec::new()),
            ")" => {
                let done = stack.pop().ok_or("unbalanced")?;
                stack.last_mut().ok_or("unbalanced")?.push(S::List(done));
            }
            atom => stack
                .last_mut()
                .ok_or("unbalanced")?
                .push(S::Atom(atom.to_string())),
        }
    }
    let mut top = stack.pop().ok_or("empty")?;
    if !stack.is_empty() || top.len() != 1 {
        return Err("not one expression".to_string());
    }
    top.pop().ok_or_else(|| "empty".to_string())
}

fn ev(s: &S, env: &BTreeMap<String, V>) -> Result<V, String> {
    match s {
        S::Atom(a) => match a.as_str() {
            "t" | "true" => Ok(V::B(true)),
            "nil" | "false" => Ok(V::B(false)),
            _ => {
                if let Ok(i) = a.parse::<i128>() {
                    Ok(V::I(i))
                } else {
                    env.get(a).copied().ok_or(format!("unbound {a}"))
                }
            }
        },
        S::List(items) => {
            let (head, args) = items.split_first().ok_or("empty list")?;
            let S::Atom(op) = head else {
                return Err("operator is a list".to_string());
            };
            let vals = args
                .iter()
                .map(|a| ev(a, env))
                .collect::<Result<Vec<_>, _>>()?;
            let b = |v: &V| match v {
                V::B(b) => Ok(*b),
                V::I(_) => Err("bool expected".to_string()),
            };
            let i = |v: &V| match v {
                V::I(i) => Ok(*i),
                V::B(_) => Err("int expected".to_string()),
            };
            Ok(match op.as_str() {
                "and" | "andb" => V::B(
                    vals.iter()
                        .map(b)
                        .collect::<Result<Vec<_>, _>>()?
                        .iter()
                        .all(|x| *x),
                ),
                "or" | "orb" => V::B(
                    vals.iter()
                        .map(b)
                        .collect::<Result<Vec<_>, _>>()?
                        .iter()
                        .any(|x| *x),
                ),
                "not" | "negb" => V::B(!b(&vals[0])?),
                "<=" | "Z.leb" => V::B(i(&vals[0])? <= i(&vals[1])?),
                "equal" | "Z.eqb" => V::B(vals[0] == vals[1]),
                "+" | "Z.add" => V::I(vals.iter().map(i).sum::<Result<i128, _>>()?),
                "*" | "Z.mul" => V::I(i(&vals[0])? * i(&vals[1])?),
                "-" => V::I(-i(&vals[0])?),
                "integerp" => V::B(matches!(vals[0], V::I(_))),
                "booleanp" => V::B(matches!(vals[0], V::B(_))),
                other => return Err(format!("unknown operator {other}")),
            })
        }
    }
}

fn statutes_for_faithfulness() -> Vec<Statute> {
    let g = || Effect::new(EffectType::Grant, "g");
    vec![
        Statute::new("a", "adult with low income", g())
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
            .with_precondition(Condition::income(ComparisonOp::LessThan, 5_000_000)),
        article_709(),
        Statute::new("b", "with exception", g())
            .with_precondition(Condition::Not(Box::new(Condition::age(
                ComparisonOp::LessThan,
                65,
            ))))
            .with_exception(StatuteException::new(
                "rich",
                "income above 1000",
                Condition::income(ComparisonOp::GreaterThan, 1000),
            )),
        Statute::new("c", "attribute present or exact age", g()).with_precondition(Condition::Or(
            Box::new(Condition::HasAttribute {
                key: "licence".to_string(),
            }),
            Box::new(Condition::age(ComparisonOp::Equal, 30)),
        )),
    ]
}

fn cases() -> Vec<BTreeMap<String, String>> {
    let mut out = Vec::new();
    let ages = [
        None,
        Some("0"),
        Some("17"),
        Some("18"),
        Some("30"),
        Some("64"),
        Some("65"),
        Some("200"),
    ];
    let incomes = [
        None,
        Some("0"),
        Some("1000"),
        Some("1001"),
        Some("4999999"),
        Some("5000000"),
    ];
    for age in ages {
        for income in incomes {
            for flags in 0u8..4 {
                let mut m = BTreeMap::new();
                if let Some(a) = age {
                    m.insert("age".to_string(), a.to_string());
                }
                if let Some(i) = income {
                    m.insert("income".to_string(), i.to_string());
                }
                for (bit, key) in ["intent", "infringement"].iter().enumerate() {
                    if flags & (1 << bit) != 0 {
                        m.insert((*key).to_string(), "true".to_string());
                    }
                }
                m.insert("causation".to_string(), "true".to_string());
                m.insert("damages_exist".to_string(), (flags != 3).to_string());
                if flags == 2 {
                    m.insert("licence".to_string(), "yes".to_string());
                }
                out.push(m);
            }
        }
    }
    out
}

#[test]
fn printed_formulas_agree_with_the_exact_evaluator() -> Result<(), String> {
    let mut compared = 0;
    for statute in statutes_for_faithfulness() {
        let ob = obligation(&statute).map_err(|e| e.to_string())?;
        for target in [Target::Acl2, Target::Coq] {
            let (vars, domain, applies) = texts(target, &ob).map_err(|e| e.to_string())?;
            let domain = parse(&domain)?;
            let applies = parse(&applies)?;
            for case in cases() {
                let ctx = AttributeBasedContext::new(case.into_iter().collect());
                let Ok(assignment) = from_context(&ob.spec, &ctx) else {
                    continue;
                };
                let evaluation = eval(&ob.spec, &assignment).map_err(|e| e.to_string())?;
                let mut env = BTreeMap::new();
                for (name, fact) in &vars {
                    let v = match assignment.get(*fact) {
                        Some(Value::Bool(b)) => V::B(b),
                        Some(Value::Int(i)) => V::I(i.get()),
                        _ => return Err("unexpected value".to_string()),
                    };
                    env.insert(name.clone(), v);
                }
                assert_eq!(
                    ev(&applies, &env)?,
                    V::B(evaluation.formula(ob.applies) == Some(true)),
                    "{target:?} {} {env:?}",
                    statute.id
                );
                assert_eq!(ev(&domain, &env)?, V::B(evaluation.domain_holds()));
                compared += 1;
            }
        }
    }
    assert!(compared > 500, "only {compared} comparisons");
    Ok(())
}

// ---------------------------------------------------------------------
// Generation.

#[test]
fn coq_text_has_no_literal_braces_and_states_the_condition() -> Result<(), VerifierError> {
    let statute = create_test_statute();
    let generator = CoqProofGenerator::new(auto()).with_case(adult());
    let proof = generator.try_generate_proof(&statute)?;
    assert_eq!(proof.system, ProofSystem::Coq);
    assert!(!proof.content.contains("{}"), "{}", proof.content);
    assert!(!proof.content.contains("True := trivial"));
    let module = module_name("TEST-001");
    assert!(
        proof
            .content
            .contains(&format!("Theorem {module}_consistent : exists"))
    );
    // The age condition is in the definitions (as `age <= 17` negated, the
    // canonical form of `age >= 18`).
    assert!(proof.content.contains("17"), "{}", proof.content);
    // The witness from the supplied case: age 40.
    assert!(proof.content.contains("exists"), "{}", proof.content);
    assert!(proof.content.contains("40"), "{}", proof.content);
    assert!(proof.content.trim_end().ends_with("Qed."));
    // The title cannot close the comment.
    assert!(!proof.content.contains("*) (* Fake"));
    assert_eq!(proof.metadata.statute_id, "TEST-001");
    assert_eq!(proof.metadata.property, "consistency");
    Ok(())
}

#[test]
fn without_auto_generate_or_witness_the_proof_is_unfinished() -> Result<(), VerifierError> {
    let statute = create_test_statute();
    let no_auto = CoqProofGenerator::new(FormalMethodsConfig::default()).with_case(adult());
    assert!(
        no_auto
            .try_generate_proof(&statute)?
            .content
            .contains("Admitted.")
    );
    // A case in which the statute does not apply is no witness.
    let child = BTreeMap::from([("age".to_string(), "10".to_string())]);
    let no_witness = CoqProofGenerator::new(auto()).with_case(child);
    #[cfg(not(feature = "smt-solver"))]
    assert!(
        no_witness
            .try_generate_proof(&statute)?
            .content
            .contains("Admitted.")
    );
    #[cfg(feature = "smt-solver")]
    let _ = no_witness;
    let isabelle = IsabelleHOLProofGenerator::new(FormalMethodsConfig::default());
    assert!(
        isabelle
            .try_generate_proof(&statute)?
            .content
            .contains("  sorry\n")
    );
    Ok(())
}

#[test]
fn witnesses_are_replayed_through_the_evaluator() -> Result<(), VerifierError> {
    let statute = article_709();
    let ob = obligation(&statute)?;
    let mut not_liable = tort_case();
    not_liable.insert("damages_exist".to_string(), "false".to_string());
    #[cfg(not(feature = "smt-solver"))]
    assert!(find_witness(&statute, &ob, std::slice::from_ref(&not_liable))?.is_none());
    assert!(find_witness(&statute, &ob, &[not_liable, tort_case()])?.is_some());
    Ok(())
}

#[test]
fn every_external_target_names_its_module_and_theorem() -> Result<(), VerifierError> {
    let statute = article_709();
    let module = module_name(&statute.id);
    assert!(module.starts_with("statute_minpo_709_"));
    assert_ne!(module_name("TEST-001"), module_name("TEST_001"));
    let isabelle = IsabelleHOLProofGenerator::new(auto())
        .with_case(tort_case())
        .try_generate_proof(&statute)?;
    assert!(isabelle.content.starts_with(&format!("theory {module}\n")));
    assert!(isabelle.content.contains("apply (rule exI[where x = "));
    assert!(isabelle.theorem_statement.starts_with("\"EX (v0::"));
    let acl2 = ACL2ModelGenerator::new(auto())
        .with_case(tort_case())
        .try_generate_proof(&statute)?;
    assert!(!acl2.content.contains("{}"));
    assert!(acl2.content.contains("(defun-sk statute-minpo-709-"));
    assert!(acl2.content.contains("-consistent-p-suff"));
    let pvs = PVSSpecificationGenerator::new(auto())
        .with_case(tort_case())
        .try_generate_proof(&statute)?;
    assert!(pvs.content.starts_with(&format!("{module}: THEORY\n")));
    assert!(pvs.content.trim_end().ends_with(&format!("END {module}")));
    assert!(!pvs.content.contains("IMPLIES TRUE"));
    assert!(pvs.content.contains("(inst + "));
    Ok(())
}

// ---------------------------------------------------------------------
// Validation through stub provers.

#[cfg(unix)]
mod stubs {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    /// A shell script under the temp dir acting as a prover.
    pub(super) struct Script(pub(super) PathBuf);

    impl Script {
        pub(super) fn new(body: &str) -> Result<Self, VerifierError> {
            let path = std::env::temp_dir().join(format!(
                "legalis-verifier-fm-stub-{}.sh",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            Ok(Self(path))
        }

        pub(super) fn command(&self, prover: &str, extension: &str) -> ProverCommand {
            ProverCommand::new(prover, &self.0, extension)
        }
    }

    impl Drop for Script {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A Coq stand-in: answers `Print Assumptions` with "Closed" only when
    /// the file it is given has the command and no `Admitted`.
    pub(super) fn honest_coq() -> Result<Script, VerifierError> {
        Script::new(
            "f=\"$1\"; grep -q 'Admitted' \"$f\" && { echo 'Axioms: statute' ; exit 0; }; \
             grep -q '^Print Assumptions ' \"$f\" && echo 'Closed under the global context'; exit 0",
        )
    }

    #[test]
    fn coq_accepts_only_a_closed_proof_of_this_statute() -> Result<(), VerifierError> {
        let statute = create_test_statute();
        let stub = honest_coq()?;
        let generator = CoqProofGenerator::new(auto())
            .with_case(adult())
            .with_prover(stub.command("coq", "v"));
        let proof = generator.try_generate_proof(&statute)?;
        let accepted = generator.validate_proof_for(&statute, &proof)?;
        assert!(accepted.valid, "{accepted:?}");

        // An admitted proof of the right statement: refused before running.
        let mut admitted = proof.clone();
        admitted.content = admitted.content.replace(
            &admitted.content[admitted.content.find("Proof.").unwrap_or(0)..],
            "Proof.\nAdmitted.\n",
        );
        let v = generator.validate_proof_for(&statute, &admitted)?;
        assert!(!v.valid);
        assert!(v.errors[0].contains("Admitted"), "{v:?}");

        // `admit` inside a Qed proof: refused.
        let mut admit = proof.clone();
        admit.content = admit.content.replace("vm_compute.", "admit.");
        assert!(!generator.validate_proof_for(&statute, &admit)?.valid);

        // A proof of a trivial statement with the same statute id: refused.
        let mut trivial = proof.clone();
        trivial.content = "Theorem t : True.\nProof.\n  exact I.\nQed.\n".to_string();
        trivial.theorem_statement = "True".to_string();
        let v = generator.validate_proof_for(&statute, &trivial)?;
        assert!(!v.valid);
        assert!(v.errors[0].contains("does not state"), "{v:?}");

        // The proof of another statute: refused.
        let other = Statute::new("OTHER", "Other", Effect::new(EffectType::Grant, "x"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
        let v = generator.validate_proof_for(&other, &proof)?;
        assert!(!v.valid);

        // A prover that exits 0 without saying "closed": refused.
        let silent = Script::new("exit 0")?;
        let v = CoqProofGenerator::new(auto())
            .with_prover(silent.command("coq", "v"))
            .validate_proof_for(&statute, &proof)?;
        assert!(!v.valid);
        assert!(
            v.errors.iter().any(|e| e.contains("Print Assumptions")),
            "{v:?}"
        );

        // A prover that says "closed" but fails: refused.
        let failing = Script::new("echo 'Closed under the global context'; exit 1")?;
        let v = CoqProofGenerator::new(auto())
            .with_prover(failing.command("coq", "v"))
            .validate_proof_for(&statute, &proof)?;
        assert!(!v.valid);
        Ok(())
    }

    #[test]
    fn isabelle_needs_the_oracle_check_and_refuses_sorry() -> Result<(), VerifierError> {
        let statute = article_709();
        let module = module_name(&statute.id);
        // Checks the file name and theory header, then answers the ML block
        // with the marker (as Isabelle would for an oracle-free theorem).
        let stub = Script::new(&format!(
            "f=\"$1\"; [ \"$(basename \"$f\")\" = '{module}.thy' ] || exit 7; \
             head -n 1 \"$f\" | grep -q '^theory {module}$' || exit 8; \
             grep -q 'Thm_Deps.all_oracles' \"$f\" && echo 'LEGALIS-CLOSED {module}_consistent'; exit 0"
        ))?;
        let generator = IsabelleHOLProofGenerator::new(auto())
            .with_case(tort_case())
            .with_prover(stub.command("isabelle", "thy"));
        let proof = generator.try_generate_proof(&statute)?;
        let v = generator.validate_proof_for(&statute, &proof)?;
        assert!(v.valid, "{v:?}");
        let mut sorry = proof.clone();
        sorry.content = sorry.content.replace("  apply simp\n  done\n", "  sorry\n");
        let v = generator.validate_proof_for(&statute, &sorry)?;
        assert!(!v.valid);
        assert!(v.errors[0].contains("sorry"), "{v:?}");
        let mut marker = proof.clone();
        marker.content = marker.content.replace(
            "  done\n",
            "  done\nML_val \\<open>writeln \"x\"\\<close>\n",
        );
        assert!(!generator.validate_proof_for(&statute, &marker)?.valid);
        Ok(())
    }

    #[test]
    fn acl2_refuses_skip_proofs_and_failed_events() -> Result<(), VerifierError> {
        let statute = article_709();
        let name = super::super::targets::acl2_name(&module_name(&statute.id)).to_ascii_uppercase();
        let ok = Script::new(&format!(
            "echo 'Q.E.D.'; echo 'Summary'; echo 'Form:  ( DEFTHM {name}-CONSISTENT ...)'; exit 0"
        ))?;
        let generator = ACL2ModelGenerator::new(auto())
            .with_case(tort_case())
            .with_prover(ok.command("acl2", "lisp"));
        let proof = generator.try_generate_proof(&statute)?;
        assert!(generator.validate_proof_for(&statute, &proof)?.valid);
        let mut skipped = proof.clone();
        skipped.content = skipped
            .content
            .replace(":hints", ":hints nil) (skip-proofs (defthm x t)");
        assert!(!generator.validate_proof_for(&statute, &skipped)?.valid);
        let mut byed = proof.clone();
        byed.content = byed.content.replace(":use", ":by nil :use");
        assert!(!generator.validate_proof_for(&statute, &byed)?.valid);
        let failed = Script::new(&format!(
            "echo 'Form:  ( DEFTHM {name}-CONSISTENT ...)'; echo '******** FAILED ********'; exit 0"
        ))?;
        let v = ACL2ModelGenerator::new(auto())
            .with_prover(failed.command("acl2", "lisp"))
            .validate_proof_for(&statute, &proof)?;
        assert!(!v.valid, "{v:?}");
        Ok(())
    }

    #[test]
    fn pvs_needs_proved_complete_for_the_theorem() -> Result<(), VerifierError> {
        let statute = article_709();
        let module = module_name(&statute.id);
        let ok = Script::new(&format!(
            "f=\"$1\"; tail -n 1 \"$f\" | grep -q '^END {module}$' || exit 9; \
             echo '{module}_consistent ......proved - complete   [shostak](0.02 s)'; exit 0"
        ))?;
        let generator = PVSSpecificationGenerator::new(auto())
            .with_case(tort_case())
            .with_prover(ok.command("pvs", "pvs"));
        let proof = generator.try_generate_proof(&statute)?;
        assert!(generator.validate_proof_for(&statute, &proof)?.valid);
        let untried = Script::new(&format!("echo '{module}_consistent ......untried'; exit 0"))?;
        let v = PVSSpecificationGenerator::new(auto())
            .with_prover(untried.command("pvs", "pvs"))
            .validate_proof_for(&statute, &proof)?;
        assert!(!v.valid);
        let mut extra = proof.clone();
        extra.content = extra.content.replace(
            &format!("END {module}"),
            &format!("  ax: AXIOM FALSE\nEND {module}"),
        );
        assert!(!generator.validate_proof_for(&statute, &extra)?.valid);
        Ok(())
    }

    #[test]
    fn missing_program_and_missing_command_are_typed() -> Result<(), VerifierError> {
        let statute = create_test_statute();
        let generator = CoqProofGenerator::new(auto()).with_case(adult());
        let proof = generator.try_generate_proof(&statute)?;
        assert!(matches!(
            generator.validate_proof_for(&statute, &proof),
            Err(VerifierError::NotConfigured { .. })
        ));
        let missing =
            std::env::temp_dir().join(format!("legalis-no-coqc-{}", uuid::Uuid::new_v4().simple()));
        let v = generator
            .clone()
            .with_prover(ProverCommand::new("coq", missing, "v"))
            .validate_proof_for(&statute, &proof);
        assert!(
            matches!(v, Err(VerifierError::ProverNotInstalled { .. })),
            "{v:?}"
        );
        Ok(())
    }

    #[test]
    fn formal_methods_verifier_fails_closed_and_passes_on_a_checked_proof()
    -> Result<(), VerifierError> {
        let statute = create_test_statute();
        // Default: nothing configured, so nothing is proved and the result
        // fails with "not checked".
        let result = FormalMethodsVerifier::new(FormalMethodsConfig::default())
            .verify_with_formal_methods(std::slice::from_ref(&statute), VerificationResult::pass());
        assert!(!result.passed);
        assert!(result.errors.iter().all(crate::checks::is_unchecked));
        assert_eq!(result.errors.len(), 2);

        let stub = honest_coq()?;
        let config = FormalMethodsConfig {
            enabled_systems: vec![ProofSystem::Coq],
            ..auto()
        };
        let verifier = FormalMethodsVerifier::new(config.clone())
            .with_case(adult())
            .with_prover(ProofSystem::Coq, stub.command("coq", "v"));
        let result = verifier
            .verify_with_formal_methods(std::slice::from_ref(&statute), VerificationResult::pass());
        assert!(result.passed, "{result:?}");
        assert!(result.suggestions[0].contains("proved with Coq"));

        // A prover that rejects: undecided, and the result fails.
        let rejecting = Script::new("echo 'Error: nope' >&2; exit 1")?;
        let result = FormalMethodsVerifier::new(config)
            .with_case(adult())
            .with_prover(ProofSystem::Coq, rejecting.command("coq", "v"))
            .verify_with_formal_methods(std::slice::from_ref(&statute), VerificationResult::pass());
        assert!(!result.passed);
        assert!(
            result.errors[0]
                .to_string()
                .contains("undecided: formal-proofs")
        );
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Lean 4.

#[test]
#[allow(deprecated)]
fn validate_proof_without_a_statute_is_never_valid() -> Result<(), VerifierError> {
    let statute = create_test_statute();
    let generator = CoqProofGenerator::new(auto()).with_case(adult());
    let proof = generator.try_generate_proof(&statute)?;
    assert!(!generator.validate_proof(&proof).valid);
    let lean = Lean4ProofGenerator::new(auto());
    assert!(!lean.validate_proof(&proof).valid);
    Ok(())
}

#[cfg(not(feature = "lean"))]
#[test]
fn lean_without_the_feature_is_unsupported() {
    let statute = article_709();
    let lean = Lean4ProofGenerator::new(auto()).with_case(tort_case());
    assert!(matches!(
        lean.try_generate_proof(&statute),
        Err(VerifierError::Unsupported { .. })
    ));
}

#[cfg(feature = "lean")]
mod lean_kernel {
    use super::*;

    #[test]
    fn article_709_kernel_checks_and_tampering_is_refused() -> Result<(), VerifierError> {
        let statute = article_709();
        let lean = Lean4ProofGenerator::new(auto()).with_case(tort_case());
        let proof = lean.try_generate_proof(&statute)?;
        assert_eq!(proof.system, ProofSystem::Lean4);
        assert!(proof.content.contains("theorem"));
        assert!(!proof.content.contains("sorry"));
        assert!(!proof.content.contains("True := by"));
        assert!(proof.content.contains(CERTIFICATE_MARKER));
        let v = lean.validate_proof_for(&statute, &proof)?;
        assert!(v.valid, "{v:?}");

        // The same proof for another statute: refused.
        let other = Statute::new(
            "minpo-710",
            "Other",
            Effect::new(EffectType::Obligation, "x"),
        )
        .with_precondition(yes("article_709_liable"));
        assert!(!lean.validate_proof_for(&other, &proof)?.valid);

        // A changed statute (one more element): refused.
        let changed = article_709().with_precondition(yes("unlawful"));
        assert!(!lean.validate_proof_for(&changed, &proof)?.valid);

        // Lean text that differs from the checked text: refused.
        let mut edited = proof.clone();
        edited.content = edited.content.replacen("theorem", "theorem  ", 1);
        assert!(!lean.validate_proof_for(&statute, &edited)?.valid);

        // A file without its certificate: refused.
        let mut bare = proof.clone();
        if let Some(cut) = bare.content.find(CERTIFICATE_MARKER) {
            bare.content.truncate(cut);
        }
        assert!(!lean.validate_proof_for(&statute, &bare)?.valid);
        Ok(())
    }

    #[test]
    fn lean_without_a_witness_is_not_configured() {
        let statute = article_709();
        let lean = Lean4ProofGenerator::new(auto());
        #[cfg(not(feature = "smt-solver"))]
        assert!(matches!(
            lean.try_generate_proof(&statute),
            Err(VerifierError::NotConfigured { .. })
        ));
        let off = Lean4ProofGenerator::new(FormalMethodsConfig::default()).with_case(tort_case());
        assert!(matches!(
            off.try_generate_proof(&statute),
            Err(VerifierError::NotConfigured { .. })
        ));
        let _ = lean;
    }
}

// ---------------------------------------------------------------------
// 0.1.6 behaviour kept.

#[test]
fn test_formal_methods_verifier_generates_for_enabled_systems() {
    let config = FormalMethodsConfig {
        enabled_systems: vec![ProofSystem::Coq, ProofSystem::IsabelleHOL, ProofSystem::PVS],
        ..Default::default()
    };
    let verifier = FormalMethodsVerifier::new(config);
    let proofs = verifier.generate_all_proofs(&create_test_statute());
    assert_eq!(proofs.len(), 3);
    assert!(proofs.contains_key(&ProofSystem::Coq));
    assert!(proofs.contains_key(&ProofSystem::IsabelleHOL));
    assert!(proofs.contains_key(&ProofSystem::PVS));
}

#[test]
fn test_proof_system_serialization() -> Result<(), serde_json::Error> {
    let system = ProofSystem::Coq;
    let serialized = serde_json::to_string(&system)?;
    let deserialized: ProofSystem = serde_json::from_str(&serialized)?;
    assert_eq!(system, deserialized);
    Ok(())
}
