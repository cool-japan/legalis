//! Tests for `AttributeBasedContext` typed region / relationship / formula
//! checks and for `StatuteRegistry::find_conflicts`.

use crate::{
    AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, EvaluationContext,
    RegionType, RelationshipType, Statute, StatuteRegistry, TemporalValidity,
};
use chrono::NaiveDate;
use std::collections::HashMap;

fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect::<HashMap<_, _>>(),
    )
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap_or_default()
}

#[test]
fn region_types_are_distinguished() {
    // 0.1.6 ignored the region type: State=CA and Country=CA were the same.
    let c = ctx(&[("region.state", "CA"), ("region.country", "US, CA")]);
    assert!(c.check_geographic(RegionType::State, "CA"));
    assert!(c.check_geographic(RegionType::Country, "CA"));
    assert!(c.check_geographic(RegionType::Country, "US"));
    assert!(!c.check_geographic(RegionType::State, "US"));
    assert!(!c.check_geographic(RegionType::City, "CA"));
    let only_state = ctx(&[("region.state", "CA")]);
    assert!(!only_state.check_geographic(RegionType::Country, "CA"));
    assert!(only_state.check_geographic(RegionType::State, "CA"));
}

#[test]
fn postal_code_uses_snake_case_key() {
    let c = ctx(&[("region.postal_code", "94105")]);
    assert!(c.check_geographic(RegionType::PostalCode, "94105"));
    assert!(!c.check_geographic(RegionType::District, "94105"));
}

#[test]
fn untyped_region_is_read_only_without_typed_keys() {
    let legacy = ctx(&[("region", "CA")]);
    assert!(legacy.check_geographic(RegionType::State, "CA"));
    assert!(legacy.check_geographic(RegionType::Country, "CA"));
    let typed = ctx(&[("region", "CA"), ("region.state", "NY")]);
    assert!(!typed.check_geographic(RegionType::Country, "CA"));
    assert!(typed.check_geographic(RegionType::State, "NY"));
}

#[test]
fn relationship_types_are_distinguished() {
    let c = ctx(&[
        ("relationship.spouse", "p2"),
        ("relationship.employment", "acme,globex"),
    ]);
    assert!(c.check_relationship(RelationshipType::Spouse, Some("p2")));
    assert!(!c.check_relationship(RelationshipType::Employment, Some("p2")));
    assert!(c.check_relationship(RelationshipType::Employment, Some("globex")));
    assert!(c.check_relationship(RelationshipType::Employment, None));
    assert!(!c.check_relationship(RelationshipType::Guardian, None));
    assert!(!c.check_relationship(RelationshipType::Spouse, Some("acme")));
    let empty = ctx(&[("relationship.guardian", " ")]);
    assert!(!empty.check_relationship(RelationshipType::Guardian, None));
}

#[test]
fn untyped_relationship_is_legacy_fallback() {
    let legacy = ctx(&[("relationship", "p2")]);
    assert!(legacy.check_relationship(RelationshipType::Spouse, Some("p2")));
    assert!(legacy.check_relationship(RelationshipType::Employment, None));
    assert!(!legacy.check_relationship(RelationshipType::Spouse, Some("p3")));
}

#[test]
fn conditions_use_typed_checks() {
    let cond = Condition::Geographic {
        region_type: RegionType::Country,
        region_id: "CA".into(),
    };
    // Only the state is recorded: the country is unknown, not "not CA"
    // (it read as `Some(false)` before review wave 3a).
    let state_only = ctx(&[("region.state", "CA")]);
    assert!(matches!(
        cond.evaluate(&state_only),
        Err(crate::EvaluationError::MissingContext { .. })
    ));
    let other_country = ctx(&[("region.country", "US")]);
    assert_eq!(cond.evaluate(&other_country).ok(), Some(false));
    let country = ctx(&[("region.country", "CA")]);
    assert_eq!(cond.evaluate(&country).ok(), Some(true));
}

#[test]
fn formula_evaluates_through_the_context() {
    let c = ctx(&[("income", "6000")]);
    assert_eq!(c.evaluate_formula("income * 0.2"), Some(1200.0));
    assert_eq!(c.evaluate_formula("income * missing"), None);
    assert_eq!(c.evaluate_formula("income /"), None);
    // Calculation through Condition::evaluate (0.1.6: always an error).
    let calc = Condition::calculation("income * 0.2", ComparisonOp::GreaterOrEqual, 1000.0);
    assert_eq!(calc.evaluate(&c).ok(), Some(true));
    let low = ctx(&[("income", "4000")]);
    assert_eq!(calc.evaluate(&low).ok(), Some(false));
}

fn statute(id: &str, ty: EffectType, what: &str, conds: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, Effect::new(ty, what));
    for c in conds {
        s = s.with_precondition(c);
    }
    s
}

fn registry(statutes: Vec<Statute>) -> StatuteRegistry {
    let mut r = StatuteRegistry::new();
    for s in statutes {
        r.add(s);
    }
    r
}

#[test]
fn disjoint_age_ranges_are_not_conflicts() {
    // 0.1.6 flagged any same-effect-type pair with different descriptions.
    let adults = statute(
        "adults",
        EffectType::Grant,
        "Vote",
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
    );
    let minors = statute(
        "minors",
        EffectType::Revoke,
        "Vote",
        vec![Condition::age(ComparisonOp::LessThan, 18)],
    );
    assert!(
        registry(vec![adults, minors])
            .find_conflicts(date(2025, 1, 1))
            .is_empty()
    );
}

#[test]
fn overlapping_contradictory_effects_are_conflicts() {
    let grant = statute(
        "g",
        EffectType::Grant,
        "Vote",
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
    );
    let revoke = statute(
        "r",
        EffectType::Revoke,
        "Vote",
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 21)],
    );
    let r = registry(vec![grant, revoke]);
    let found = r.find_conflicts(date(2025, 1, 1));
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].0.id.as_str(), found[0].1.id.as_str()), ("g", "r"));
}

#[test]
fn same_effect_type_different_descriptions_is_not_a_conflict() {
    let a = statute(
        "a",
        EffectType::Grant,
        "Vote",
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
    );
    let b = statute(
        "b",
        EffectType::Grant,
        "Drive",
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 16)],
    );
    assert!(
        registry(vec![a, b])
            .find_conflicts(date(2025, 1, 1))
            .is_empty()
    );
}

#[test]
fn statutes_not_in_force_are_ignored() {
    let grant = statute("g", EffectType::Grant, "Vote", vec![]);
    let mut revoke = statute("r", EffectType::Revoke, "Vote", vec![]);
    revoke.temporal_validity = TemporalValidity::new().with_effective_date(date(2030, 1, 1));
    let r = registry(vec![grant, revoke]);
    assert!(r.find_conflicts(date(2025, 1, 1)).is_empty());
    assert_eq!(r.find_conflicts(date(2031, 1, 1)).len(), 1);
}

#[test]
fn undecided_overlap_is_reported_separately() {
    let grant = statute(
        "g",
        EffectType::Grant,
        "Vote",
        vec![Condition::calculation(
            "income * 2",
            ComparisonOp::GreaterThan,
            1.0,
        )],
    );
    let revoke = statute("r", EffectType::Revoke, "Vote", vec![]);
    let r = registry(vec![grant, revoke]);
    let report = r.analyze_conflicts(date(2025, 1, 1));
    assert!(report.conflicts.is_empty());
    assert_eq!(report.undecided.len(), 1);
}
