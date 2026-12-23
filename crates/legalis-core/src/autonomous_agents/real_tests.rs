//! Tests of the real behaviour of the agents (0.1.7). Expected values are
//! computed by hand or with python3, never with the code under test.

use super::*;
use crate::clock::FixedClock;
use crate::sim_rng::SimRng;
use crate::{BasicEntity, ComparisonOp, Condition, Effect, EffectType, LegalEntity};

fn clock() -> FixedClock {
    FixedClock::from_unix_seconds(1_700_000_000).expect("valid instant")
}

fn entity(pairs: &[(&str, &str)]) -> BasicEntity {
    let mut e = BasicEntity::new();
    for (k, v) in pairs {
        e.set_attribute(k, v.to_string());
    }
    e
}

// ---------------------------------------------------------------- compliance

fn alcohol_prohibition() -> Statute {
    Statute::new(
        "alcohol-minors",
        "No alcohol purchase under 20",
        Effect::new(EffectType::Prohibition, "purchase alcohol"),
    )
    .with_precondition(Condition::age(ComparisonOp::LessThan, 20))
    .with_precondition(Condition::has_attribute("purchasing_alcohol"))
}

fn tax_obligation() -> Statute {
    Statute::new(
        "tax-return",
        "Tax return",
        Effect::new(EffectType::Obligation, "file a tax return"),
    )
    .with_precondition(Condition::income(ComparisonOp::GreaterThan, 20_000))
}

#[test]
fn monitor_reports_applicable_prohibition() {
    let mut agent = ComplianceMonitorAgent::new("m".into());
    let minor = entity(&[("age", "17"), ("purchasing_alcohol", "yes")]);
    let found = agent.monitor_with_clock(&minor, &[alcohol_prohibition()], &clock());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].statute_id(), "alcohol-minors");
    assert_eq!(found[0].kind(), ViolationKind::ProhibitionApplies);
    assert_eq!(found[0].severity(), ViolationSeverity::High);
    assert_eq!(found[0].detected_at(), 1_700_000_000_000);
    assert_eq!(agent.violation_count(), 1);

    let adult = entity(&[("age", "25"), ("purchasing_alcohol", "yes")]);
    assert!(agent.monitor(&adult, &[alcohol_prohibition()]).is_empty());
}

#[test]
fn monitor_reports_unmet_obligation_and_respects_met_record() {
    let mut agent = ComplianceMonitorAgent::new("m".into());
    let earner = entity(&[("income", "50000")]);
    let found = agent.monitor_with_clock(&earner, &[tax_obligation()], &clock());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind(), ViolationKind::ObligationUnmet);
    assert_eq!(found[0].severity(), ViolationSeverity::Medium);

    let filed = entity(&[
        ("income", "50000"),
        (&obligation_met_attribute("tax-return"), "true"),
    ]);
    assert!(
        agent
            .monitor_with_clock(&filed, &[tax_obligation()], &clock())
            .is_empty()
    );
    let low = entity(&[("income", "1000")]);
    assert!(
        agent
            .monitor_with_clock(&low, &[tax_obligation()], &clock())
            .is_empty()
    );
}

#[test]
fn monitor_reports_undetermined_and_skips_grants() {
    let mut agent = ComplianceMonitorAgent::new("m".into());
    let unknown_age = entity(&[("purchasing_alcohol", "yes")]);
    let grant = Statute::new("g", "Grant", Effect::new(EffectType::Grant, "benefit"));
    let found = agent.monitor_with_clock(&unknown_age, &[alcohol_prohibition(), grant], &clock());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind(), ViolationKind::Undetermined);
    assert!(found[0].description().contains("Undetermined"));
}

#[test]
fn monitor_severity_override_from_effect_parameter() {
    let mut agent = ComplianceMonitorAgent::new("m".into());
    let mut statute = alcohol_prohibition();
    statute.effect = statute.effect.with_parameter("severity", "critical");
    let minor = entity(&[("age", "17"), ("purchasing_alcohol", "yes")]);
    let found = agent.monitor_with_clock(&minor, &[statute], &clock());
    assert_eq!(found[0].severity(), ViolationSeverity::Critical);
}

// ---------------------------------------------------------------- chatbot

fn statute_library() -> Vec<Statute> {
    vec![
        Statute::new(
            "voting-rights",
            "Right to vote in national elections",
            Effect::new(EffectType::Grant, "vote in elections"),
        )
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        Statute::new(
            "tax-return",
            "Income tax return",
            Effect::new(EffectType::Obligation, "file an income tax return"),
        )
        .with_precondition(Condition::income(ComparisonOp::GreaterThan, 20_000)),
        Statute::new(
            "parking",
            "Parking on sidewalks",
            Effect::new(EffectType::Prohibition, "park a vehicle on the sidewalk"),
        ),
    ]
}

