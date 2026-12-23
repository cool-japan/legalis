//! `Condition::evaluate_simple` decides every variant or reports why it
//! cannot; before 0.1.7 ten variants evaluated to `true` unconditionally.
//! Each test here passed wrongly on 0.1.6.

use crate::workflows::{ComplianceVerifier, DecisionNode, EligibilityChecker, WorkflowContext};
use crate::*;
use chrono::NaiveDate;
use proptest::prelude::*;
use std::collections::HashMap;

fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<HashMap<_, _>>(),
    )
}

fn date(y: i32, m: u32, d: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(y, m, d)
}

/// One instance of every variant that 0.1.6 evaluated to `true` blindly.
fn formerly_blind() -> Vec<Condition> {
    vec![
        Condition::DateRange {
            start: date(2099, 1, 1),
            end: None,
        },
        Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "JP".into(),
        },
        Condition::EntityRelationship {
            relationship_type: RelationshipType::Employment,
            target_entity_id: Some("acme".into()),
        },
        Condition::duration(ComparisonOp::GreaterOrEqual, 5, DurationUnit::Years),
        Condition::percentage(ComparisonOp::GreaterOrEqual, 25, "ownership"),
        Condition::in_set("status", vec!["active".into()]),
        Condition::composite(
            vec![(
                1.0,
                Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
            )],
            0.5,
        ),
        Condition::threshold(
            vec![("savings".into(), 1.0)],
            ComparisonOp::GreaterOrEqual,
            100.0,
        ),
        Condition::fuzzy("score".into(), vec![(0.0, 0.0), (10.0, 1.0)], 0.5),
        Condition::probabilistic(
            Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
            0.9,
            0.5,
        ),
        Condition::temporal(1000.0, 0, -0.5, ComparisonOp::GreaterOrEqual, 900.0),
        Condition::custom("good character"),
    ]
}

#[test]
fn nothing_undecidable_is_true_or_false() {
    let empty = ctx(&[]);
    for c in formerly_blind() {
        assert!(
            c.evaluate_simple(&empty).is_err(),
            "{c} on an empty context"
        );
        let negated = c.clone().not();
        assert!(
            negated.evaluate_simple(&empty).is_err(),
            "NOT {c} on an empty context"
        );
    }
}

#[test]
fn the_reported_example_is_false_now() {
    let future = Condition::DateRange {
        start: date(2099, 1, 1),
        end: None,
    };
    assert_eq!(
        future.evaluate_simple(&ctx(&[])),
        Err(ConditionError::MissingAttribute {
            key: "current_date".into()
        })
    );
    assert_eq!(
        future.evaluate_simple(&ctx(&[("current_date", "2026-12-23")])),
        Ok(false)
    );
    assert_eq!(
        future.evaluate_simple(&ctx(&[("current_date", "2099-06-01")])),
        Ok(true)
    );
    assert!(matches!(
        future.evaluate_simple(&ctx(&[("current_date", "tomorrow")])),
        Err(ConditionError::TypeMismatch { .. })
    ));
}

#[test]
fn custom_is_an_error_also_under_not() {
    let c = Condition::custom("reasonable person");
    assert!(matches!(
        c.evaluate_simple(&ctx(&[])),
        Err(ConditionError::Custom { .. })
    ));
    // 0.1.6: Ok(false).
    assert!(c.not().evaluate_simple(&ctx(&[])).is_err());
}

#[test]
fn every_variant_is_decided_from_its_attributes() {
    let full = ctx(&[
        ("current_date", "2026-12-23"),
        ("region", "JP"),
        ("relationship", "acme"),
        ("duration_years", "6"),
        ("percentage_ownership", "30"),
        ("status", "active"),
        ("age", "40"),
        ("savings", "99.5"),
        ("score", "7.5"),
        ("current_timestamp", "31557600"), // one Julian year after 0
    ]);
    let expected = [
        false, // DateRange from 2099
        true,  // Geographic JP
        true,  // relationship acme
        true,  // 6 >= 5 years
        true,  // 30 >= 25 %
        true,  // active in {active}
        true,  // composite: 1.0 >= 0.5
        false, // 99.5 >= 100
        true,  // fuzzy 0.75 >= 0.5
        true,  // probabilistic: 0.9 >= 0.5
        false, // 1000 * 0.5^1 = 500 >= 900
    ];
    let conditions = formerly_blind();
    for (c, want) in conditions.iter().zip(expected) {
        assert_eq!(c.evaluate_simple(&full), Ok(want), "{c}");
        // Same meaning as the trait-based evaluator over the same context.
        assert_eq!(c.evaluate(&full), Ok(want), "evaluate: {c}");
    }
    // The last one is Custom: never decidable.
    assert!(conditions[11].evaluate_simple(&full).is_err());
}

