#![allow(clippy::unwrap_used)]

use super::*;
use crate::{AttributeBasedContext, ComparisonOp, Effect, StatuteException, TemporalValidity};
use chrono::NaiveDate;
use proptest::prelude::*;
use std::collections::HashMap;

fn age(op: ComparisonOp, v: u32) -> Condition {
    Condition::age(op, v)
}

fn statute(id: &str, pre: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, Effect::grant("Benefit"));
    s.preconditions = pre;
    s
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

#[test]
fn stricter_age_does_not_subsume_looser_age() {
    let a21 = statute("a21", vec![age(ComparisonOp::GreaterOrEqual, 21)]);
    let a18 = statute("a18", vec![age(ComparisonOp::GreaterOrEqual, 18)]);
    assert!(!a21.subsumes(&a18));
    assert!(a18.subsumes(&a21));
    assert!(a21.is_subsumed_by(&a18));
    match check_subsumption(&a21, &a18).unwrap() {
        Subsumption::DoesNotSubsume(NotSubsumedReason::Counterexample(text)) => {
            // Age 18 to 20 is a counterexample (the representative is 18, 19 or 20).
            assert!(text.contains("Age"), "{text}");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn equal_counts_with_unrelated_conditions_do_not_subsume() {
    // 0.1.6 compared only the number of preconditions.
    let a = statute("a", vec![Condition::has_attribute("citizen")]);
    let b = statute("b", vec![Condition::has_attribute("resident")]);
    assert!(!a.subsumes(&b));
    assert!(!b.subsumes(&a));
}

#[test]
fn conjunction_of_more_conditions_is_subsumed() {
    let general = statute("g", vec![age(ComparisonOp::GreaterOrEqual, 18)]);
    let specific = statute(
        "s",
        vec![
            age(ComparisonOp::GreaterOrEqual, 30),
            Condition::income(ComparisonOp::LessThan, 50_000),
        ],
    );
    assert!(general.subsumes(&specific));
    assert!(!specific.subsumes(&general));
}

#[test]
fn no_preconditions_subsumes_everything_with_the_same_effect() {
    let general = statute("g", vec![]);
    let specific = statute("s", vec![age(ComparisonOp::GreaterOrEqual, 21)]);
    assert!(general.subsumes(&specific));
    assert!(!specific.subsumes(&general));
    assert!(general.subsumes(&general.clone()));
}

#[test]
fn exceptions_narrow_where_a_statute_applies() {
    let plain = statute("plain", vec![age(ComparisonOp::GreaterOrEqual, 18)]);
    let with_exception = statute("exc", vec![age(ComparisonOp::GreaterOrEqual, 18)])
        .with_exception(StatuteException::new(
            "seniors",
            "not for 65+",
            age(ComparisonOp::GreaterOrEqual, 65),
        ));
    assert!(plain.subsumes(&with_exception));
    assert!(!with_exception.subsumes(&plain));
}

#[test]
fn periods_of_validity_must_nest() {
    let mut long = statute("long", vec![]);
    long.temporal_validity = TemporalValidity::new()
        .with_effective_date(date(2020, 1, 1))
        .with_expiry_date(date(2030, 12, 31));
    let mut short = statute("short", vec![]);
    short.temporal_validity = TemporalValidity::new()
        .with_effective_date(date(2021, 1, 1))
        .with_expiry_date(date(2025, 12, 31));
    let unbounded = statute("unbounded", vec![]);
    assert!(long.subsumes(&short));
    assert!(!short.subsumes(&long));
    assert!(unbounded.subsumes(&long));
    assert!(!long.subsumes(&unbounded));
}

#[test]
fn effect_and_jurisdiction_are_checked() {
    let a = statute("a", vec![]);
    let mut other_effect = statute("b", vec![age(ComparisonOp::GreaterOrEqual, 30)]);
    other_effect.effect = Effect::grant("Benefit").with_parameter("amount", "500");
    assert_eq!(
        check_subsumption(&a, &other_effect).unwrap(),
        Subsumption::DoesNotSubsume(NotSubsumedReason::DifferentEffect)
    );
    let jp = statute("jp", vec![]).with_jurisdiction("JP");
    let fr = statute("fr", vec![age(ComparisonOp::GreaterOrEqual, 30)]).with_jurisdiction("FR");
    assert_eq!(
        check_subsumption(&jp, &fr).unwrap(),
        Subsumption::DoesNotSubsume(NotSubsumedReason::DifferentJurisdiction)
    );
    // A statute without a jurisdiction is not limited to one.
    assert!(a.subsumes(&fr));
}

#[test]
fn undecidable_conditions_are_reported_not_guessed() {
    let pattern = Condition::Pattern {
        attribute: "name".to_string(),
        pattern: "x".to_string(),
        negated: false,
    };
    let a = statute("a", vec![pattern.clone()]);
    let b = statute("b", vec![pattern, age(ComparisonOp::GreaterOrEqual, 18)]);
    assert!(matches!(
        check_subsumption(&a, &b),
        Err(SubsumptionError::Undecidable(_))
    ));
    assert!(!a.subsumes(&b));
}

#[test]
fn custom_conditions_are_uninterpreted_propositions() {
    let c = Condition::Custom {
        description: "good character".to_string(),
    };
    let a = statute("a", vec![c.clone()]);
    let b = statute("b", vec![c, age(ComparisonOp::GreaterOrEqual, 18)]);
    assert!(a.subsumes(&b));
    assert!(!b.subsumes(&a));
}

// ---- property test against an exhaustive brute force ----

fn op_strategy() -> impl Strategy<Value = ComparisonOp> {
    prop_oneof![
        Just(ComparisonOp::Equal),
        Just(ComparisonOp::NotEqual),
        Just(ComparisonOp::GreaterThan),
        Just(ComparisonOp::GreaterOrEqual),
        Just(ComparisonOp::LessThan),
        Just(ComparisonOp::LessOrEqual),
    ]
}

fn atom_strategy() -> impl Strategy<Value = Condition> {
    prop_oneof![
        (op_strategy(), 0u32..=120).prop_map(|(op, v)| Condition::age(op, v)),
        (op_strategy(), 0u64..=120).prop_map(|(op, v)| Condition::income(op, v)),
    ]
}

fn condition_strategy() -> impl Strategy<Value = Condition> {
    atom_strategy().prop_recursive(2, 6, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| a.and(b)),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| a.or(b)),
            inner.prop_map(|a| Condition::Not(Box::new(a))),
        ]
    })
}

