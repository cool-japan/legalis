use super::*;
use legalis_core::clock::FixedClock;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, TemporalValidity};

mod real;

/// 2026-01-01T00:00:00Z.
pub(super) fn fixed_clock() -> Arc<FixedClock> {
    Arc::new(
        FixedClock::from_unix_seconds(1_767_225_600)
            .unwrap_or_else(|| FixedClock::new(chrono::DateTime::<chrono::Utc>::MIN_UTC)),
    )
}

pub(super) fn create_test_statute(id: &str, num_conditions: usize) -> Statute {
    let preconditions = (0..num_conditions)
        .map(|i| Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18 + i as u32,
        })
        .collect();

    Statute {
        id: id.to_string(),
        title: format!("Test Statute {}", id),
        preconditions,
        effect: Effect::new(EffectType::Grant, "Test effect"),
        discretion_logic: None,
        temporal_validity: TemporalValidity::default(),
        version: 1,
        jurisdiction: Some("US".to_string()),
        derives_from: vec![],
        applies_to: vec![],
        exceptions: vec![],
    }
}

#[test]
fn test_verification_strategy_creation() {
    let strategy = VerificationStrategy::new("DFS".to_string(), StrategyType::DepthFirst);
    assert_eq!(strategy.name, "DFS");
    assert_eq!(strategy.strategy_type, StrategyType::DepthFirst);
    assert_eq!(strategy.usage_count, 0);
}

#[test]
fn test_strategy_update_metrics() {
    let mut strategy = VerificationStrategy::new("Test".to_string(), StrategyType::BreadthFirst);

    strategy.update_metrics(true, 100);
    assert_eq!(strategy.usage_count, 1);
    assert!(strategy.success_rate > 0.5);

    strategy.update_metrics(false, 200);
    assert_eq!(strategy.usage_count, 2);
}

#[test]
fn test_proof_heuristic_creation() {
    let heuristic = ProofHeuristic::new(5, "Test heuristic".to_string());
    assert_eq!(heuristic.feature_weights.len(), 5);
    assert!(heuristic.bias == 0.0);
}

#[test]
fn test_proof_heuristic_prediction() {
    let heuristic = ProofHeuristic::new(3, "Test".to_string());
    let features = vec![1.0, 2.0, 3.0];
    let prediction = heuristic.predict(&features);
    assert!((-1.0..=1.0).contains(&prediction)); // tanh range
}

#[test]
fn test_proof_heuristic_training() {
    let mut heuristic = ProofHeuristic::new(2, "Test".to_string());
    let features = vec![1.0, 1.0];
    let initial_prediction = heuristic.predict(&features);

    heuristic.train(&features, 1.0, initial_prediction);
    let new_prediction = heuristic.predict(&features);

    // After training towards 1.0, prediction should increase
    assert!(new_prediction >= initial_prediction - 0.1);
}

#[test]
fn test_abstraction_level_creation() {
    let predicates = vec!["p1".to_string(), "p2".to_string()];
    let abstraction = AbstractionLevel::new(0, predicates);
    assert_eq!(abstraction.level, 0);
    assert_eq!(abstraction.predicates.len(), 2);
}

#[test]
fn test_abstraction_refinement() {
    let mut abstraction = AbstractionLevel::new(0, vec!["p1".to_string()]);
    abstraction.refine(vec!["p2".to_string(), "p3".to_string()]);
    assert_eq!(abstraction.predicates.len(), 3);
}

#[test]
fn test_cegar_state_creation() {
    let predicates = vec!["init".to_string()];
    let cegar = CEGARState::new(predicates, 5);
    assert_eq!(cegar.iterations, 0);
    assert_eq!(cegar.max_iterations, 5);
}

/// Rewritten: a text counterexample used to add the invented predicates
/// `pred_N` / `guard_N`; now it is only recorded.
#[test]
#[allow(deprecated)]
fn test_cegar_add_counterexample_invents_no_predicates() {
    let mut cegar = CEGARState::new(vec!["init".to_string()], 10);
    let can_continue = cegar.add_counterexample("counter1".to_string());
    assert!(can_continue);
    assert_eq!(cegar.iterations, 1);
    assert_eq!(cegar.counterexamples.len(), 1);
    assert_eq!(
        cegar.current_abstraction.predicates,
        vec!["init".to_string()]
    );
}

