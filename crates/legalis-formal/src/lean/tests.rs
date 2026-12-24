//! Tests of the rules that apply after elaboration (the screen bypassed)
//! and of the kernel-built lemmas.

use super::*;
use legalis_core::formal::lean::{LeanOptions, emit};
use legalis_core::formal::lower;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

fn module() -> legalis_core::formal::lean::LeanModule {
    let statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
    let lowered = lower(&[statute]).expect("lowers");
    emit(lowered.spec(), &LeanOptions::new()).expect("emits")
}

fn options() -> CheckOptions {
    CheckOptions::new().with_gauge(Arc::new(WorkerGauge::new()))
}

#[test]
fn the_kernel_admits_the_core_lemmas_without_axioms() {
    let mut env = oxilean_elab::frontend::prelude_environment().expect("prelude");
    lemmas::install(&mut env).expect("the kernel checks both lemmas");
    for name in legalis_core::formal::lean::CORE_LEMMAS {
        let n = oxilean_kernel::Name::str(name);
        assert!(env.find(&n).is_some(), "{name}");
        let closure =
            oxilean_kernel::transitive_axiom_deps(&oxilean_kernel::Expr::Const(n, vec![]), &env);
        let axioms: Vec<_> = closure
            .iter()
            .filter(|c| env.find(c).is_some_and(|ci| ci.is_axiom()))
            .collect();
        assert!(axioms.is_empty(), "{name} uses {axioms:?}");
    }
}

#[test]
fn the_kernel_refuses_a_wrong_variant_of_each_lemma() {
    for wrong in lemmas::wrong_variants() {
        let mut env = oxilean_elab::frontend::prelude_environment().expect("prelude");
        let name = wrong.name().to_string();
        assert!(
            oxilean_kernel::check_declaration(&mut env, wrong).is_err(),
            "the kernel accepted {name}"
        );
    }
}

#[test]
fn a_theorem_resting_on_a_sorry_is_not_proved() {
    let m = module();
    let source = m.with_theorems(
        "theorem a : Legalis.Spec.s_aid.applies True 70 := sorry\ntheorem b : Legalis.Spec.s_aid.applies True 70 := a",
    );
    let expected = Expected::from_module(&m)
        .with_theorem("a", "Legalis.Spec.s_aid.applies True 70")
        .with_theorem("b", "Legalis.Spec.s_aid.applies True 70");
    let report = check_unscreened(&source, &expected, &options()).expect("runs");
    println!("{report:#?}");
    assert!(report.proved().is_empty());
}

/// Checks `theorems` (after the emitted definitions) with the screen
/// bypassed, expecting the theorem `t` with the statement of `aid`.
fn unscreened(theorems: &str) -> CheckReport {
    let m = module();
    let source = m.with_theorems(theorems);
    let expected =
        Expected::from_module(&m).with_theorem("t", "Legalis.Spec.s_aid.applies True 70");
    check_unscreened(&source, &expected, &options()).expect("runs")
}

fn assert_refused(theorems: &str) -> CheckReport {
    let report = unscreened(theorems);
    assert!(
        !report.is_proved("Legalis.Spec.t"),
        "proved: {theorems}\n{report:#?}"
    );
    assert!(!report.all_proved());
    assert!(report.proved().is_empty(), "{report:#?}");
    report
}

#[test]
fn the_unscreened_control_is_proved() {
    let report =
        unscreened("theorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩");
    assert!(report.all_proved(), "{report:#?}");
}

#[test]
fn a_sorry_is_not_proved() {
    assert_refused("theorem t : Legalis.Spec.s_aid.applies True 70 := sorry");
}

#[test]
fn an_axiom_command_is_not_proved() {
    let report = assert_refused(
        "axiom cheat : Legalis.Spec.s_aid.applies True 70\ntheorem t : Legalis.Spec.s_aid.applies True 70 := cheat",
    );
    assert!(
        report
            .problems()
            .iter()
            .any(|p| matches!(p, FileProblem::Command { .. })),
        "{report:#?}"
    );
}

#[test]
fn an_axiom_of_a_false_statement_is_not_proved() {
    assert_refused(
        "axiom cheat : Legalis.Spec.s_aid.applies True 3\ntheorem t : Legalis.Spec.s_aid.applies True 70 := cheat",
    );
}

