#![cfg(feature = "lean")]
//! The positive side: the emitted definitions of a numeric statute (with an
//! amendment) and of Civil Code article 709 (with article 720 as its
//! exception) check, with hand-written theorems of each obligation kind:
//! the statute can apply, it can fail to apply, each element is necessary,
//! the exception defeats the rule, the amendment differs, and the reading
//! is equivalent to its parts. The same sources also compile with Lean 4
//! (`#[ignore]`d test; set `LEGALIS_LEAN` to the lean binary).

use std::sync::Arc;

use legalis_core::formal::lean::{LeanModule, LeanOptions, emit, lean4_file};
use legalis_core::formal::lower;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};
use legalis_formal::lean::{
    CheckOptions, CheckReport, Expected, Refusal, Verdict, WorkerGauge, check,
};

/// One obligation: a theorem name, its statement and its proof.
struct Obligation {
    name: &'static str,
    statement: String,
    proof: String,
}

fn ob(name: &'static str, statement: &str, proof: &str) -> Obligation {
    Obligation {
        name,
        statement: statement.to_string(),
        proof: proof.to_string(),
    }
}

fn source_and_expected(module: &LeanModule, obligations: &[Obligation]) -> (String, Expected) {
    let mut theorems = String::new();
    let mut expected = Expected::from_module(module);
    for o in obligations {
        theorems.push_str(&format!(
            "theorem {} : {} :=\n  {}\n\n",
            o.name, o.statement, o.proof
        ));
        expected = expected.with_theorem(o.name, &o.statement);
    }
    (module.with_theorems(&theorems), expected)
}

fn options() -> CheckOptions {
    CheckOptions::new().with_gauge(Arc::new(WorkerGauge::new()))
}

fn assert_all_proved(report: &CheckReport, obligations: &[Obligation], namespace: &str) {
    for o in obligations {
        let name = format!("{namespace}.{}", o.name);
        let outcome = report.outcome(&name).expect("an outcome per theorem");
        assert_eq!(outcome.verdict(), &Verdict::Proved, "{name}: {report:#?}");
        assert!(!outcome.axioms().iter().any(|a| a == "sorryAx"), "{name}");
    }
    assert!(report.all_proved(), "{report:#?}");
    assert!(report.problems().is_empty());
}

// ---------------------------------------------------------------------
// A numeric statute and its amendment.

fn benefit(id: &str, title: &str, age: u32) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "benefit"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, age))
        .with_precondition(Condition::has_attribute("resident"))
        .with_exception(StatuteException::new(
            "high-income",
            "所得が5,000,000を超える",
            Condition::income(ComparisonOp::GreaterThan, 5_000_000),
        ))
}

fn benefit_module() -> LeanModule {
    let statutes = [
        benefit("benefit", "受給資格（基本規則）", 18),
        benefit("benefit-v2", "受給資格（改正後: 18歳 → 20歳）", 20),
    ];
    let lowered = lower(&statutes).expect("lowers");
    emit(lowered.spec(), &LeanOptions::new()).expect("emits")
}

