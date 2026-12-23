use super::shapley::{minimal_counterfactual, shapley_values};
use super::*;
use crate::{AttributeBasedContext, ComparisonOp, Condition};
use std::collections::HashMap;

fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect::<HashMap<_, _>>(),
    )
}

fn has(k: &str) -> Condition {
    Condition::has_attribute(k)
}

fn and(a: Condition, b: Condition) -> Condition {
    Condition::And(Box::new(a), Box::new(b))
}

fn or(a: Condition, b: Condition) -> Condition {
    Condition::Or(Box::new(a), Box::new(b))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-12
}

#[test]
fn two_atom_and_splits_the_credit_evenly() {
    let r = shapley_values(
        &and(has("a"), has("b")),
        &ctx(&[("a", "1"), ("b", "1")]),
        &ShapleyConfig::default(),
    )
    .unwrap();
    assert!(r.exact && r.outcome);
    assert!(close(r.values[0], 0.5) && close(r.values[1], 0.5));
    assert!(close(r.baseline_value, 0.0));
}

#[test]
fn values_match_the_permutation_reference() {
    // Reference values by enumerating permutations (python):
    // And(a, Or(b, c)), all true: AllFalse [2/3, 1/6, 1/6], Uniform [11/24, 1/12, 1/12].
    let c = and(has("a"), or(has("b"), has("c")));
    let facts = ctx(&[("a", "1"), ("b", "1"), ("c", "1")]);
    let r = shapley_values(&c, &facts, &ShapleyConfig::default()).unwrap();
    assert!(close(r.values[0], 2.0 / 3.0));
    assert!(close(r.values[1], 1.0 / 6.0) && close(r.values[2], 1.0 / 6.0));
    let cfg = ShapleyConfig {
        baseline: Baseline::Uniform,
        ..ShapleyConfig::default()
    };
    let u = shapley_values(&c, &facts, &cfg).unwrap();
    assert!(close(u.values[0], 11.0 / 24.0));
    assert!(close(u.values[1], 1.0 / 12.0) && close(u.values[2], 1.0 / 12.0));
    assert!(close(u.baseline_value, 3.0 / 8.0));
    // A failing atom: And(a, b) with b missing; Uniform [1/8, -3/8].
    let g = and(has("a"), has("b"));
    let r = shapley_values(&g, &ctx(&[("a", "1")]), &cfg).unwrap();
    assert!(!r.outcome);
    assert!(close(r.values[0], 0.125) && close(r.values[1], -0.375));
    // AllFalse: nothing is explained when the outcome equals the baseline.
    let r = shapley_values(&g, &ctx(&[("a", "1")]), &ShapleyConfig::default()).unwrap();
    assert!(close(r.values[0], 0.0) && close(r.values[1], 0.0));
}

#[test]
fn efficiency_holds_for_arbitrary_formulas() {
    let c = or(
        and(has("a"), Condition::Not(Box::new(has("b")))),
        and(has("c"), has("d")),
    );
    for facts in [
        ctx(&[("a", "1"), ("c", "1")]),
        ctx(&[("a", "1"), ("b", "1"), ("c", "1"), ("d", "1")]),
        ctx(&[]),
    ] {
        for baseline in [Baseline::AllFalse, Baseline::Uniform] {
            let cfg = ShapleyConfig {
                baseline,
                ..ShapleyConfig::default()
            };
            let r = shapley_values(&c, &facts, &cfg).unwrap();
            let total: f64 = r.values.iter().sum();
            assert!(
                close(total, f64::from(u8::from(r.outcome)) - r.baseline_value),
                "{total} {r:?}"
            );
        }
    }
}

#[test]
fn equal_atoms_are_one_player() {
    let c = and(has("a"), or(has("a"), has("b")));
    let r = shapley_values(
        &c,
        &ctx(&[("a", "1"), ("b", "1")]),
        &ShapleyConfig::default(),
    )
    .unwrap();
    assert_eq!(r.atoms.len(), 2);
}