fn bot() -> SimpleLegalChatbot {
    SimpleLegalChatbot::new("b".into())
        .with_clock(Arc::new(clock()))
        .with_statutes(statute_library())
}

#[test]
fn chatbot_cites_the_matching_statute() {
    let mut b = bot();
    let answer = b.process_query("Am I entitled to vote in the elections?");
    assert!(answer.contains("[voting-rights]"), "{answer}");
    assert!(answer.contains("age >= 18"), "{answer}");
    assert!(!answer.contains("[parking]"), "{answer}");
    let answer = b.process_query("What must I do about my income tax?");
    assert!(answer.contains("[tax-return]"), "{answer}");
    assert!(!answer.contains("[voting-rights]"), "{answer}");
}

#[test]
fn chatbot_without_match_or_statutes_cites_nothing() {
    let b = bot();
    let answer = b.generate_response("zebra xylophone", &LegalIntent::GeneralInfo);
    assert!(
        answer.starts_with("None of the 3 loaded statutes"),
        "{answer}"
    );
    assert!(!answer.contains('['), "{answer}");
    let empty = SimpleLegalChatbot::new("e".into()).with_clock(Arc::new(clock()));
    let answer = empty.generate_response("vote", &LegalIntent::QueryRights);
    assert!(answer.starts_with("No statutes are loaded"), "{answer}");
}

#[test]
fn chatbot_turns_are_stamped_by_the_clock() {
    let c = Arc::new(clock());
    let mut b = SimpleLegalChatbot::new("b".into()).with_clock(c.clone());
    b.process_query("vote");
    c.advance(chrono::Duration::seconds(5));
    b.process_query("vote");
    let ts: Vec<i64> = b
        .conversation_history()
        .iter()
        .map(|t| t.timestamp())
        .collect();
    assert_eq!(ts, vec![1_700_000_000_000, 1_700_000_005_000]);
}

// ---------------------------------------------------------------- messages

#[test]
fn message_timestamps_come_from_the_clock() {
    let c = clock();
    let m1 = Message::new_with_clock(
        MessageType::Inform,
        "a".into(),
        "b".into(),
        "s".into(),
        "c".into(),
        &c,
    );
    c.advance(chrono::Duration::milliseconds(250));
    let m2 = Message::new_with_clock(
        MessageType::Inform,
        "a".into(),
        "b".into(),
        "s".into(),
        "c".into(),
        &c,
    );
    assert_eq!(m1.timestamp(), 1_700_000_000_000);
    assert_eq!(m2.timestamp(), 1_700_000_000_250);
    let t = ConversationTurn::new_with_clock("q".into(), "r".into(), LegalIntent::Unknown, &c);
    assert_eq!(t.timestamp(), 1_700_000_000_250);
}

// ---------------------------------------------------------------- negotiation

fn agent(id: &str, r: f64, a: f64, dir: PreferenceDirection) -> NegotiationAgent {
    let mut x =
        NegotiationAgent::new(id.into(), NegotiationStrategy::Cooperative).with_preference(dir);
    x.set_reservation_value(r);
    x.set_aspiration_level(a);
    x
}

#[test]
fn nash_solution_of_two_opposed_linear_parties_is_the_midpoint() {
    // max (x-40)/60 * (80-x)/50 on (40, 80): x = 60 (by hand).
    let mut n = MultiPartyNegotiation::new("n".into());
    n.add_agent(agent("seller", 40.0, 100.0, PreferenceDirection::Higher));
    n.add_agent(agent("buyer", 80.0, 30.0, PreferenceDirection::Lower));
    let x = n.nash_bargaining_solution().expect("solution");
    assert!((x - 60.0).abs() < 1e-9, "{x}");
}

#[test]
fn nash_solution_of_three_parties_matches_closed_form() {
    // max (x-40)(x-50)(90-x): -3x^2 + 360x - 10100 = 0,
    // x = 60 + sqrt(8400)/6 = 75.27525231651947 (python3).
    let mut n = MultiPartyNegotiation::new("n".into());
    n.add_agent(agent("s1", 40.0, 100.0, PreferenceDirection::Higher));
    n.add_agent(agent("s2", 50.0, 120.0, PreferenceDirection::Higher));
    n.add_agent(agent("b", 90.0, 20.0, PreferenceDirection::Lower));
    let x = n.nash_bargaining_solution().expect("solution");
    assert!((x - 75.275_252_316_519_47).abs() < 1e-9, "{x}");
    assert!(!n.is_agreement_reached());
    assert_eq!(n.conclude(), Ok(Some(x)));
    assert!(n.is_agreement_reached());
    assert_eq!(n.agreed_value(), Some(x));
}

