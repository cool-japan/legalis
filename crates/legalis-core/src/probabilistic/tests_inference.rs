//! Tests of exact inference, construction and sampling.
//!
//! Expected values come from python3: brute-force enumeration of the joint
//! distribution of the same networks.

use super::*;
use crate::sim_rng::SimRng;

fn no_evidence() -> &'static [(&'static str, bool)] {
    &[]
}

/// Pearl's alarm network, with the numbers of Russell and Norvig.
fn alarm() -> BayesianNetwork {
    let mut net = BayesianNetwork::new();
    net.add_node("burglary", 0.001);
    net.add_node("earthquake", 0.002);
    let built = net
        .set_cpt(
            "alarm",
            &["burglary", "earthquake"],
            &[
                (vec![true, true], 0.95),
                (vec![true, false], 0.94),
                (vec![false, true], 0.29),
                (vec![false, false], 0.001),
            ],
        )
        .and_then(|()| {
            net.set_cpt(
                "john",
                &["alarm"],
                &[(vec![true], 0.90), (vec![false], 0.05)],
            )
        })
        .and_then(|()| {
            net.set_cpt(
                "mary",
                &["alarm"],
                &[(vec![true], 0.70), (vec![false], 0.01)],
            )
        });
    assert_eq!(built, Ok(()));
    net
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-12
}

#[test]
fn exact_posteriors_match_enumeration() {
    let net = alarm();
    let p = net.try_query("burglary", &[("john", true), ("mary", true)]);
    assert!(
        p.as_ref()
            .is_ok_and(|p| close(*p, 0.284_171_835_364_392_94)),
        "{p:?}"
    );
    let p = net.try_query("earthquake", &[("john", true), ("mary", true)]);
    assert!(
        p.as_ref()
            .is_ok_and(|p| close(*p, 0.176_066_838_405_079_25)),
        "{p:?}"
    );
    let p = net.try_query("alarm", &[("john", true)]);
    assert!(
        p.as_ref()
            .is_ok_and(|p| close(*p, 0.043_437_711_799_925_46)),
        "{p:?}"
    );
    let p = net.try_query("mary", &[("burglary", true)]);
    assert!(p.as_ref().is_ok_and(|p| close(*p, 0.658_613_8)), "{p:?}");
    let p = net.try_query("john", no_evidence());
    assert!(
        p.as_ref().is_ok_and(|p| close(*p, 0.052_138_975_7)),
        "{p:?}"
    );
    let p = net.try_query("burglary", &[("alarm", false)]);
    assert!(
        p.as_ref()
            .is_ok_and(|p| (*p - 6.013_131_697_154_256e-5).abs() < 1e-15),
        "{p:?}"
    );
}

#[test]
fn query_marginalises_instead_of_reading_one_row() {
    let net = alarm();
    // 0.1.6 read the single CPT row of "john" for the all-false default
    // parent state and answered with its number.
    let p = net.query("john", no_evidence());
    assert!(close(p, 0.052_138_975_7), "{p}");
    // Observing only a grandparent still changes the answer.
    let with = net.query("john", &[("burglary", true)]);
    let without = net.query("john", no_evidence());
    assert!(with > without);
}

#[test]
fn observing_the_target_gives_zero_or_one() {
    let net = alarm();
    assert_eq!(net.try_query("john", &[("john", true)]), Ok(1.0));
    assert_eq!(net.try_query("john", &[("john", false)]), Ok(0.0));
}

#[test]
fn explaining_away() {
    // Russell and Norvig: earthquake explains the alarm, so burglary
    // becomes less likely once earthquake is known.
    let net = alarm();
    let both = net.try_query("burglary", &[("alarm", true)]);
    let explained = net.try_query("burglary", &[("alarm", true), ("earthquake", true)]);
    assert!(matches!((both, explained), (Ok(a), Ok(b)) if b < a));
}