/// Binders of both statutes, in order: age known, age, resident, income
/// known, income.
fn benefit_obligations() -> Vec<Obligation> {
    let b = "Legalis.Spec.s_benefit";
    let v2 = "Legalis.Spec.s_benefit_u2d_v2";
    let ex = "∃ a : Prop, ∃ n : Nat, ∃ r : Prop, ∃ k : Prop, ∃ i : Nat,";
    let args = "a n r k i";
    vec![
        ob(
            "benefit_not_dead",
            &format!("{ex} {b}.domain {args} ∧ {b}.applies {args}"),
            "⟨True, 30, True, True, 1000000, ⟨Or.inl True.intro, Or.inl True.intro⟩, \
             ⟨True.intro, Eq.refl true, True.intro, True.intro, Eq.refl false⟩⟩",
        ),
        ob(
            "benefit_not_vacuous",
            &format!("{ex} {b}.fails {args}"),
            "⟨True, 17, True, True, 0, Or.inl ⟨True.intro, Eq.refl false⟩⟩",
        ),
        ob(
            "benefit_necessary_age",
            &format!(
                "{ex} {b}.pre0_fails {args} ∧ {b}.pre1_holds {args} ∧ {b}.exc0_fails {args} ∧ \
                 {b}.fails {args} ∧ ¬ {b}.applies {args}"
            ),
            "⟨True, 17, True, True, 0, ⟨True.intro, Eq.refl false⟩, True.intro, \
             ⟨True.intro, Eq.refl false⟩, Or.inl ⟨True.intro, Eq.refl false⟩, \
             fun h => Legalis.Core.ne_true_of_eq_false (Nat.blt 17 17) (Eq.refl false) h.2.1⟩",
        ),
        ob(
            "benefit_necessary_resident",
            &format!(
                "{ex} {b}.pre0_holds {args} ∧ {b}.pre1_fails {args} ∧ {b}.exc0_fails {args} ∧ \
                 {b}.fails {args}"
            ),
            "⟨True, 30, False, True, 0, ⟨True.intro, Eq.refl true⟩, fun h => h, \
             ⟨True.intro, Eq.refl false⟩, Or.inr (Or.inl (fun h => h))⟩",
        ),
        ob(
            "benefit_exception_defeats",
            &format!(
                "{ex} {b}.pre0_holds {args} ∧ {b}.pre1_holds {args} ∧ {b}.exc0_holds {args} ∧ \
                 {b}.fails {args}"
            ),
            "⟨True, 30, True, True, 6000000, ⟨True.intro, Eq.refl true⟩, True.intro, \
             ⟨True.intro, Eq.refl true⟩, \
             Or.inr (Or.inr ⟨True.intro, Eq.refl true, True.intro, True.intro, Eq.refl true⟩)⟩",
        ),
        ob(
            "benefit_amendment_differs",
            &format!("{ex} {b}.applies {args} ∧ {v2}.fails {args}"),
            "⟨True, 18, True, True, 0, \
             ⟨True.intro, Eq.refl true, True.intro, True.intro, Eq.refl false⟩, \
             Or.inr (Or.inl ⟨True.intro, Eq.refl false⟩)⟩",
        ),
        ob(
            "benefit_equivalent_to_its_parts",
            &format!(
                "∀ (a : Prop) (n : Nat) (r : Prop) (k : Prop) (i : Nat), {b}.applies {args} ↔ \
                 ({b}.pre0_holds {args} ∧ {b}.pre1_holds {args} ∧ {b}.exc0_fails {args})"
            ),
            "fun a n r k i => ⟨fun h => ⟨⟨h.1, h.2.1⟩, h.2.2.1, ⟨h.2.2.2.1, h.2.2.2.2⟩⟩, \
             fun h => ⟨h.1.1, h.1.2, h.2.1, h.2.2.1, h.2.2.2⟩⟩",
        ),
        // The same claim with every fact instantiated, no quantifier.
        ob(
            "benefit_applies_at_70",
            &format!("{b}.applies True 70 True True 0"),
            "⟨True.intro, Eq.refl true, True.intro, True.intro, Eq.refl false⟩",
        ),
    ]
}

#[test]
fn the_numeric_statute_and_its_amendment_check() {
    let module = benefit_module();
    let obligations = benefit_obligations();
    let (source, expected) = source_and_expected(&module, &obligations);
    let report = check(&source, &expected, &options()).expect("runs");
    assert_all_proved(&report, &obligations, "Legalis.Spec");
    // The numeric atoms rest on the builtin comparison of the prelude.
    let not_dead = report
        .outcome("Legalis.Spec.benefit_not_dead")
        .expect("outcome");
    assert!(not_dead.axioms().iter().any(|a| a == "Nat.blt"));
}

#[test]
fn a_wrong_witness_is_not_proved_and_nothing_else_counts() {
    let module = benefit_module();
    let mut obligations = benefit_obligations();
    // 17 is not old enough.
    obligations[0].proof =
        "⟨True, 17, True, True, 1000000, ⟨Or.inl True.intro, Or.inl True.intro⟩, \
                            ⟨True.intro, Eq.refl true, True.intro, True.intro, Eq.refl false⟩⟩"
            .to_string();
    let (source, expected) = source_and_expected(&module, &obligations);
    let report = check(&source, &expected, &options()).expect("runs");
    let tampered = report
        .outcome("Legalis.Spec.benefit_not_dead")
        .expect("outcome");
    assert!(
        matches!(tampered.verdict(), Verdict::NotProved(Refusal::Status(_))),
        "{tampered:?}"
    );
    assert!(report.proved().is_empty(), "{report:#?}");
    assert!(!report.all_proved());
    let other = report
        .outcome("Legalis.Spec.benefit_not_vacuous")
        .expect("outcome");
    assert!(matches!(
        other.verdict(),
        Verdict::NotProved(Refusal::Incomplete(_))
    ));
}

// ---------------------------------------------------------------------
// Civil Code article 709, with article 720 (self-defence) as exception.
// Built here as in `jurisdictions/jp/src/minpo.rs`.

