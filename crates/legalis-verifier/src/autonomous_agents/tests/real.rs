//! Tests of the real agent: CEGAR, goal trees, meta-verification and the
//! learning loop. Every expected value is derived by hand in the comments.

use super::{create_test_statute, fixed_clock};
use crate::StatuteVerifier;
use crate::autonomous_agents::cegar::{CegarVerdict, run_cegar};
use crate::autonomous_agents::goals::NOT_DECIDED_MARKER;
use crate::autonomous_agents::meta::{BruteForce, brute_force_can_apply, meta_verify};
use crate::autonomous_agents::{
    AgentConfig, AutonomousAgent, GoalStatus, StrategyType, VerificationGoal, VerificationHistory,
};
use crate::checks::logic::{Decision, can_apply};
use legalis_core::applicability::assess;
use legalis_core::sim_rng::SimRng;
use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException,
};
use proptest::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

fn age(op: ComparisonOp, v: u32) -> Condition {
    Condition::age(op, v)
}

fn has(key: &str) -> Condition {
    Condition::HasAttribute {
        key: key.to_string(),
    }
}

fn and(a: Condition, b: Condition) -> Condition {
    Condition::And(Box::new(a), Box::new(b))
}

fn or(a: Condition, b: Condition) -> Condition {
    Condition::Or(Box::new(a), Box::new(b))
}

fn grant(id: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Grant, "benefit"))
}

fn dead() -> Statute {
    grant("dead").with_precondition(and(
        age(ComparisonOp::GreaterOrEqual, 65),
        age(ComparisonOp::LessThan, 18),
    ))
}

fn pattern() -> Condition {
    Condition::Pattern {
        attribute: "name".to_string(),
        pattern: "^a.*z$".to_string(),
        negated: false,
    }
}

// ---------------------------------------------------------------- CEGAR

/// Atoms a = age >= 65, b = age < 18, c = has k. The first abstract model
/// sets a = b = true (Or's left side), which is spurious (no age is both);
/// its core {a, b} becomes the lemma not (a and b). The next model is
/// a, not b, c - real. One refinement.
#[test]
fn spurious_counterexample_is_eliminated_after_one_refinement() {
    let statute = grant("s").with_precondition(or(
        and(
            age(ComparisonOp::GreaterOrEqual, 65),
            age(ComparisonOp::LessThan, 18),
        ),
        has("k"),
    ));
    let run = run_cegar(&statute, 10);
    assert!(
        matches!(run.verdict, CegarVerdict::CanApply { .. }),
        "{run:?}"
    );
    assert_eq!(run.refinements(), 1);
    assert_eq!(run.atoms.len(), 3);
    assert_eq!(run.cores[0].len(), 2, "the core is {{a, b}}");
    let state = run.to_state(10);
    assert_eq!(state.iterations, 1);
    assert_eq!(state.counterexamples.len(), 1);
    assert!(state.current_abstraction.is_complete);
    assert!(
        state
            .current_abstraction
            .predicates
            .iter()
            .any(|p| p.starts_with("lemma: not (") && p.contains("65") && p.contains("18")),
        "{:?}",
        state.current_abstraction.predicates
    );
    assert!(
        !state
            .current_abstraction
            .predicates
            .iter()
            .any(|p| p.starts_with("pred_") || p.starts_with("guard_"))
    );
    // Two of the three atoms are tracked by the lemma.
    assert!((state.current_abstraction.precision - 2.0 / 3.0).abs() < 1e-12);
}

#[test]
fn a_dead_statute_is_refuted_after_one_refinement() {
    let run = run_cegar(&dead(), 10);
    assert_eq!(run.verdict, CegarVerdict::CannotApply);
    assert_eq!(run.refinements(), 1);
    assert!(can_apply(&dead()).is_no());
}

/// a = age >= 18, b = age >= 0 (exception). Formula a and not b; the model
/// {a, not b} is spurious with the one-literal core {not b} (no age is
/// below 0); after it no model is left.
#[test]
fn an_exception_that_always_holds_makes_the_statute_dead() {
    let statute = grant("x")
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 18))
        .with_exception(StatuteException::new(
            "e",
            "always",
            age(ComparisonOp::GreaterOrEqual, 0),
        ));
    let run = run_cegar(&statute, 10);
    assert_eq!(run.verdict, CegarVerdict::CannotApply, "{run:?}");
    assert_eq!(run.refinements(), 1);
    assert_eq!(run.cores[0].len(), 1);
    assert!(!run.cores[0][0].positive);
}