#[test]
fn nash_solution_none_without_zone_of_agreement_and_plateau_midpoint() {
    let mut n = MultiPartyNegotiation::new("n".into());
    n.add_agent(agent("seller", 90.0, 100.0, PreferenceDirection::Higher));
    n.add_agent(agent("buyer", 80.0, 30.0, PreferenceDirection::Lower));
    assert_eq!(n.try_nash_bargaining_solution(), Ok(None));
    assert_eq!(n.conclude(), Ok(None));
    assert!(!n.is_agreement_reached());

    // Seller fully satisfied from 60, buyer up to 70: every point of
    // [60, 70] gives both utility 1; the solution is the midpoint 65.
    let mut p = MultiPartyNegotiation::new("p".into());
    p.add_agent(agent("seller", 40.0, 60.0, PreferenceDirection::Higher));
    p.add_agent(agent("buyer", 80.0, 70.0, PreferenceDirection::Lower));
    assert_eq!(p.nash_bargaining_solution(), Some(65.0));

    let mut bad = MultiPartyNegotiation::new("b".into());
    bad.add_agent(agent("x", 50.0, 40.0, PreferenceDirection::Higher));
    assert!(matches!(
        bad.try_nash_bargaining_solution(),
        Err(NegotiationError::InvalidAgent { .. })
    ));
}

#[test]
fn pareto_rejects_dominated_outcomes() {
    let mut n = MultiPartyNegotiation::new("n".into());
    n.add_agent(agent("seller", 40.0, 100.0, PreferenceDirection::Higher));
    n.add_agent(agent("buyer", 80.0, 30.0, PreferenceDirection::Lower));
    // Pareto set is [30, 100] (by hand): below 30 both gain from moving up,
    // above 100 both gain from moving down.
    assert!(!n.is_pareto_optimal(20.0));
    assert!(n.is_pareto_optimal(30.0));
    assert!(n.is_pareto_optimal(50.0));
    assert!(n.is_pareto_optimal(100.0));
    assert!(!n.is_pareto_optimal(120.0));
    n.submit_proposal(Proposal::new("p".into(), "seller".into(), 25.0));
    n.submit_proposal(Proposal::new("q".into(), "seller".into(), 30.0));
    let dom = n
        .dominating_proposal(20.0)
        .expect("valid")
        .map(|p| p.id().to_string());
    assert_eq!(dom.as_deref(), Some("p"));
    assert_eq!(n.dominating_proposal(50.0).expect("valid"), None);
}

#[test]
fn submitted_acceptable_proposal_reaches_agreement() {
    let mut n = MultiPartyNegotiation::new("n".into());
    n.add_agent(agent("seller", 40.0, 100.0, PreferenceDirection::Higher));
    n.add_agent(agent("buyer", 80.0, 30.0, PreferenceDirection::Lower));
    n.submit_proposal(Proposal::new("low".into(), "buyer".into(), 35.0));
    assert!(
        !n.is_agreement_reached(),
        "35 is below the seller's reservation"
    );
    n.submit_proposal(Proposal::new("mid".into(), "buyer".into(), 55.0));
    assert!(n.is_agreement_reached());
    assert_eq!(n.agreed_value(), Some(55.0));
}

// ---------------------------------------------------------------- voting

fn society(n: usize) -> LegalAgentSociety {
    let mut s = LegalAgentSociety::new("s".into());
    for i in 0..n {
        s.register_agent(&format!("a{i}"));
    }
    s
}

#[test]
fn resolve_conflict_follows_the_ballots() {
    let mut s = society(3);
    s.cast_ballot("a0", "venue", "tokyo").expect("ballot");
    s.cast_ballot("a1", "venue", "osaka").expect("ballot");
    s.cast_ballot("a2", "venue", "osaka").expect("ballot");
    // 0.1.6 returned the first registered agent ("a0").
    assert_eq!(s.resolve_conflict("venue").as_deref(), Some("osaka"));
    // a later ballot replaces an earlier one: now 2-1 for tokyo.
    s.cast_ballot("a2", "venue", "tokyo").expect("ballot");
    assert_eq!(s.resolve_conflict("venue").as_deref(), Some("tokyo"));
}

