use super::*;
use crate::{
    AttributeBasedContext, BasicEntity, ComparisonOp, Effect, EffectType, StatuteException,
    TemporalValidity,
};
use std::collections::HashMap;

fn attrs(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn entity(pairs: &[(&str, &str)]) -> BasicEntity {
    let mut e = BasicEntity::new();
    for (k, v) in pairs {
        e.set_attribute(k, v.to_string());
    }
    e
}

fn all_kinds() -> Vec<Condition> {
    vec![
        Condition::age(ComparisonOp::GreaterOrEqual, 18),
        Condition::income(ComparisonOp::LessThan, 50_000),
        Condition::has_attribute("citizen"),
        Condition::attribute_equals("status", "active"),
        Condition::DateRange {
            start: NaiveDate::from_ymd_opt(2024, 1, 1),
            end: NaiveDate::from_ymd_opt(2024, 12, 31),
        },
        Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "JP".into(),
        },
        Condition::EntityRelationship {
            relationship_type: RelationshipType::Spouse,
            target_entity_id: Some("p2".into()),
        },
        Condition::EntityRelationship {
            relationship_type: RelationshipType::Spouse,
            target_entity_id: None,
        },
        Condition::ResidencyDuration {
            operator: ComparisonOp::GreaterOrEqual,
            months: 12,
        },
        Condition::duration(ComparisonOp::GreaterOrEqual, 5, DurationUnit::Years),
        Condition::percentage(ComparisonOp::GreaterOrEqual, 25, "ownership"),
        Condition::in_set("status", vec!["active".into(), "pending".into()]),
        Condition::matches_pattern("status", "act"),
        Condition::calculation("income * 0.2", ComparisonOp::GreaterThan, 5000.0),
        Condition::Temporal {
            base_value: 100.0,
            reference_time: 0,
            rate: 0.0,
            operator: ComparisonOp::Equal,
            target_value: 100.0,
        },
        Condition::custom("needs a judge"),
    ]
}

/// The entity adapter must answer exactly as `AttributeBasedContext` does
/// for the same attributes (it copies its conventions).
#[test]
fn entity_context_agrees_with_attribute_based_context() {
    let fact_sets: Vec<Vec<(&str, &str)>> = vec![
        vec![],
        vec![
            ("age", "30"),
            ("income", "40000"),
            ("citizen", "yes"),
            ("status", "active"),
            ("current_date", "2024-06-01"),
            ("current_timestamp", "1717200000"),
            ("region", "JP"),
            ("relationship", "p2"),
            ("residency_months", "24"),
            ("duration_years", "6"),
            ("percentage_ownership", "30"),
        ],
        vec![
            ("age", "17"),
            ("income", "90000"),
            ("status", "retired"),
            ("current_date", "2025-02-01"),
            ("region", "US"),
            ("relationship", "p9"),
            ("residency_months", "3"),
            ("duration_years", "1"),
            ("percentage_ownership", "5"),
        ],
        vec![("age", "not a number"), ("current_date", "June 1st")],
    ];
    for facts in fact_sets {
        let abc = AttributeBasedContext::new(attrs(&facts));
        let e = entity(&facts);
        let ec = EntityContext::new(&e);
        for c in all_kinds() {
            assert_eq!(c.evaluate(&abc), c.evaluate(&ec), "{c} on {facts:?}");
        }
    }
}

fn statute() -> Statute {
    Statute::new("s", "S", Effect::new(EffectType::Prohibition, "p"))
        .with_precondition(Condition::age(ComparisonOp::LessThan, 21))
        .with_precondition(Condition::has_attribute("buying_alcohol"))
}

#[test]
fn applies_when_all_preconditions_hold() {
    let ctx = AttributeBasedContext::new(attrs(&[("age", "18"), ("buying_alcohol", "y")]));
    assert_eq!(assess(&statute(), &ctx), Applicability::Applies);
}

#[test]
fn false_precondition_settles_even_with_undecided_one() {
    // Age unknown (undecided), but the second precondition is false.
    let ctx = AttributeBasedContext::new(attrs(&[]));
    assert_eq!(
        assess(&statute(), &ctx),
        Applicability::DoesNotApply(NotApplicableReason::PreconditionFalse { index: 1 })
    );
}

#[test]
fn undecided_precondition_is_undetermined() {
    let ctx = AttributeBasedContext::new(attrs(&[("buying_alcohol", "y")]));
    let a = assess(&statute(), &ctx);
    assert!(a.is_undetermined(), "{a:?}");
    let custom = Statute::new("c", "C", Effect::new(EffectType::Grant, "g"))
        .with_precondition(Condition::custom("reasonable"));
    assert!(assess(&custom, &ctx).is_undetermined());
}

#[test]
fn exception_blocks_and_undecided_exception_is_undetermined() {
    let s = statute().with_exception(StatuteException::new(
        "parent",
        "with a parent",
        Condition::attribute_equals("accompanied_by", "parent"),
    ));
    let ctx = AttributeBasedContext::new(attrs(&[
        ("age", "18"),
        ("buying_alcohol", "y"),
        ("accompanied_by", "parent"),
    ]));
    assert_eq!(
        assess(&s, &ctx),
        Applicability::DoesNotApply(NotApplicableReason::ExceptionApplies {
            exception_id: "parent".into()
        })
    );
    let s2 = statute().with_exception(StatuteException::new(
        "judge",
        "judge says so",
        Condition::custom("judge"),
    ));
    let ctx2 = AttributeBasedContext::new(attrs(&[("age", "18"), ("buying_alcohol", "y")]));
    assert!(assess(&s2, &ctx2).is_undetermined());
}

#[test]
fn temporal_validity_is_checked() {
    let validity = TemporalValidity::new()
        .with_effective_date(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap_or_default());
    let s = statute().with_temporal_validity(validity);
    let before = AttributeBasedContext::new(attrs(&[
        ("age", "18"),
        ("buying_alcohol", "y"),
        ("current_date", "2024-12-31"),
    ]));
    assert!(matches!(
        assess(&s, &before),
        Applicability::DoesNotApply(NotApplicableReason::NotInForce { .. })
    ));
    let after = AttributeBasedContext::new(attrs(&[
        ("age", "18"),
        ("buying_alcohol", "y"),
        ("current_date", "2025-01-01"),
    ]));
    assert_eq!(assess(&s, &after), Applicability::Applies);
    let undated = AttributeBasedContext::new(attrs(&[("age", "18"), ("buying_alcohol", "y")]));
    assert!(assess(&s, &undated).is_undetermined());
}

#[test]
fn state_context_reads_relationships_and_time() {
    let mut state = EntityState::new();
    state.timestamp = 1_717_200_000; // 2024-06-01T00:00:00Z
    state.add_relationship("Spouse".into(), "p2".into());
    state.add_relationship("parent_child".into(), "kid".into());
    let ctx = StateContext::new(&state);
    assert!(ctx.check_relationship(RelationshipType::Spouse, Some("p2")));
    assert!(!ctx.check_relationship(RelationshipType::Spouse, Some("p3")));
    assert!(ctx.check_relationship(RelationshipType::ParentChild, None));
    assert!(!ctx.check_relationship(RelationshipType::Employment, None));
    assert_eq!(ctx.get_current_timestamp(), Some(1_717_200_000));
    assert_eq!(ctx.get_current_date(), NaiveDate::from_ymd_opt(2024, 6, 1));
    state.set_attribute("current_date".into(), "2030-01-02".into());
    let ctx = StateContext::new(&state);
    assert_eq!(ctx.get_current_date(), NaiveDate::from_ymd_opt(2030, 1, 2));
}