#[test]
fn noisy_or_table_is_generated_from_the_strengths() {
    let mut net = BayesianNetwork::new();
    net.add_node("c1", 0.5);
    net.add_node("c2", 0.5);
    assert_eq!(
        net.add_noisy_or("effect", &[("c1", 0.9), ("c2", 0.8)], 0.01),
        Ok(())
    );
    let both = net.try_query("effect", &[("c1", true), ("c2", true)]);
    assert!(both.as_ref().is_ok_and(|p| close(*p, 0.9802)), "{both:?}");
    let one = net.try_query("effect", &[("c1", true), ("c2", false)]);
    assert!(one.as_ref().is_ok_and(|p| close(*p, 0.901)), "{one:?}");
    let none = net.try_query("effect", &[("c1", false), ("c2", false)]);
    assert!(none.as_ref().is_ok_and(|p| close(*p, 0.01)), "{none:?}");
    assert!(matches!(
        net.add_noisy_or("e2", &[("c1", 1.5)], 0.0),
        Err(NetworkError::InvalidProbability { .. })
    ));
}

#[test]
fn incomplete_or_invalid_tables_are_rejected() {
    let mut net = BayesianNetwork::new();
    net.add_node("a", 0.5);
    net.add_node("b", 0.5);
    let missing = net.set_cpt("c", &["a", "b"], &[(vec![true, true], 0.9)]);
    assert!(matches!(missing, Err(NetworkError::MissingCptRow { .. })));
    let wrong_length = net.set_cpt("c", &["a", "b"], &[(vec![true], 0.9)]);
    assert!(matches!(wrong_length, Err(NetworkError::InvalidCpt { .. })));
    let duplicate = net.set_cpt(
        "c",
        &["a"],
        &[(vec![true], 0.9), (vec![true], 0.8), (vec![false], 0.1)],
    );
    assert!(matches!(duplicate, Err(NetworkError::InvalidCpt { .. })));
    let out_of_range = net.set_cpt("c", &["a"], &[(vec![true], 1.2), (vec![false], 0.1)]);
    assert!(matches!(
        out_of_range,
        Err(NetworkError::InvalidProbability { .. })
    ));
    let unknown = net.set_cpt("c", &["ghost"], &[(vec![true], 0.5), (vec![false], 0.5)]);
    assert_eq!(unknown, Err(NetworkError::UnknownNode("ghost".to_string())));
    let twice = net.set_cpt(
        "c",
        &["a", "a"],
        &[
            (vec![true, true], 0.5),
            (vec![true, false], 0.5),
            (vec![false, true], 0.5),
            (vec![false, false], 0.5),
        ],
    );
    assert!(matches!(twice, Err(NetworkError::DuplicateParent { .. })));
    // Nothing was created.
    assert!(!net.contains_node("c"));
}

#[test]
fn cycles_are_refused() {
    let mut net = BayesianNetwork::new();
    net.add_node("a", 0.5);
    assert_eq!(
        net.set_cpt("b", &["a"], &[(vec![true], 0.5), (vec![false], 0.5)]),
        Ok(())
    );
    // a depends on b, b depends on a.
    let cyclic = net.set_cpt("a", &["b"], &[(vec![true], 0.5), (vec![false], 0.5)]);
    assert_eq!(cyclic, Err(NetworkError::Cycle("a".to_string())));
    let selfie = net.set_cpt("b", &["b"], &[(vec![true], 0.5), (vec![false], 0.5)]);
    assert_eq!(selfie, Err(NetworkError::Cycle("b".to_string())));
    assert_eq!(net.validate(), Ok(()));
}

#[test]
fn query_errors_are_reported() {
    let net = alarm();
    assert_eq!(
        net.try_query("ghost", no_evidence()),
        Err(NetworkError::UnknownNode("ghost".to_string()))
    );
    assert_eq!(
        net.try_query("john", &[("ghost", true)]),
        Err(NetworkError::UnknownNode("ghost".to_string()))
    );
    assert_eq!(
        net.try_query("john", &[("mary", true), ("mary", false)]),
        Err(NetworkError::ConflictingEvidence("mary".to_string()))
    );
    // 0.1.6 answered 0.0 for an unknown node; now the answer is undefined.
    assert!(net.query("ghost", no_evidence()).is_nan());
}

#[test]
fn impossible_evidence_has_no_conditional_probability() {
    let mut net = BayesianNetwork::new();
    net.add_node("a", 0.5);
    assert_eq!(
        net.set_cpt("b", &["a"], &[(vec![true], 1.0), (vec![false], 0.0)]),
        Ok(())
    );
    assert_eq!(
        net.set_cpt("c", &["a"], &[(vec![true], 0.5), (vec![false], 0.5)]),
        Ok(())
    );
    // b is true exactly when a is: b = true, a = false has probability 0.
    assert_eq!(
        net.try_query("c", &[("b", true), ("a", false)]),
        Err(NetworkError::ImpossibleEvidence)
    );
}