fn minpo_709() -> Statute {
    let yes = |k: &str| Condition::attribute_equals(k, "true");
    Statute::new(
        "minpo-709",
        "民法第709条 不法行為による損害賠償 / Article 709: Tort Liability",
        Effect::new(
            EffectType::Obligation,
            "損害賠償責任 (Liability for Damages)",
        )
        .with_parameter("subject", "加害者 (tortfeasor)")
        .with_parameter("beneficiary", "被害者 (victim)"),
    )
    .with_jurisdiction("JP")
    .with_version(1)
    // 故意又は過失 (intent or negligence)
    .with_precondition(Condition::Or(
        Box::new(yes("intent")),
        Box::new(yes("negligence")),
    ))
    // 権利又は法律上保護される利益の侵害 (infringement)
    .with_precondition(yes("infringement"))
    // 因果関係 (causation)
    .with_precondition(yes("causation"))
    // 損害の発生 (damages)
    .with_precondition(yes("damages_exist"))
    .with_exception(StatuteException::new(
        "minpo-720",
        "民法第720条 正当防衛 (self-defence)",
        yes("self_defense"),
    ))
}

fn minpo_module() -> LeanModule {
    let lowered = lower(&[minpo_709()]).expect("lowers");
    emit(
        lowered.spec(),
        &LeanOptions::new()
            .with_namespace("Legalis.JP.Minpo")
            .expect("namespace"),
    )
    .expect("emits")
}

/// Binders, in order (symbol codes, 1 = "true"): causation, damages,
/// infringement, intent, negligence, self-defence.
fn minpo_obligations() -> Vec<Obligation> {
    let m = "Legalis.JP.Minpo.s_minpo_u2d_709";
    let ex = "∃ c : Nat, ∃ d : Nat, ∃ i : Nat, ∃ t : Nat, ∃ n : Nat, ∃ s : Nat,";
    let args = "c d i t n s";
    let others = |skip: usize| {
        (0..4)
            .filter(|k| *k != skip)
            .map(|k| format!("{m}.pre{k}_holds {args}"))
            .collect::<Vec<_>>()
            .join(" ∧ ")
    };
    let necessary = |k: usize| {
        format!(
            "{ex} {m}.pre{k}_fails {args} ∧ {} ∧ {m}.exc0_fails {args} ∧ {m}.fails {args}",
            others(k)
        )
    };
    vec![
        ob(
            "art709_not_dead",
            &format!("{ex} {m}.domain {args} ∧ {m}.applies {args}"),
            "⟨1, 1, 1, 1, 0, 0, True.intro, \
             ⟨Or.inl (Eq.refl true), Eq.refl true, Eq.refl true, Eq.refl true, Eq.refl false⟩⟩",
        ),
        ob(
            "art709_not_vacuous",
            &format!("{ex} {m}.fails {args}"),
            "⟨0, 0, 0, 0, 0, 0, Or.inl ⟨Eq.refl false, Eq.refl false⟩⟩",
        ),
        ob(
            "art709_necessary_fault",
            &format!("{} ∧ ¬ {m}.applies {args}", necessary(0)),
            "⟨1, 1, 1, 0, 0, 0, ⟨Eq.refl false, Eq.refl false⟩, Eq.refl true, Eq.refl true, \
             Eq.refl true, Eq.refl false, Or.inl ⟨Eq.refl false, Eq.refl false⟩, \
             fun h => Or.elim h.1 \
               (fun x => Legalis.Core.ne_true_of_eq_false (Nat.beq 0 1) (Eq.refl false) x) \
               (fun y => Legalis.Core.ne_true_of_eq_false (Nat.beq 0 1) (Eq.refl false) y.2)⟩",
        ),
        ob(
            "art709_necessary_infringement",
            &necessary(1),
            "⟨1, 1, 0, 1, 0, 0, Eq.refl false, Or.inl (Eq.refl true), Eq.refl true, \
             Eq.refl true, Eq.refl false, Or.inr (Or.inl (Eq.refl false))⟩",
        ),
        ob(
            "art709_necessary_causation",
            &necessary(2),
            "⟨0, 1, 1, 1, 0, 0, Eq.refl false, Or.inl (Eq.refl true), Eq.refl true, \
             Eq.refl true, Eq.refl false, Or.inr (Or.inr (Or.inl (Eq.refl false)))⟩",
        ),
        ob(
            "art709_necessary_damages",
            &necessary(3),
            "⟨1, 0, 1, 1, 0, 0, Eq.refl false, Or.inl (Eq.refl true), Eq.refl true, \
             Eq.refl true, Eq.refl false, Or.inr (Or.inr (Or.inr (Or.inl (Eq.refl false))))⟩",
        ),
        ob(
            "art720_defeats_art709",
            &format!(
                "{ex} {} ∧ {m}.pre0_holds {args} ∧ {m}.exc0_holds {args} ∧ {m}.fails {args}",
                others(0)
            ),
            "⟨1, 1, 1, 1, 0, 1, Eq.refl true, Eq.refl true, Eq.refl true, Or.inl (Eq.refl true), \
             Eq.refl true, Or.inr (Or.inr (Or.inr (Or.inr \
               ⟨Or.inl (Eq.refl true), Eq.refl true, Eq.refl true, Eq.refl true, Eq.refl true⟩)))⟩",
        ),
        ob(
            "art709_equivalent_to_its_parts",
            &format!(
                "∀ (c : Nat) (d : Nat) (i : Nat) (t : Nat) (n : Nat) (s : Nat), {m}.applies {args} ↔ \
                 ({m}.pre0_holds {args} ∧ {m}.pre1_holds {args} ∧ {m}.pre2_holds {args} ∧ \
                 {m}.pre3_holds {args} ∧ {m}.exc0_fails {args})"
            ),
            "fun c d i t n s => ⟨fun h => ⟨h.1, h.2.1, h.2.2.1, h.2.2.2.1, h.2.2.2.2⟩, \
             fun h => ⟨h.1, h.2.1, h.2.2.1, h.2.2.2.1, h.2.2.2.2⟩⟩",
        ),
    ]
}