#[test]
fn non_member_and_wrong_region_are_false() {
    let c = ctx(&[("status", "revoked"), ("region", "US")]);
    assert_eq!(
        Condition::in_set("status", vec!["active".into()]).evaluate_simple(&c),
        Ok(false)
    );
    assert_eq!(
        Condition::not_in_set("status", vec!["active".into()]).evaluate_simple(&c),
        Ok(true)
    );
    assert_eq!(
        Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "JP".into()
        }
        .evaluate_simple(&c),
        Ok(false)
    );
}

#[test]
fn composite_and_probabilistic_respect_the_context_depth_limit() {
    let mut c = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    for _ in 0..10 {
        c = Condition::composite(vec![(1.0, Box::new(c))], 0.5);
    }
    let shallow = AttributeBasedContext::with_max_depth(
        [("age".to_string(), "20".to_string())]
            .into_iter()
            .collect(),
        5,
    );
    assert!(matches!(
        c.evaluate_simple(&shallow),
        Err(ConditionError::MaxDepthExceeded { max_depth: 5 })
    ));
}

#[test]
fn non_finite_inputs_are_errors() {
    let c = Condition::threshold(vec![("x".into(), 1.0)], ComparisonOp::GreaterOrEqual, 0.0);
    assert!(c.evaluate_simple(&ctx(&[("x", "inf")])).is_err());
    let calc = Condition::calculation("x / y", ComparisonOp::GreaterThan, 0.0);
    assert!(
        calc.evaluate_simple(&ctx(&[("x", "1"), ("y", "0")]))
            .is_err()
    );
}

#[test]
fn fuzzy_with_duplicate_points_is_an_error_not_false() {
    let c = Condition::fuzzy(
        "score".into(),
        vec![(0.0, 0.0), (5.0, 0.2), (5.0, 0.9), (10.0, 1.0)],
        0.1,
    );
    let at = ctx(&[("score", "5")]);
    assert!(c.evaluate_simple(&at).is_err());
    assert!(c.evaluate(&at).is_err());
}

// ---------------------------------------------------------------------------
// The engines built on evaluate_simple
// ---------------------------------------------------------------------------

fn future_statute() -> Statute {
    Statute::new("future", "Applies from 2099", Effect::grant("benefit")).with_precondition(
        Condition::DateRange {
            start: date(2099, 1, 1),
            end: None,
        },
    )
}

#[test]
fn entailment_engine_does_not_apply_a_future_statute() {
    let engine = EntailmentEngine::new(vec![future_statute()]);
    let results = engine.entail(&ctx(&[("current_date", "2026-12-23")]));
    assert!(!results[0].conditions_satisfied);
    let results = engine.entail(&ctx(&[]));
    assert!(!results[0].conditions_satisfied);
    assert!(!results[0].errors.is_empty());
    assert!(engine.entail_satisfied(&ctx(&[])).is_empty());
}

#[test]
fn forward_chaining_does_not_infer_from_undecidable_conditions() {
    let custom = Statute::new("c", "Custom", Effect::grant("x"))
        .with_precondition(Condition::custom("good faith"));
    let engine = ForwardChainingEngine::new(vec![custom, future_statute()]);
    assert!(
        engine
            .infer(&ctx(&[("current_date", "2026-12-23")]), 5)
            .is_empty()
    );
}