#[test]
#[allow(deprecated)]
fn the_legacy_helper_no_longer_invents_rows() {
    let mut net = BayesianNetwork::new();
    net.add_node("age", 0.8);
    net.add_node("license", 0.6);
    net.add_conditional_probability("drive", &["age", "license"], 0.95);
    // The row the caller gave.
    let given = net.try_query("drive", &[("age", true), ("license", true)]);
    assert!(given.as_ref().is_ok_and(|p| close(*p, 0.95)));
    // 0.1.6 answered 0.95 * 0.3 = 0.285 here (an invented row).
    let invented = net.try_query("drive", &[("age", true), ("license", false)]);
    assert!(
        matches!(invented, Err(NetworkError::MissingCptRow { .. })),
        "{invented:?}"
    );
    assert!(
        net.query("drive", &[("age", true), ("license", false)])
            .is_nan()
    );
    // Marginalising needs the missing rows too.
    assert!(matches!(
        net.try_query("drive", no_evidence()),
        Err(NetworkError::MissingCptRow { .. })
    ));
    // Three parents used the prior in 0.1.6.
    net.add_node("third", 0.5);
    net.add_conditional_probability("x", &["age", "license", "third"], 0.7);
    assert!(
        net.query("x", &[("age", true), ("license", true), ("third", false)])
            .is_nan()
    );
}

#[test]
#[allow(deprecated)]
fn implicit_parents_have_no_invented_prior() {
    let mut net = BayesianNetwork::new();
    net.add_conditional_probability("child", &["mystery"], 0.9);
    // 0.1.6 created "mystery" with a prior of 0.5.
    assert_eq!(
        net.try_query("child", &[("mystery", true)]),
        Err(NetworkError::MissingPrior("mystery".to_string()))
    );
    assert_eq!(net.set_prior("mystery", 0.25), Ok(()));
    assert!(
        net.try_query("child", &[("mystery", true)])
            .is_ok_and(|p| close(p, 0.9))
    );
}

#[test]
fn node_level_checks() {
    assert!(BayesianNode::try_new("a", 1.5).is_err());
    assert!(BayesianNode::try_new("a", f64::NAN).is_err());
    let mut node = BayesianNode::try_new("a", 0.5).expect("valid prior");
    node.add_parent("p".to_string());
    assert!(
        node.try_set_conditional_probability(vec![true, false], 0.5)
            .is_err()
    );
    assert_eq!(
        node.try_set_conditional_probability(vec![true], 0.7),
        Ok(())
    );
    assert_eq!(node.try_probability(&[("p".to_string(), true)]), Ok(0.7));
    // 0.1.6 treated a parent without a state as false and a missing row as
    // the prior.
    assert!(node.try_probability(&[]).is_err());
    assert!(matches!(
        node.try_probability(&[("p".to_string(), false)]),
        Err(NetworkError::MissingCptRow { .. })
    ));
    assert!(node.probability(&[("p".to_string(), false)]).is_nan());
}

/// The joint probability of a full assignment, from the definition.
fn joint(net: &BayesianNetwork, ids: &[String], values: &[bool]) -> f64 {
    let mut p = 1.0;
    for (i, id) in ids.iter().enumerate() {
        let Some(node) = net.nodes().get(id) else {
            return f64::NAN;
        };
        let p_true = if node.parents.is_empty() {
            node.prior
        } else {
            let row: Vec<bool> = node
                .parents
                .iter()
                .map(|parent| {
                    let at = ids.iter().position(|x| x == parent).unwrap_or(0);
                    values[at]
                })
                .collect();
            node.cpt.get(&row).copied().unwrap_or(f64::NAN)
        };
        p *= if values[i] { p_true } else { 1.0 - p_true };
    }
    p
}