#[test]
fn sampling_beyond_the_exact_limit_is_unbiased_and_reproducible() {
    let mut c = has("k0");
    let mut pairs = vec![("k0".to_string(), "1".to_string())];
    for i in 1..13 {
        c = and(c, has(&format!("k{i}")));
        pairs.push((format!("k{i}"), "1".to_string()));
    }
    let facts = AttributeBasedContext::new(pairs.into_iter().collect());
    let cfg = ShapleyConfig::default();
    let r = shapley_values(&c, &facts, &cfg).unwrap();
    assert!(!r.exact);
    assert_eq!(r.values.len(), 13);
    // Exact value for an AND of 13 atoms under AllFalse: 1/13 each.
    for (v, se) in r.values.iter().zip(&r.std_errors) {
        assert!((v - 1.0 / 13.0).abs() < 0.02, "{v}");
        assert!(*se > 0.0);
    }
    // Every permutation's credits sum to outcome - baseline exactly.
    let total: f64 = r.values.iter().sum();
    assert!(close(total, 1.0), "{total}");
    // Same seed, same numbers; another seed, other numbers.
    assert_eq!(r, shapley_values(&c, &facts, &cfg).unwrap());
    let other = shapley_values(&c, &facts, &ShapleyConfig { seed: 7, ..cfg }).unwrap();
    assert_ne!(r.values, other.values);
    assert!(matches!(
        shapley_values(&c, &facts, &ShapleyConfig { samples: 0, ..cfg }),
        Err(ExplainError::NoSamples)
    ));
    // Lowering the exact limit forces sampling for a small formula too.
    let small = shapley_values(
        &and(has("a"), has("b")),
        &ctx(&[("a", "1"), ("b", "1")]),
        &ShapleyConfig {
            exact_limit: 1,
            ..cfg
        },
    )
    .unwrap();
    assert!(!small.exact);
}

#[test]
fn undecidable_atoms_and_oversized_conditions_are_errors() {
    let c = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    assert!(matches!(
        shapley_values(&c, &ctx(&[]), &ShapleyConfig::default()),
        Err(ExplainError::Undetermined { .. })
    ));
    let mut big = has("k0");
    for i in 1..70 {
        big = and(big, has(&format!("k{i}")));
    }
    assert!(matches!(
        shapley_values(&big, &ctx(&[]), &ShapleyConfig::default()),
        Err(ExplainError::TooManyAtoms { count: 70, .. })
    ));
    let mut deep = has("x");
    for _ in 0..150 {
        deep = Condition::Not(Box::new(deep));
    }
    assert!(matches!(
        shapley_values(&deep, &ctx(&[]), &ShapleyConfig::default()),
        Err(ExplainError::TooDeep(_))
    ));
}

#[test]
fn explain_condition_counts_and_orders_features() {
    let mut explainer = LegalAiExplainer::new();
    let c = and(
        Condition::age(ComparisonOp::GreaterOrEqual, 18),
        or(has("student"), has("veteran")),
    );
    let facts = ctx(&[("age", "30"), ("student", "yes"), ("veteran", "yes")]);
    let e = explainer
        .explain_condition(&c, &facts, &ShapleyConfig::default())
        .unwrap();
    assert_eq!(explainer.explain_count(), 1);
    assert_eq!(e.decision, "condition holds");
    assert_eq!(e.confidence, 1.0);
    assert_eq!(e.top_features.len(), 3);
    assert_eq!(e.top_features[0].feature_name, "age >= 18");
    assert!(close(e.top_features[0].importance_score, 2.0 / 3.0));
    assert!(
        e.top_features
            .iter()
            .all(|f| f.contribution == Contribution::Positive)
    );
    assert!(
        e.reasoning_trace[0].contains("value 0.000000; outcome 1; sum of Shapley values 1.000000")
    );
    // A blocking atom is Negative under the uniform baseline.
    let cfg = ShapleyConfig {
        baseline: Baseline::Uniform,
        ..ShapleyConfig::default()
    };
    let e = explainer
        .explain_condition(&and(has("a"), has("b")), &ctx(&[("a", "1")]), &cfg)
        .unwrap();
    assert_eq!(e.decision, "condition does not hold");
    let blocking = e
        .top_features
        .iter()
        .find(|f| f.feature_name == "has_attribute(b)")
        .unwrap();
    assert_eq!(blocking.contribution, Contribution::Negative);
    assert_eq!(explainer.explain_count(), 2);
    // Neutral under AllFalse.
    let e = explainer
        .explain_condition(
            &and(has("a"), has("b")),
            &ctx(&[("a", "1")]),
            &ShapleyConfig::default(),
        )
        .unwrap();
    assert!(
        e.top_features
            .iter()
            .all(|f| f.contribution == Contribution::Neutral)
    );
}