#[test]
fn eligibility_checker_reads_all_attributes() {
    let statute = Statute::new("s", "Active members", Effect::grant("benefit"))
        .with_precondition(Condition::in_set("status", vec!["active".into()]));
    let checker = EligibilityChecker::new(vec![statute]);

    let mut revoked = WorkflowContext::new();
    revoked.set_attribute("status", "revoked");
    // 0.1.6: eligible (SetMembership evaluated to true).
    assert!(!checker.check_eligibility(&revoked)[0].is_eligible);

    let mut active = WorkflowContext::new();
    active.set_attribute("status", "active");
    // 0.1.6 passed only age and income to the condition.
    assert!(checker.check_eligibility(&active)[0].is_eligible);

    let unknown = WorkflowContext::new();
    let r = &checker.check_eligibility(&unknown)[0];
    assert!(!r.is_eligible);
    assert_eq!(r.missing_attributes, vec!["status".to_string()]);
}

#[test]
fn compliance_verifier_does_not_assume_a_prohibition_away() {
    let prohibition = Statute::new(
        "no-sale",
        "Sale prohibited to members of a sanctioned set",
        Effect::new(EffectType::Prohibition, "no sale").with_parameter("action", "sell"),
    )
    .with_precondition(Condition::in_set("country", vec!["XX".into()]));
    let verifier = ComplianceVerifier::new(vec![prohibition]);

    let mut sanctioned = WorkflowContext::new();
    sanctioned.set_attribute("country", "XX");
    assert!(!verifier.verify_action("sell", &sanctioned).is_compliant);

    let mut fine = WorkflowContext::new();
    fine.set_attribute("country", "JP");
    assert!(verifier.verify_action("sell", &fine).is_compliant);

    // Country unknown: neither compliant nor a violation.
    let unknown = verifier.verify_action("sell", &WorkflowContext::new());
    assert!(!unknown.is_compliant);
    assert!(unknown.violations.is_empty());
    assert_eq!(unknown.warnings.len(), 1);
}

#[test]
fn decision_tree_branches_on_real_values() {
    let tree = DecisionNode::condition(
        Condition::in_set("status", vec!["active".into()]),
        DecisionNode::outcome("member", None),
        DecisionNode::outcome("non-member", None),
    );
    let mut c = WorkflowContext::new();
    c.set_attribute("status", "revoked");
    // 0.1.6: "member".
    assert_eq!(tree.evaluate(&c), Ok("non-member".to_string()));
    assert!(tree.evaluate(&WorkflowContext::new()).is_err());
}

// ---------------------------------------------------------------------------
// evaluate_simple agrees with evaluate wherever it decides
// ---------------------------------------------------------------------------

fn small_condition() -> impl Strategy<Value = Condition> {
    let op = prop::sample::select(vec![
        ComparisonOp::Equal,
        ComparisonOp::NotEqual,
        ComparisonOp::GreaterThan,
        ComparisonOp::GreaterOrEqual,
        ComparisonOp::LessThan,
        ComparisonOp::LessOrEqual,
    ]);
    let leaf = prop_oneof![
        (op.clone(), 0u32..100).prop_map(|(o, v)| Condition::age(o, v)),
        (op.clone(), 0u32..60).prop_map(|(o, v)| Condition::duration(o, v, DurationUnit::Years)),
        (op.clone(), 0u32..100).prop_map(|(o, v)| Condition::percentage(o, v, "own")),
        prop::sample::select(vec!["a", "b"])
            .prop_map(|s| Condition::in_set("status", vec![s.to_string()])),
        (op.clone(), -50.0f64..50.0).prop_map(|(o, v)| Condition::threshold(
            vec![("x".into(), 2.0)],
            o,
            v
        )),
        (0.0f64..1.0).prop_map(|m| Condition::fuzzy(
            "x".into(),
            vec![(-10.0, 0.0), (10.0, 1.0)],
            m
        )),
        (0i64..3, 0i64..3).prop_map(|(s, e)| Condition::DateRange {
            start: NaiveDate::from_ymd_opt(2026, 1, 1 + s as u32),
            end: NaiveDate::from_ymd_opt(2026, 1, 3 + e as u32),
        }),
        Just(Condition::has_attribute("status")),
        (
            prop::sample::select(vec![RegionType::Country, RegionType::State]),
            prop::sample::select(vec!["US", "CA", "TX"]),
        )
            .prop_map(|(region_type, id)| Condition::Geographic {
                region_type,
                region_id: id.to_string(),
            }),
        (
            prop::sample::select(vec![RelationshipType::Spouse, RelationshipType::Employment]),
            prop::option::of(prop::sample::select(vec!["bob", "acme"])),
        )
            .prop_map(
                |(relationship_type, target)| Condition::EntityRelationship {
                    relationship_type,
                    target_entity_id: target.map(str::to_string),
                }
            ),
    ];
    leaf.prop_recursive(3, 12, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(l, r)| l.and(r)),
            (inner.clone(), inner.clone()).prop_map(|(l, r)| l.or(r)),
            inner.clone().prop_map(Condition::not),
            (inner, 0.0f64..1.0)
                .prop_map(|(c, t)| Condition::composite(vec![(0.7, Box::new(c))], t)),
        ]
    })
}