#[test]
fn resolve_conflict_is_none_on_tie_no_quorum_or_no_ballots() {
    let mut s = society(4);
    assert_eq!(s.resolve_conflict("x"), None);
    s.cast_ballot("a0", "x", "yes").expect("ballot");
    s.cast_ballot("a1", "x", "no").expect("ballot");
    // 2 of 4 voted: quorum is 3.
    assert_eq!(
        s.tally("x", VotingRule::Plurality),
        Err(VotingError::NoQuorum {
            cast: 2,
            required: 3
        })
    );
    s.set_quorum(Some(2));
    assert!(matches!(
        s.tally("x", VotingRule::Plurality),
        Ok(VoteOutcome::Tie { .. })
    ));
    assert_eq!(s.resolve_conflict("x"), None);
    assert_eq!(
        s.cast_ballot("intruder", "x", "yes"),
        Err(VotingError::UnknownAgent("intruder".into()))
    );
}

#[test]
fn borda_count_differs_from_plurality() {
    // Ballots [x,y,z] x2, [y,z,x], [z,y,x]; m = 3 (by hand):
    // plurality x=2 y=1 z=1 -> x; Borda x=2+2=4, y=1+1+2+1=5, z=1+2=3 -> y.
    let mut s = society(4);
    let r = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    s.cast_ranked_ballot("a0", "i", r(&["x", "y", "z"]))
        .expect("b");
    s.cast_ranked_ballot("a1", "i", r(&["x", "y", "z"]))
        .expect("b");
    s.cast_ranked_ballot("a2", "i", r(&["y", "z", "x"]))
        .expect("b");
    s.cast_ranked_ballot("a3", "i", r(&["z", "y", "x"]))
        .expect("b");
    assert_eq!(
        s.tally("i", VotingRule::Plurality).expect("tally").winner(),
        Some("x")
    );
    let borda = s.tally("i", VotingRule::Borda).expect("tally");
    assert_eq!(borda.winner(), Some("y"));
    if let VoteOutcome::Winner { scores, .. } = borda {
        assert_eq!(scores.get("x"), Some(&4));
        assert_eq!(scores.get("y"), Some(&5));
        assert_eq!(scores.get("z"), Some(&3));
    }
    assert_eq!(
        s.cast_ranked_ballot("a0", "i", r(&["x", "x"])),
        Err(VotingError::DuplicateOption("x".into()))
    );
}

// ---------------------------------------------------------------- RL

fn exp(s: f64, a: usize, r: f64, s2: f64) -> Experience {
    Experience::new(vec![s], a, r, vec![s2], false)
}

#[test]
fn replay_sample_is_seeded_distinct_and_uniform() {
    let mut buffer = ExperienceReplayBuffer::with_seed(10, 1);
    for i in 0..10 {
        buffer.add(exp(i as f64, 0, 0.0, 0.0));
    }
    let mut rng = SimRng::seed_from_u64(99);
    let a: Vec<f64> = buffer
        .sample_with(4, &mut rng)
        .iter()
        .map(|e| e.state()[0])
        .collect();
    let mut rng = SimRng::seed_from_u64(99);
    let b: Vec<f64> = buffer
        .sample_with(4, &mut rng)
        .iter()
        .map(|e| e.state()[0])
        .collect();
    assert_eq!(a, b);
    let mut distinct = a.clone();
    distinct.sort_by(f64::total_cmp);
    distinct.dedup();
    assert_eq!(distinct.len(), 4);

    // Chi-square goodness of fit of single draws over 10 cells: 10_000
    // draws, df = 9, critical value at p = 0.001 is 27.88 (tables).
    let mut counts = [0u32; 10];
    let mut rng = SimRng::seed_from_u64(2024);
    for _ in 0..10_000 {
        let pick = buffer.sample_with(1, &mut rng);
        counts[pick[0].state()[0] as usize] += 1;
    }
    let expected = 1000.0;
    let chi2: f64 = counts
        .iter()
        .map(|c| (f64::from(*c) - expected).powi(2) / expected)
        .sum();
    assert!(chi2 < 27.88, "chi2 = {chi2}, counts = {counts:?}");
    // 0.1.6 always returned the newest experiences.
    assert!(counts[0] > 0);
}