#[test]
fn counterfactual_flips_the_cheapest_atom() {
    let c = and(
        Condition::age(ComparisonOp::GreaterOrEqual, 18),
        Condition::income(ComparisonOp::LessThan, 30000),
    );
    let facts = ctx(&[("age", "30"), ("income", "40000")]);
    let cf = minimal_counterfactual(&c, &facts).unwrap();
    assert!(!cf.original && cf.flipped);
    assert_eq!(cf.changes.len(), 1);
    assert_eq!(cf.changes[0].attribute.as_deref(), Some("income"));
    assert_eq!(cf.changes[0].new_value.as_deref(), Some("29999"));
    assert!(close(cf.cost, (40000.0 - 29999.0) / 40000.0));
    // The suggested facts really satisfy the condition.
    let mut attrs = HashMap::new();
    attrs.insert("age".to_string(), "30".to_string());
    attrs.insert("income".to_string(), "29999".to_string());
    assert_eq!(c.evaluate(&AttributeBasedContext::new(attrs)), Ok(true));
    // Both failing: both must change.
    let both = minimal_counterfactual(&c, &ctx(&[("age", "10"), ("income", "40000")])).unwrap();
    assert_eq!(both.changes.len(), 2);
}

#[test]
fn counterfactual_prefers_the_smaller_change_among_alternatives() {
    let c = or(
        Condition::age(ComparisonOp::GreaterOrEqual, 65),
        has("veteran"),
    );
    let cf = minimal_counterfactual(&c, &ctx(&[("age", "40")])).unwrap();
    assert_eq!(cf.changes.len(), 1);
    assert_eq!(cf.changes[0].new_value.as_deref(), Some("65"));
    assert!(close(cf.cost, 25.0 / 40.0));
    // A holding condition is flipped by breaking it.
    let holds = minimal_counterfactual(&has("a"), &ctx(&[("a", "1")])).unwrap();
    assert!(holds.original && !holds.flipped);
    assert_eq!(holds.changes[0].new_value, None);
    // Strict thresholds: age > 65 needs 66; age <= 17 flips age >= 18.
    let gt = minimal_counterfactual(
        &Condition::age(ComparisonOp::GreaterThan, 65),
        &ctx(&[("age", "60")]),
    )
    .unwrap();
    assert_eq!(gt.changes[0].new_value.as_deref(), Some("66"));
    let lt = minimal_counterfactual(
        &Condition::age(ComparisonOp::GreaterOrEqual, 18),
        &ctx(&[("age", "30")]),
    )
    .unwrap();
    assert_eq!(lt.changes[0].new_value.as_deref(), Some("17"));
}

#[test]
fn contradictory_atoms_have_no_counterfactual() {
    // Both atoms read "age": no single age makes age >= 18 AND age < 10 true.
    let c = and(
        Condition::age(ComparisonOp::GreaterOrEqual, 18),
        Condition::age(ComparisonOp::LessThan, 10),
    );
    assert_eq!(
        minimal_counterfactual(&c, &ctx(&[("age", "30")])),
        Err(ExplainError::NoCounterfactual)
    );
    // Unknown age: undetermined, not a made-up change.
    assert!(matches!(
        minimal_counterfactual(&c, &ctx(&[])),
        Err(ExplainError::Undetermined { .. })
    ));
}