#[test]
fn an_exhausted_budget_and_undecidable_atoms_are_undecided() {
    assert!(matches!(
        run_cegar(&dead(), 0).verdict,
        CegarVerdict::Undecided { .. }
    ));
    let statute = grant("p").with_precondition(and(pattern(), Condition::Not(Box::new(pattern()))));
    let run = run_cegar(&statute, 10);
    // The abstraction sees a and not a with one atom: no model, so CEGAR
    // decides this one exactly although the decider cannot decide Pattern.
    assert_eq!(run.verdict, CegarVerdict::CannotApply);
    let statute = grant("q").with_precondition(pattern());
    assert!(matches!(
        run_cegar(&statute, 10).verdict,
        CegarVerdict::Undecided { .. }
    ));
}

#[test]
fn deep_conditions_are_undecided_without_overflow() {
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut c = has("k");
            for _ in 0..5_000 {
                c = Condition::Not(Box::new(c));
            }
            let statute = grant("deep").with_precondition(c);
            let verdict = run_cegar(&statute, 10).verdict;
            for p in statute.preconditions {
                p.drop_deep();
            }
            verdict
        });
    let verdict = handle
        .map_err(|e| e.to_string())
        .and_then(|h| h.join().map_err(|_| "panicked".to_string()));
    assert!(
        matches!(verdict, Ok(CegarVerdict::Undecided { .. })),
        "{verdict:?}"
    );
}

/// Conditions over age, income and two attributes.
fn condition_strategy() -> impl Strategy<Value = Condition> {
    let ops = prop_oneof![
        Just(ComparisonOp::Equal),
        Just(ComparisonOp::NotEqual),
        Just(ComparisonOp::LessThan),
        Just(ComparisonOp::LessOrEqual),
        Just(ComparisonOp::GreaterThan),
        Just(ComparisonOp::GreaterOrEqual),
    ];
    let leaf = prop_oneof![
        (ops.clone(), 0u32..40).prop_map(|(op, v)| Condition::age(op, v)),
        (ops, 0u64..5).prop_map(|(op, v)| Condition::Income {
            operator: op,
            value: v
        }),
        prop_oneof![Just("k"), Just("m")].prop_map(has),
    ];
    leaf.prop_recursive(4, 16, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| and(a, b)),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| or(a, b)),
            inner.prop_map(|a| Condition::Not(Box::new(a))),
        ]
    })
}