#[test]
fn variable_elimination_agrees_with_enumeration_on_random_networks() {
    for seed in 0..40u64 {
        let mut rng = SimRng::seed_from_u64(seed);
        let n = 3 + rng.gen_index(5).unwrap_or(0); // 3..=7 nodes
        let ids: Vec<String> = (0..n).map(|i| format!("n{i}")).collect();
        let mut net = BayesianNetwork::new();
        for (i, id) in ids.iter().enumerate() {
            let parents: Vec<&str> = ids[..i]
                .iter()
                .filter(|_| rng.gen_bool(0.5).unwrap_or(false))
                .map(String::as_str)
                .take(3)
                .collect();
            if parents.is_empty() {
                net.add_node(id.clone(), 0.05 + 0.9 * rng.gen_f64());
            } else {
                let rows: Vec<(Vec<bool>, f64)> = (0..1usize << parents.len())
                    .map(|c| {
                        let states = (0..parents.len()).map(|m| (c >> m) & 1 == 1).collect();
                        (states, 0.02 + 0.96 * rng.gen_f64())
                    })
                    .collect();
                assert_eq!(net.set_cpt(id.clone(), &parents, &rows), Ok(()));
            }
        }
        // Random evidence on up to two nodes and a random target.
        let target = ids[rng.gen_index(n).unwrap_or(0)].clone();
        let mut evidence: Vec<(String, bool)> = Vec::new();
        for id in &ids {
            if *id != target && evidence.len() < 2 && rng.gen_bool(0.3).unwrap_or(false) {
                evidence.push((id.clone(), rng.gen_bool(0.5).unwrap_or(false)));
            }
        }
        let (mut num, mut den) = (0.0, 0.0);
        for mask in 0..1usize << n {
            let values: Vec<bool> = (0..n).map(|i| (mask >> i) & 1 == 1).collect();
            let consistent = evidence.iter().all(|(id, v)| {
                ids.iter()
                    .position(|x| x == id)
                    .is_some_and(|at| values[at] == *v)
            });
            if consistent {
                let p = joint(&net, &ids, &values);
                den += p;
                if ids
                    .iter()
                    .position(|x| *x == target)
                    .is_some_and(|at| values[at])
                {
                    num += p;
                }
            }
        }
        let exact = net.try_query(&target, &evidence);
        assert!(
            exact.as_ref().is_ok_and(|p| (p - num / den).abs() < 1e-10),
            "seed {seed}: {exact:?} vs {}",
            num / den
        );
    }
}

#[test]
fn likelihood_weighting_converges_to_the_exact_value() {
    let net = alarm();
    // P(alarm | john, mary) is about 0.76: informative enough.
    let evidence = [("john", true), ("mary", true)];
    let exact = net.try_query("alarm", &evidence).expect("exact");
    let mut rng = SimRng::seed_from_u64(2024);
    let estimate = net
        .likelihood_weighting("alarm", &evidence, 200_000, &mut rng)
        .expect("weighted");
    assert!(
        (estimate.probability - exact).abs() < 0.04,
        "{estimate:?} vs {exact}"
    );
    assert!(
        estimate.interval.0 <= exact + 0.01 && exact - 0.01 <= estimate.interval.1,
        "{estimate:?}"
    );
    assert!(estimate.effective_sample_size > 100.0);
    assert!(estimate.effective_sample_size <= 200_000.0);
}

#[test]
fn likelihood_weighting_errors() {
    let net = alarm();
    let mut rng = SimRng::seed_from_u64(1);
    assert_eq!(
        net.likelihood_weighting("john", no_evidence(), 0, &mut rng),
        Err(NetworkError::ZeroSamples)
    );
    // Evidence with probability zero: no sample has weight.
    let mut impossible = BayesianNetwork::new();
    impossible.add_node("a", 0.0);
    let r = impossible.likelihood_weighting("a", &[("a", true)], 100, &mut rng);
    assert_eq!(r, Err(NetworkError::ZeroWeight));
}

#[test]
fn simulation_is_reproducible_and_follows_the_cpt() {
    let net = alarm();
    let a = MonteCarloSimulator::with_seed(net.clone(), 77).try_simulate("john", 50_000);
    let b = MonteCarloSimulator::with_seed(net.clone(), 77).try_simulate("john", 50_000);
    let c = MonteCarloSimulator::with_seed(net.clone(), 78).try_simulate("john", 50_000);
    assert_eq!(a, b);
    assert_ne!(a, c);
    let result = a.expect("simulation");
    // 0.1.6 sampled "john" from its prior and ignored the table.
    assert!(
        (result.mean - 0.052_138_975_7).abs() < 0.005,
        "{}",
        result.mean
    );
    assert!(result.confidence_interval.0 <= 0.0522 && 0.0522 <= result.confidence_interval.1);
    assert_eq!(result.iterations, 50_000);
    assert_eq!(
        result.distribution.iter().map(|(_, c)| c).sum::<usize>(),
        50_000
    );
    assert_eq!((result.min, result.max), (0.0, 1.0));
}