#[test]
fn article_709_with_article_720_checks() {
    let module = minpo_module();
    // Its title and the exception are in the doc comments, in Japanese.
    assert!(module.text().contains("民法第709条"));
    assert!(module.text().contains("民法第720条 正当防衛"));
    let obligations = minpo_obligations();
    let (source, expected) = source_and_expected(&module, &obligations);
    let report = check(&source, &expected, &options()).expect("runs");
    assert_all_proved(&report, &obligations, "Legalis.JP.Minpo");
}

#[test]
fn article_709_with_a_tampered_witness_is_not_proved() {
    let module = minpo_module();
    let mut obligations = minpo_obligations();
    // Without intent or negligence the statute does not apply.
    obligations[0].proof = "⟨1, 1, 1, 0, 0, 0, True.intro, \
         ⟨Or.inl (Eq.refl true), Eq.refl true, Eq.refl true, Eq.refl true, Eq.refl false⟩⟩"
        .to_string();
    let (source, expected) = source_and_expected(&module, &obligations);
    let report = check(&source, &expected, &options()).expect("runs");
    assert!(report.proved().is_empty(), "{report:#?}");
    assert!(matches!(
        report
            .outcome("Legalis.JP.Minpo.art709_not_dead")
            .map(|o| o.verdict()),
        Some(Verdict::NotProved(Refusal::Status(_)))
    ));
}

// ---------------------------------------------------------------------
// Lean 4.

fn run_lean(name: &str, text: &str) -> Option<(bool, String)> {
    let lean = std::env::var_os("LEGALIS_LEAN")?;
    let dir = std::env::temp_dir().join(format!("legalis-formal-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temporary directory");
    let path = dir.join(format!("{name}.lean"));
    std::fs::write(&path, text).expect("write");
    let out = std::process::Command::new(lean)
        .arg(&path)
        .current_dir(&dir)
        .output()
        .expect("lean runs");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Some((out.status.success() && !output.contains("error"), output))
}

#[test]
#[ignore = "needs a Lean 4 toolchain: set LEGALIS_LEAN to the path of the lean binary"]
fn the_same_sources_compile_with_lean_4() {
    for (name, module, obligations) in [
        ("benefit", benefit_module(), benefit_obligations()),
        ("minpo709", minpo_module(), minpo_obligations()),
    ] {
        let (source, _) = source_and_expected(&module, &obligations);
        let Some((ok, output)) = run_lean(name, &lean4_file(&source)) else {
            eprintln!("LEGALIS_LEAN is not set; skipped");
            return;
        };
        assert!(ok, "{name}: Lean 4 refused:\n{output}");
        eprintln!("{name}: Lean 4 accepts all {} theorems", obligations.len());
    }
    // A wrong witness is refused by Lean 4 as well.
    let module = benefit_module();
    let mut obligations = benefit_obligations();
    obligations.truncate(1);
    obligations[0].proof =
        "⟨True, 17, True, True, 1000000, ⟨Or.inl True.intro, Or.inl True.intro⟩, \
                            ⟨True.intro, Eq.refl true, True.intro, True.intro, Eq.refl false⟩⟩"
            .to_string();
    let (source, _) = source_and_expected(&module, &obligations);
    if let Some((ok, output)) = run_lean("tampered", &lean4_file(&source)) {
        assert!(!ok, "Lean 4 accepted a wrong witness:\n{output}");
    }
}