/// The independent oracle: legalis-core's `assess` on every age 0..=41,
/// income 0..=5 and both attributes present or absent (every constant of
/// the generated conditions lies inside these ranges).
fn applies_somewhere(statute: &Statute) -> bool {
    for a in 0u32..=41 {
        for i in 0u64..=5 {
            for k in [false, true] {
                for m in [false, true] {
                    let mut attrs = HashMap::from([
                        ("age".to_string(), a.to_string()),
                        ("income".to_string(), i.to_string()),
                    ]);
                    if k {
                        attrs.insert("k".to_string(), "1".to_string());
                    }
                    if m {
                        attrs.insert("m".to_string(), "1".to_string());
                    }
                    if assess(statute, &AttributeBasedContext::new(attrs)).applies() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, rng_seed: proptest::test_runner::RngSeed::Fixed(5), ..ProptestConfig::default() })]

    #[test]
    fn cegar_agrees_with_assess(pre in condition_strategy(), exc in proptest::option::of(condition_strategy())) {
        let mut statute = grant("p").with_precondition(pre);
        if let Some(e) = exc {
            statute = statute.with_exception(StatuteException::new("e", "e", e));
        }
        let expected = applies_somewhere(&statute);
        match run_cegar(&statute, 64).verdict {
            CegarVerdict::CanApply { .. } => prop_assert!(expected),
            CegarVerdict::CannotApply => prop_assert!(!expected),
            other => prop_assert!(false, "undecided: {other:?}"),
        }
        // Brute force over the generated domains is complete here and must
        // agree as well.
        let mut rng = SimRng::seed_from_u64(1);
        match brute_force_can_apply(&statute, &mut rng) {
            BruteForce::Applies { .. } => prop_assert!(expected),
            BruteForce::NoneFound { complete, .. } => {
                prop_assert!(complete);
                prop_assert!(!expected);
            }
            other => prop_assert!(false, "not compared: {other:?}"),
        }
    }
}

// ---------------------------------------------------------------- goals

#[test]
fn a_satisfiable_statute_proves_every_goal() {
    let statute = grant("ok").with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    let goal = VerificationGoal::for_statute(&statute, &StatuteVerifier::new(), 2);
    assert_eq!(goal.status, GoalStatus::Proven, "{goal:#?}");
    assert_eq!(goal.subgoals.len(), 4);
    assert!(goal.all_subgoals_proven());
    let can_apply_goal = &goal.subgoals[0];
    assert_eq!(can_apply_goal.subgoals.len(), 1);
    assert_eq!(can_apply_goal.subgoals[0].status, GoalStatus::Proven);
    assert_eq!(
        can_apply_goal.subgoals[0].parent_id.as_deref(),
        Some(can_apply_goal.id.as_str())
    );
}

/// Each of age >= 65 and age < 18 can hold, yet not both: the necessary
/// per-precondition goals are proven while the statute cannot apply.
#[test]
fn per_condition_goals_never_prove_their_parent() {
    let statute = grant("d")
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 65))
        .with_precondition(age(ComparisonOp::LessThan, 18));
    let goal = VerificationGoal::for_statute(&statute, &StatuteVerifier::new(), 2);
    assert_eq!(goal.status, GoalStatus::Failed);
    let can = &goal.subgoals[0];
    assert_eq!(can.status, GoalStatus::Failed);
    assert!(can.subgoals.iter().all(|g| g.status == GoalStatus::Proven));
}

#[test]
fn an_undecided_check_is_never_proven() {
    let statute = grant("u").with_precondition(pattern());
    let goal = VerificationGoal::for_statute(&statute, &StatuteVerifier::new(), 2);
    assert_eq!(goal.status, GoalStatus::Failed);
    assert!(goal.description.contains(NOT_DECIDED_MARKER), "{goal:#?}");
    assert!(goal.subgoals[0].description.contains(NOT_DECIDED_MARKER));
    let shallow = VerificationGoal::for_statute(&statute, &StatuteVerifier::new(), 0);
    assert_eq!(shallow.status, GoalStatus::Failed);
    assert!(shallow.subgoals.is_empty());
}

// ---------------------------------------------------------------- meta

#[test]
fn a_wrong_verdict_is_found_as_an_inconsistency() {
    let statutes = vec![grant("ok").with_precondition(age(ComparisonOp::GreaterOrEqual, 18))];
    let liar = |_: &Statute| Decision::No { evidence: None };
    let cegar = vec![run_cegar(&statutes[0], 10)];
    let (meta, evidence) =
        meta_verify(&statutes, &liar, &cegar, &[], &mut SimRng::seed_from_u64(3));
    assert!(!meta.is_sound);
    // Brute force and CEGAR both disagree with the liar.
    assert_eq!(evidence.comparisons, 2);
    assert_eq!(evidence.agreements, 0);
    assert_eq!(meta.confidence, 0.0);
    assert_eq!(meta.inconsistencies.len(), 2, "{:?}", meta.inconsistencies);

    // A "can apply" for a dead statute contradicts the complete brute force.
    let dead = vec![dead()];
    let yes = |_: &Statute| Decision::Yes { evidence: None };
    let (meta, _) = meta_verify(&dead, &yes, &[], &[], &mut SimRng::seed_from_u64(3));
    assert!(!meta.is_sound);
}