#[test]
fn simulation_does_not_depend_on_insertion_order() {
    // The same network built in two different orders.
    let mut forward = BayesianNetwork::new();
    forward.add_node("a", 0.3);
    forward.add_node("b", 0.6);
    forward.add_node("c", 0.5);
    let mut backward = BayesianNetwork::new();
    backward.add_node("c", 0.5);
    backward.add_node("b", 0.6);
    backward.add_node("a", 0.3);
    for net in [&mut forward, &mut backward] {
        assert_eq!(
            net.set_cpt(
                "d",
                &["a", "b", "c"],
                &(0..8usize)
                    .map(|c| (
                        vec![c & 1 == 1, (c >> 1) & 1 == 1, (c >> 2) & 1 == 1],
                        0.1 + 0.1 * c as f64
                    ))
                    .collect::<Vec<_>>()
            ),
            Ok(())
        );
    }
    for seed in 0..5 {
        let x = MonteCarloSimulator::with_seed(forward.clone(), seed).try_simulate("d", 2000);
        let y = MonteCarloSimulator::with_seed(backward.clone(), seed).try_simulate("d", 2000);
        assert_eq!(x, y, "seed {seed}");
    }
}

#[test]
fn simulation_with_evidence_weights_samples() {
    let net = alarm();
    let sim = MonteCarloSimulator::with_seed(net, 9);
    let r = sim
        .try_simulate_with_evidence("burglary", &[("john", true), ("mary", true)], 400_000)
        .expect("simulation");
    assert!((r.mean - 0.284_171_835).abs() < 0.03, "{}", r.mean);
}

#[test]
fn simulation_errors_and_nan_encoding() {
    let net = alarm();
    let sim = MonteCarloSimulator::with_seed(net, 1);
    assert_eq!(sim.try_simulate("john", 0), Err(NetworkError::ZeroSamples));
    assert_eq!(
        sim.try_simulate("ghost", 10),
        Err(NetworkError::UnknownNode("ghost".to_string()))
    );
    let failed = sim.simulate("ghost", 10);
    assert_eq!(failed.iterations, 0);
    assert!(failed.mean.is_nan() && failed.confidence_interval.0.is_nan());
}

#[test]
fn evaluator_reports_undetermined() {
    let net = alarm();
    let evaluator = ProbabilisticEvaluator::new(net);
    let ok = evaluator.try_evaluate("burglary", &[("john", true), ("mary", true)]);
    assert!(
        ok.as_ref()
            .is_ok_and(|r| !r.outcome && close(r.confidence, 0.284_171_835_364_392_94))
    );
    let undetermined = evaluator.evaluate("ghost", no_evidence());
    assert!(!undetermined.outcome);
    assert_eq!(undetermined.confidence, 0.0);
    assert!(undetermined.explanation.starts_with("Undetermined"));
}

#[test]
fn engine_and_quantifier_use_exact_probabilities() {
    let net = alarm();
    let mut engine = ProbabilisticEntailmentEngine::with_threshold(net.clone(), 0.2);
    engine.set_seed(3);
    let found = engine.entail(&[("john", true), ("mary", true)]);
    let names: Vec<&str> = found.iter().map(|e| e.proposition.as_str()).collect();
    // alarm (0.76) and burglary (0.28) pass 0.2; earthquake (0.18) does not.
    assert_eq!(names, vec!["alarm", "burglary"]);
    // The interval is a sampling diagnostic: it is well formed, and the
    // seeded run is reproducible (the exact value is in `probability`).
    let (lo, hi) = found[0].confidence_interval;
    assert!(0.0 <= lo && lo <= hi && hi <= 1.0, "{:?}", found[0]);
    assert!(close(found[0].probability, 0.760_692_038_863_107_8));
    let mut again = ProbabilisticEntailmentEngine::with_threshold(alarm(), 0.2);
    again.set_seed(3);
    assert_eq!(found, again.entail(&[("john", true), ("mary", true)]));

    let mut quantifier = RiskQuantifier::with_simulations(net, 20_000);
    quantifier.set_seed(4);
    let risk = quantifier
        .try_quantify_risk("burglary", &[("john", true), ("mary", true)])
        .expect("risk");
    assert_eq!(risk.category, RiskCategory::Moderate);
    assert!(quantifier.try_quantify_risk("ghost", &[]).is_err());
    #[allow(deprecated)]
    let unknown = quantifier.quantify_risk("ghost", &[]);
    assert!(unknown.risk_probability.is_nan());
    assert!(unknown.explanation.starts_with("Risk not computed"));
    assert!(!unknown.is_acceptable() && !unknown.requires_immediate_action());
}