/// A comma-separated id list as the region and relationship keys hold it.
fn list_value() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(vec!["US", "CA", "TX", "bob", "acme", ""]),
        0..3,
    )
    .prop_map(|ids| ids.join(","))
}

proptest! {
    #[test]
    fn simple_and_trait_evaluation_agree(
        c in small_condition(),
        age in prop::option::of(0u32..100),
        years in prop::option::of(0u32..60),
        x in prop::option::of(-30.0f64..30.0),
        status in prop::option::of(prop::sample::select(vec!["a", "b"])),
        day in prop::option::of(1u32..6),
        region in prop::option::of(list_value()),
        region_country in prop::option::of(list_value()),
        region_state in prop::option::of(list_value()),
        relationship in prop::option::of(list_value()),
        relationship_spouse in prop::option::of(list_value()),
        relationship_employment in prop::option::of(list_value()),
    ) {
        let mut attrs = HashMap::new();
        if let Some(a) = age { attrs.insert("age".to_string(), a.to_string()); }
        if let Some(y) = years { attrs.insert("duration_years".to_string(), y.to_string()); }
        attrs.insert("percentage_own".to_string(), "50".to_string());
        if let Some(v) = x { attrs.insert("x".to_string(), v.to_string()); }
        if let Some(s) = status { attrs.insert("status".to_string(), s.to_string()); }
        if let Some(d) = day { attrs.insert("current_date".to_string(), format!("2026-01-0{d}")); }
        for (key, value) in [
            ("region", region),
            ("region.country", region_country),
            ("region.state", region_state),
            ("relationship", relationship),
            ("relationship.spouse", relationship_spouse),
            ("relationship.employment", relationship_employment),
        ] {
            if let Some(v) = value { attrs.insert(key.to_string(), v); }
        }
        let context = AttributeBasedContext::new(attrs);
        if let Ok(simple) = c.evaluate_simple(&context) {
            prop_assert_eq!(c.evaluate(&context), Ok(simple));
        }
    }
}

#[test]
fn money_calculation_equality_uses_relative_tolerance() {
    // 100000.1 + 200000.2 is 300000.30000000005 in f64, 5.8e-11 away from
    // 300000.3; 0.1.6 compared with an absolute f64::EPSILON and reported
    // "not equal" (and "greater than").
    let context = ctx(&[("first", "100000.1"), ("second", "200000.2")]);
    let calc = |operator, value| Condition::Calculation {
        formula: "first + second".to_string(),
        operator,
        value,
    };
    let equal = calc(ComparisonOp::Equal, 300_000.3);
    assert_eq!(equal.evaluate_simple(&context), Ok(true));
    assert_eq!(equal.evaluate(&context), Ok(true));
    assert_eq!(
        calc(ComparisonOp::NotEqual, 300_000.3).evaluate_simple(&context),
        Ok(false)
    );
    assert_eq!(
        calc(ComparisonOp::GreaterThan, 300_000.3).evaluate_simple(&context),
        Ok(false)
    );
    assert_eq!(
        calc(ComparisonOp::LessOrEqual, 300_000.3).evaluate_simple(&context),
        Ok(true)
    );
    // A one-cent difference is still a difference.
    assert_eq!(
        calc(ComparisonOp::Equal, 300_000.31).evaluate_simple(&context),
        Ok(false)
    );
}