#[test]
fn the_exact_decider_passes_meta_verification() {
    let statutes = vec![
        grant("ok").with_precondition(age(ComparisonOp::GreaterOrEqual, 18)),
        dead(),
    ];
    let cegar: Vec<_> = statutes.iter().map(|s| run_cegar(s, 10)).collect();
    let (meta, evidence) = meta_verify(
        &statutes,
        &can_apply,
        &cegar,
        &[],
        &mut SimRng::seed_from_u64(3),
    );
    assert!(meta.is_sound);
    assert!(meta.is_complete);
    assert_eq!(evidence.comparisons, 4);
    assert_eq!(meta.confidence, 1.0);
    assert!(meta.inconsistencies.is_empty());
}

#[test]
fn reference_cycles_and_uncovered_statutes_are_reported() {
    let refers = |id: &str, target: &str| {
        grant(id).with_precondition(Condition::Custom {
            description: format!("statute:{target}"),
        })
    };
    let statutes = vec![refers("A", "B"), refers("B", "A")];
    let (meta, evidence) = meta_verify(
        &statutes,
        &can_apply,
        &[],
        &[],
        &mut SimRng::seed_from_u64(3),
    );
    assert!(
        meta.inconsistencies
            .iter()
            .any(|p| p.contains("without cycles (found:")),
        "{:?}",
        meta.inconsistencies
    );
    // Custom atoms are outside brute force: nothing compared, not complete.
    assert!(!meta.is_complete);
    assert_eq!(evidence.not_compared.len(), 2);
}

#[test]
fn brute_force_is_exact_on_its_fragment() {
    let mut rng = SimRng::seed_from_u64(9);
    assert_eq!(
        brute_force_can_apply(&dead(), &mut rng),
        BruteForce::NoneFound {
            complete: true,
            // ages {0, 17, 18, 19, 64, 65, 66}
            evaluated: 7,
        }
    );
    match brute_force_can_apply(
        &grant("a").with_precondition(age(ComparisonOp::GreaterThan, 64)),
        &mut rng,
    ) {
        BruteForce::Applies { context } => {
            assert_eq!(context.get("age").map(String::as_str), Some("65"));
        }
        other => panic!("{other:?}"),
    }
}

// ---------------------------------------------------------------- learning

/// Grant x and Revoke x (with an appeal, so due process holds) apply
/// together: the corpus contradicts.
fn contradictory() -> Vec<Statute> {
    let mut revoke = Statute::new("r", "r", Effect::new(EffectType::Revoke, "benefit"));
    revoke
        .effect
        .parameters
        .insert("appeal".to_string(), "court".to_string());
    vec![grant("g"), revoke]
}

#[test]
fn a_contradictory_corpus_is_not_a_success() {
    let mut agent = AutonomousAgent::with_seed(AgentConfig::default(), 4).with_clock(fixed_clock());
    let run = agent.run(&contradictory());
    assert!(!run.result.success);
    assert!(!agent.verify_with_learning(&contradictory()).success);
    assert!(!StatuteVerifier::new().verify(&contradictory()).passed);
}

#[test]
fn success_is_the_verifiers_outcome_under_every_strategy() {
    let passing = vec![create_test_statute("a", 1), create_test_statute("b", 2)];
    for corpus in [passing, contradictory(), vec![dead()]] {
        let expected = StatuteVerifier::new().verify(&corpus).passed;
        let mut agent =
            AutonomousAgent::with_seed(AgentConfig::default(), 5).with_clock(fixed_clock());
        let mut seen = Vec::new();
        for _ in 0..4 {
            let run = agent.run(&corpus);
            assert_eq!(run.result.success, expected, "{:?}", run.strategy_type);
            seen.push(run.strategy_type);
        }
        // UCB1 tries every strategy once, in order.
        assert_eq!(
            seen,
            vec![
                StrategyType::DepthFirst,
                StrategyType::BreadthFirst,
                StrategyType::HeuristicGuided,
                StrategyType::ReinforcementLearning
            ]
        );
    }
}