#[test]
fn too_many_parents_and_large_networks() {
    let mut net = BayesianNetwork::new();
    let names: Vec<String> = (0..17).map(|i| format!("p{i}")).collect();
    for name in &names {
        net.add_node(name.clone(), 0.5);
    }
    let parents: Vec<&str> = names.iter().map(String::as_str).collect();
    assert!(matches!(
        net.set_cpt("child", &parents, &[]),
        Err(NetworkError::TooManyParents { .. })
    ));
}

#[cfg(feature = "serde")]
#[test]
fn networks_round_trip_through_json() {
    let net = alarm();
    let json = serde_json::to_string(&net).expect("serialises");
    let back: BayesianNetwork = serde_json::from_str(&json).expect("deserialises");
    let p = back.try_query("burglary", &[("john", true), ("mary", true)]);
    assert!(
        p.as_ref()
            .is_ok_and(|p| close(*p, 0.284_171_835_364_392_94))
    );
    // A 0.1.6 document has no `unspecified_priors`.
    let mut value: serde_json::Value = serde_json::from_str(&json).expect("json");
    if let Some(object) = value.as_object_mut() {
        object.remove("unspecified_priors");
    }
    assert!(serde_json::from_value::<BayesianNetwork>(value).is_ok());
}

/// A network of prior-only nodes written by legalis-core 0.1.6 (its empty
/// tables are JSON objects).
#[cfg(feature = "serde")]
const NETWORK_0_1_6: &str = r#"{"nodes":{"rain":{"cpt":{},"id":"rain","parents":[],"prior":0.2}}}"#;

#[cfg(feature = "serde")]
#[test]
fn reads_json_written_by_0_1_6() {
    let net: BayesianNetwork = serde_json::from_str(NETWORK_0_1_6).expect("0.1.6 JSON reads");
    let p = net.try_query("rain", &[] as &[(&str, bool)]);
    assert!(p.as_ref().is_ok_and(|p| close(*p, 0.2)), "{p:?}");
}

#[cfg(feature = "serde")]
#[test]
fn empty_tables_are_written_as_0_1_6_wrote_them() {
    let net: BayesianNetwork = serde_json::from_str(NETWORK_0_1_6).expect("reads");
    let json = serde_json::to_value(&net).expect("writes");
    assert_eq!(json["nodes"]["rain"]["cpt"], serde_json::json!({}));
}

#[cfg(feature = "serde")]
#[test]
fn cpt_pairs_round_trip_and_map_keys_that_json_cannot_carry_are_refused() {
    let mut node = BayesianNode::new("wet", 0.3);
    node.add_parent("rain".to_string());
    node.set_conditional_probability(vec![true], 0.9);
    node.set_conditional_probability(vec![false], 0.1);
    let json = serde_json::to_value(&node).expect("writes");
    assert_eq!(
        json["cpt"],
        serde_json::json!([[[false], 0.1], [[true], 0.9]])
    );
    let back: BayesianNode = serde_json::from_value(json).expect("reads");
    assert_eq!(back.cpt, node.cpt);
    let as_map = r#"{"id":"wet","prior":0.3,"parents":["rain"],"cpt":{"[true]":0.9}}"#;
    let err = serde_json::from_str::<BayesianNode>(as_map)
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(err.contains("sequence of booleans"), "{err}");
}

#[cfg(feature = "yaml")]
#[test]
fn cpt_maps_with_sequence_keys_read_where_the_format_carries_them() {
    let yaml =
        "id: wet\nprior: 0.3\nparents: [rain]\ncpt:\n  ? [true]\n  : 0.9\n  ? [false]\n  : 0.1\n";
    let node: BayesianNode = serde_yaml::from_str(yaml).expect("reads");
    assert_eq!(node.cpt.get(&vec![true]), Some(&0.9));
    assert_eq!(node.cpt.get(&vec![false]), Some(&0.1));
}