fn statute_strategy() -> impl Strategy<Value = Statute> {
    (
        proptest::collection::vec(condition_strategy(), 0..3),
        proptest::collection::vec(atom_strategy(), 0..2),
    )
        .prop_map(|(pre, exc)| {
            let mut s = statute("p", pre);
            for (i, c) in exc.into_iter().enumerate() {
                s = s.with_exception(StatuteException::new(format!("e{i}"), "", c));
            }
            s
        })
}

/// Applies under the definition of `applicability::assess`, evaluated in
/// an attribute context.
fn applies(s: &Statute, ctx: &AttributeBasedContext) -> bool {
    s.preconditions.iter().all(|c| c.evaluate(ctx) == Ok(true))
        && s.exceptions
            .iter()
            .all(|e| e.condition.evaluate(ctx) == Ok(false))
}

/// Every age and income in 0..=200 (all constants are at most 120, so
/// larger values behave like 200), the extremes and the absent value.
fn brute_force_subsumes(general: &Statute, specific: &Statute) -> bool {
    let ages: Vec<Option<String>> = (0u32..=200)
        .chain([u32::MAX])
        .map(|v| Some(v.to_string()))
        .chain([None])
        .collect();
    let incomes: Vec<Option<String>> = (0u64..=200)
        .chain([u64::MAX])
        .map(|v| Some(v.to_string()))
        .chain([None])
        .collect();
    for a in &ages {
        for i in &incomes {
            let mut attrs = HashMap::new();
            if let Some(a) = a {
                attrs.insert("age".to_string(), a.clone());
            }
            if let Some(i) = i {
                attrs.insert("income".to_string(), i.clone());
            }
            let ctx = AttributeBasedContext::new(attrs);
            if applies(specific, &ctx) && !applies(general, &ctx) {
                return false;
            }
        }
    }
    true
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    #[test]
    fn subsumption_agrees_with_brute_force(a in statute_strategy(), b in statute_strategy()) {
        let decided = check_subsumption(&a, &b).unwrap().holds();
        prop_assert_eq!(decided, brute_force_subsumes(&a, &b));
    }
}