/// Two passing statutes and the contradiction unit: 4 units. Strategies
/// that put the statutes first find the failure at unit 4 (reward
/// 1 - 3/4 = 0.25); breadth-first runs the corpus units first and finds it
/// at unit 2 (reward 0.75). After one run each, UCB1 scores
/// r + sqrt(2 ln 4) = r + 1.6651: breadth-first wins. Then breadth-first
/// has 0.75 + sqrt(2 ln 5 / 2) = 2.0186 against 0.25 + sqrt(2 ln 5) =
/// 2.0441 for the others: depth-first (the first of them) is next.
#[test]
fn ucb1_learns_which_order_finds_the_failure_first() {
    let mut agent = AutonomousAgent::with_seed(AgentConfig::default(), 6).with_clock(fixed_clock());
    let corpus = contradictory();
    let rewards: Vec<f64> = (0..4).map(|_| agent.run(&corpus).reward).collect();
    assert_eq!(rewards, vec![0.25, 0.75, 0.25, 0.25]);
    assert_eq!(
        agent.best_strategy().strategy_type,
        StrategyType::BreadthFirst
    );
    let fifth = agent.run(&corpus);
    assert_eq!(fifth.strategy_type, StrategyType::BreadthFirst);
    assert_eq!(fifth.units_run, 2);
    assert_eq!(agent.run(&corpus).strategy_type, StrategyType::DepthFirst);
}

#[test]
fn heuristics_are_trained_on_real_outcomes() {
    let mut no_procedure = Statute::new("rv", "rv", Effect::new(EffectType::Revoke, "licence"));
    no_procedure.jurisdiction = None;
    let corpus = vec![no_procedure];
    let mut agent = AutonomousAgent::with_seed(AgentConfig::default(), 8).with_clock(fixed_clock());
    let before = agent.run(&corpus);
    assert!(!before.result.success, "revocation without procedure fails");
    let after = agent.run(&corpus);
    let (b, a) = (
        before.result.heuristic_predictions[0][0],
        after.result.heuristic_predictions[0][0],
    );
    assert!(a < b, "trained towards -1: {b} -> {a}");
}

#[test]
fn the_agent_reports_real_cegar_goals_and_meta() {
    let mut agent = AutonomousAgent::with_seed(AgentConfig::default(), 9).with_clock(fixed_clock());
    let run = agent.run(&[dead()]);
    assert_eq!(run.result.iterations, 1);
    assert_eq!(run.result.goals_failed, 1);
    assert!(run.result.meta_verification.is_sound);
    assert!(run.result.meta_verification.is_complete);
    // A lying decider is caught inside the agent too.
    let liar: crate::autonomous_agents::ApplicabilityDecider =
        Arc::new(|_: &Statute| Decision::Yes { evidence: None });
    let mut agent = AutonomousAgent::with_seed(AgentConfig::default(), 9)
        .with_clock(fixed_clock())
        .with_decider(liar);
    assert!(!agent.run(&[dead()]).result.meta_verification.is_sound);
}

/// Meta-verification that compared nothing (disabled, or an empty corpus)
/// claims nothing.
#[test]
fn meta_verification_without_comparisons_is_not_sound() {
    let config = AgentConfig {
        enable_meta_verification: false,
        ..AgentConfig::default()
    };
    let mut agent = AutonomousAgent::with_seed(config, 3).with_clock(fixed_clock());
    let meta = agent.run(&[dead()]).result.meta_verification;
    assert!(!meta.is_sound && !meta.is_complete);
    assert_eq!(meta.confidence, 0.0);
    assert!(meta.properties_checked.is_empty());
    let mut agent = AutonomousAgent::with_seed(AgentConfig::default(), 3).with_clock(fixed_clock());
    let meta = agent.run(&[]).result.meta_verification;
    assert!(!meta.is_sound && !meta.is_complete);
}

#[test]
fn history_timestamps_come_from_the_clock() {
    let clock = fixed_clock();
    let mut history = VerificationHistory::default();
    history.record_at("s".to_string(), true, 5, &*clock);
    clock.advance(chrono::Duration::milliseconds(1500));
    history.record_at("s".to_string(), false, 5, &*clock);
    let stamps: Vec<u64> = history.strategy_log.iter().map(|p| p.timestamp).collect();
    assert_eq!(stamps, vec![1_767_225_600_000, 1_767_225_601_500]);

    let mut agent = AutonomousAgent::with_seed(AgentConfig::default(), 1).with_clock(clock);
    agent.run(&[]);
    assert_eq!(agent.history().strategy_log[0].timestamp, 1_767_225_601_500);
}

#[test]
fn the_agent_keeps_its_auto_traits() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<AutonomousAgent>();
}