#[test]
fn epsilon_one_explores_every_action_epsilon_zero_is_greedy() {
    let mut agent = ReinforcementLearningAgent::with_seed("a".into(), 4, 10, 5);
    agent.set_learning_rate(1.0);
    agent
        .try_learn_from_experience(exp(1.0, 2, 10.0, 9.0))
        .expect("valid");
    agent.set_epsilon(0.0);
    let mut rng = SimRng::seed_from_u64(1);
    for _ in 0..50 {
        assert_eq!(agent.try_choose_action_with(&[1.0], &mut rng), Ok(2));
    }
    agent.set_epsilon(1.0);
    let mut seen = [false; 4];
    for _ in 0..200 {
        let a = agent
            .try_choose_action_with(&[1.0], &mut rng)
            .expect("action");
        seen[a] = true;
    }
    assert_eq!(
        seen, [true; 4],
        "0.1.6 always chose action 0 when epsilon > 0.5"
    );
}

#[test]
fn invalid_experience_is_refused_without_panic() {
    let mut agent = ReinforcementLearningAgent::with_seed("a".into(), 2, 10, 5);
    assert_eq!(
        agent.try_learn_from_experience(exp(1.0, 99, 1.0, 2.0)),
        Err(RlError::ActionOutOfRange {
            action: 99,
            num_actions: 2
        })
    );
    assert_eq!(
        agent.try_learn_from_experience(exp(1.0, 0, f64::NAN, 2.0)),
        Err(RlError::NonFinite("reward"))
    );
    agent
        .try_learn_from_experience(exp(1.0, 0, 1.0, 2.0))
        .expect("valid");
    assert_eq!(
        agent.try_learn_from_experience(Experience::new(
            vec![1.0, 2.0],
            0,
            1.0,
            vec![1.0, 2.0],
            false
        )),
        Err(RlError::StateDimension {
            expected: 1,
            found: 2
        })
    );
    assert_eq!(agent.experience_count(), 1);
    #[allow(deprecated)]
    agent.learn_from_experience(exp(1.0, 7, 1.0, 2.0)); // 0.1.6 panicked here
    assert_eq!(agent.experience_count(), 1);
    let none = ReinforcementLearningAgent::with_seed("n".into(), 0, 10, 5);
    assert_eq!(none.try_choose_action(&[0.0]), Err(RlError::NoActions));
}

#[test]
fn q_update_matches_hand_computation() {
    // alpha = 0.5, gamma = 0.9, Q = 0: Q(1,0) = 0.5 * 10 = 5.
    let mut agent = ReinforcementLearningAgent::with_seed("a".into(), 2, 10, 5);
    agent.set_learning_rate(0.5);
    agent.set_discount_factor(0.9);
    agent
        .try_learn_from_experience(exp(1.0, 0, 10.0, 2.0))
        .expect("valid");
    assert_eq!(agent.q_values(&[1.0]), Some(&[5.0, 0.0][..]));
    // Q(2,1) from reward 0 and next state 1: 0.5 * (0 + 0.9 * 5) = 2.25.
    agent
        .try_learn_from_experience(exp(2.0, 1, 0.0, 1.0))
        .expect("valid");
    assert_eq!(agent.q_values(&[2.0]), Some(&[0.0, 2.25][..]));
    assert_eq!(agent.try_train_on_batch(5), Ok(2));
}

#[test]
fn reinforce_update_matches_hand_computation() {
    let mut agent = ReinforcementLearningAgent::with_seed("a".into(), 2, 10, 5);
    agent.set_learning_rate(0.1);
    assert_eq!(agent.policy_probabilities(&[0.0]), vec![0.5, 0.5]);
    // theta = (0.05, -0.05): pi(0) = sigmoid(0.1) = 0.52497918747894 (python3).
    agent.try_update_policy(&[0.0], 0, 1.0).expect("valid");
    let p = agent.policy_probabilities(&[0.0]);
    assert!((p[0] - 0.524_979_187_478_94).abs() < 1e-12, "{p:?}");
    // Advantage 2 for action 1: theta = (-0.0549958..., 0.0549958...),
    // pi(0) = 0.47252977062487395 (python3).
    agent.try_update_policy(&[0.0], 1, 2.0).expect("valid");
    let p = agent.policy_probabilities(&[0.0]);
    assert!((p[0] - 0.472_529_770_624_873_95).abs() < 1e-12, "{p:?}");
    assert_eq!(
        agent.try_update_policy(&[0.0], 5, 1.0),
        Err(RlError::ActionOutOfRange {
            action: 5,
            num_actions: 2
        })
    );
    // A positive advantage makes the chosen action more likely in sampling.
    let mut rng = SimRng::seed_from_u64(3);
    for _ in 0..30 {
        agent.try_update_policy(&[0.0], 1, 1.0).expect("valid");
    }
    let picks = (0..1000)
        .filter(|_| agent.sample_policy_action_with(&[0.0], &mut rng) == Ok(1))
        .count();
    assert!(picks > 700, "{picks}");
}