#[test]
fn region_and_relationship_read_typed_lists_like_evaluate() {
    // Review finding: evaluate_simple read only the untyped key, by exact
    // string equality, and ignored the type.
    let spouse_bob = Condition::EntityRelationship {
        relationship_type: RelationshipType::Spouse,
        target_entity_id: Some("bob".into()),
    };
    let c = ctx(&[("relationship", "bob"), ("relationship.employment", "acme")]);
    // (a) Fail-open before: Ok(true). The spouse list is absent, so both
    // evaluators leave the condition undecided (`evaluate` answered
    // `Ok(false)` before review wave 3a).
    assert_eq!(
        spouse_bob.evaluate(&c),
        Err(crate::EvaluationError::MissingContext {
            description: "relationships of type Spouse".into()
        })
    );
    assert_eq!(
        spouse_bob.evaluate_simple(&c),
        Err(ConditionError::MissingAttribute {
            key: "relationship.spouse".into()
        })
    );
    let c = ctx(&[("relationship.spouse", "carol, bob")]);
    assert_eq!(spouse_bob.evaluate_simple(&c), Ok(true));
    assert_eq!(spouse_bob.evaluate(&c), Ok(true));
    // (b) A comma list in the untyped key.
    let us = Condition::Geographic {
        region_type: RegionType::Country,
        region_id: "US".into(),
    };
    let c = ctx(&[("region", "CA,US")]);
    assert_eq!(us.evaluate(&c), Ok(true));
    assert_eq!(us.evaluate_simple(&c), Ok(true));
    assert_eq!(Condition::not(us.clone()).evaluate_simple(&c), Ok(false));
    // (c) A typed key takes precedence over the untyped one.
    let ca_state = Condition::Geographic {
        region_type: RegionType::State,
        region_id: "CA".into(),
    };
    let c = ctx(&[("region", "TX"), ("region.state", "CA")]);
    assert_eq!(ca_state.evaluate(&c), Ok(true));
    assert_eq!(ca_state.evaluate_simple(&c), Ok(true));
    // No list at all: missing, never false.
    assert_eq!(
        us.evaluate_simple(&ctx(&[])),
        Err(ConditionError::MissingAttribute {
            key: "region".into()
        })
    );
}

#[test]
fn money_sized_integers_compare_exactly_in_both_engines() {
    // Review finding: a relative tolerance of 1e-9 made these false.
    let calc = |formula: &str, operator, value| Condition::Calculation {
        formula: formula.to_string(),
        operator,
        value,
    };
    let c = ctx(&[("income", "1000000001"), ("capital", "10000000005")]);
    let above = calc("income", ComparisonOp::GreaterThan, 1_000_000_000.0);
    assert_eq!(above.evaluate_simple(&c), Ok(true));
    assert_eq!(above.evaluate(&c), Ok(true));
    let equal = calc("income", ComparisonOp::Equal, 1_000_000_000.0);
    assert_eq!(equal.evaluate_simple(&c), Ok(false));
    let capital = calc("capital", ComparisonOp::GreaterThan, 10_000_000_000.0);
    assert_eq!(capital.evaluate_simple(&c), Ok(true));
    // Companies Act art. 2(6): liabilities of 20,000,000,000 yen or more.
    let large = Condition::threshold(
        vec![("liabilities".into(), 1.0)],
        ComparisonOp::GreaterOrEqual,
        2e10,
    );
    let short = ctx(&[("liabilities", "19999999981")]);
    assert_eq!(large.evaluate_simple(&short), Ok(false));
    assert_eq!(large.evaluate(&short), Ok(false));
    assert_eq!(
        large.evaluate_simple(&ctx(&[("liabilities", "20000000000")])),
        Ok(true)
    );
}