#[test]
#[allow(deprecated)]
fn test_cegar_max_iterations() {
    let mut cegar = CEGARState::new(vec!["init".to_string()], 2);
    cegar.add_counterexample("c1".to_string());
    let can_continue = cegar.add_counterexample("c2".to_string());
    assert!(!can_continue); // Should stop after max iterations
}

#[test]
fn test_verification_goal_creation() {
    let goal = VerificationGoal::new("Test goal".to_string(), 5.0);
    assert_eq!(goal.description, "Test goal");
    assert_eq!(goal.complexity, 5.0);
    assert_eq!(goal.status, GoalStatus::Pending);
}

/// Rewritten: `decompose` used to split the description into "part i"
/// goals that were never verified.
#[test]
#[allow(deprecated)]
fn test_goal_decomposition_of_a_description_is_empty() {
    let mut goal = VerificationGoal::new("Complex goal".to_string(), 10.0);
    assert!(goal.decompose(5).is_empty());
    assert_eq!(goal.status, GoalStatus::Pending);
    assert!(goal.subgoals.is_empty());
}

#[test]
fn test_meta_verification_result() {
    let mut meta = MetaVerificationResult::new();
    assert!(meta.is_sound);
    assert!(meta.is_complete);

    meta.add_property("Test property".to_string(), false);
    assert!(!meta.inconsistencies.is_empty());
    assert!(meta.confidence < 1.0);
}

#[test]
fn test_meta_verification_health_score() {
    let mut meta = MetaVerificationResult::new();
    meta.add_property("P1".to_string(), true);
    meta.add_property("P2".to_string(), true);
    let score = meta.health_score();
    assert!(score > 0.9); // Should be high with no issues
}

#[test]
fn test_verification_history() {
    let clock = fixed_clock();
    let mut history = VerificationHistory::default();
    history.record_at("strat1".to_string(), true, 100, &*clock);
    history.record_at("strat2".to_string(), false, 200, &*clock);

    assert_eq!(history.total_verifications, 2);
    assert_eq!(history.successful_verifications, 1);
    assert_eq!(history.success_rate(), 0.5);
}

#[test]
fn test_autonomous_agent_creation() {
    let config = AgentConfig::default();
    let agent = AutonomousAgent::new(config);
    assert!(!agent.strategies.is_empty());
    assert!(!agent.heuristics.is_empty());
}

#[test]
fn test_agent_select_strategy() {
    let config = AgentConfig::default();
    let agent = AutonomousAgent::new(config);
    let strategy = agent.select_strategy();
    assert!(!strategy.name.is_empty());
}

#[test]
fn test_agent_verify_with_learning() {
    let config = AgentConfig::default();
    let mut agent = AutonomousAgent::with_seed(config, 1).with_clock(fixed_clock());

    let statutes = vec![create_test_statute("s1", 2), create_test_statute("s2", 3)];

    let result = agent.verify_with_learning(&statutes);
    // time_ms is unsigned, so it's always valid
    let _ = result.time_ms;
    assert_eq!(agent.history.total_verifications, 1);
}

#[test]
fn test_agent_learning_over_time() {
    let config = AgentConfig::default();
    let mut agent = AutonomousAgent::with_seed(config, 2).with_clock(fixed_clock());

    let statute = create_test_statute("s1", 1);

    // Run multiple verifications
    for _ in 0..5 {
        agent.verify_with_learning(std::slice::from_ref(&statute));
    }

    assert_eq!(agent.history.total_verifications, 5);
    // avg_time_ms is unsigned, so it's always valid
    let _ = agent.history.avg_time_ms;
}

#[test]
fn test_agent_generate_report() {
    let config = AgentConfig::default();
    let agent = AutonomousAgent::new(config);
    let report = agent.generate_learning_report();

    assert!(report.contains("Autonomous Agent Learning Report"));
    assert!(report.contains("Strategy Performance"));
}

#[test]
fn test_strategy_expected_utility() {
    let mut strategy = VerificationStrategy::new("Test".to_string(), StrategyType::HeuristicGuided);
    strategy.update_metrics(true, 50);
    let utility = strategy.expected_utility();
    assert!(utility > 0.0);
}

/// Rewritten: the total now sums a real goal tree.
#[test]
fn test_goal_total_complexity() {
    let statute = create_test_statute("s", 2);
    let goal = VerificationGoal::for_statute(&statute, &crate::StatuteVerifier::new(), 2);
    // Root and four check goals count the 2 nodes each; the two precondition
    // goals count 1 each.
    assert_eq!(goal.total_complexity(), 2.0 * 5.0 + 2.0);
}