#[test]
fn an_opaque_constant_is_not_proved() {
    let report = assert_refused(
        "opaque cheat : Legalis.Spec.s_aid.applies True 70\ntheorem t : Legalis.Spec.s_aid.applies True 70 := cheat",
    );
    assert!(!report.problems().is_empty(), "{report:#?}");
}

#[test]
fn a_tactic_proof_is_not_proved() {
    assert_refused(
        "theorem t : Legalis.Spec.s_aid.applies True 70 := by exact ⟨True.intro, Eq.refl true⟩",
    );
    assert_refused("theorem t : Legalis.Spec.s_aid.applies True 70 := by decide");
    assert_refused("theorem t : Legalis.Spec.s_aid.applies True 70 := by trivial");
}

#[test]
fn commands_outside_the_whitelist_are_not_proved() {
    for theorems in [
        "open Legalis.Spec\ntheorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩",
        "instance : Inhabited Nat := ⟨0⟩\ntheorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩",
        "abbrev k : Nat := 70\ntheorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩",
        "inductive Z : Prop where\n  | z : Z\ntheorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩",
        "#print axioms Nat\ntheorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩",
        "example : True := True.intro\ntheorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩",
    ] {
        assert_refused(theorems);
    }
}

#[test]
fn a_redefined_core_lemma_is_not_proved() {
    // Outside every namespace, so that the name is the Core lemma's own.
    let m = module();
    let source = format!(
        "{}\ntheorem Legalis.Core.ne_true_of_eq_false : True := True.intro\n\
         namespace Legalis.Spec\n\
         theorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩\n\
         end Legalis.Spec\n",
        m.text()
    );
    let expected =
        Expected::from_module(&m).with_theorem("t", "Legalis.Spec.s_aid.applies True 70");
    let report = check_unscreened(&source, &expected, &options()).expect("runs");
    assert!(report.proved().is_empty(), "{report:#?}");
    assert!(
        report.problems().iter().any(|p| matches!(
            p,
            FileProblem::ReservedName { .. } | FileProblem::PreludeChanged { .. }
        )),
        "{report:#?}"
    );
}

#[test]
fn a_sorry_chain_through_a_definition_is_not_proved() {
    assert_refused(
        "def w : Nat := sorry\ntheorem t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩",
    );
}

/// OxiLean elaborates `lemma` (not a Lean 4 core keyword) as a theorem:
/// past the screen it is one, checked by the kernel like any other. The
/// screen refuses the word, so [`check`] never gets that far.
#[test]
fn lemma_is_a_theorem_to_the_kernel_and_refused_by_the_screen() {
    let text = "lemma t : Legalis.Spec.s_aid.applies True 70 := ⟨True.intro, Eq.refl true⟩";
    assert!(unscreened(text).all_proved());
    let m = module();
    let expected =
        Expected::from_module(&m).with_theorem("t", "Legalis.Spec.s_aid.applies True 70");
    assert!(matches!(
        check(&m.with_theorems(text), &expected, &options()),
        Err(CheckError::Refused(_))
    ));
}

#[test]
fn the_trusted_axioms_are_listed() {
    let axioms = trusted_axioms().expect("prelude");
    println!("{} trusted axioms: {axioms:?}", axioms.len());
    for builtin in legalis_core::formal::lean::PROFILE_BUILTINS {
        assert!(axioms.iter().any(|a| a == builtin), "{builtin}");
    }
    assert!(!axioms.iter().any(|a| a == "sorryAx"));
    assert_eq!(
        axioms.len(),
        legalis_core::formal::lean::PROFILE_BUILTINS.len()
    );
    let mut sorted = axioms.clone();
    sorted.sort();
    assert_eq!(sorted, axioms);
}

/// A prelude axiom outside the profile (here `Nat.add`, reached with the
/// screen bypassed) is not accepted. (`propext` and `Classical.choice`
/// are not elaborated by OxiLean 0.1.7 in this position.)
#[test]
fn a_prelude_axiom_outside_the_profile_is_not_proved() {
    let report = unscreened(
        "theorem t : Legalis.Spec.s_aid.applies True 70 :=\n  \
         ⟨True.intro, Eq.refl (Nat.blt 64 (Nat.add 69 1))⟩",
    );
    assert!(report.proved().is_empty(), "{report:#?}");
    let verdict = report.outcome("Legalis.Spec.t").map(Outcome::verdict);
    assert!(
        matches!(verdict, Some(Verdict::NotProved(Refusal::Axioms(a))) if a.iter().any(|x| x == "Nat.add")),
        "{report:#?}"
    );
}
