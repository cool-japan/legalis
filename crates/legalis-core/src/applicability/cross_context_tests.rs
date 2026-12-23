//! One set of facts must give the same [`Applicability`] through every
//! attribute-backed context, and a region or relationship that a context
//! does not know must leave a statute undetermined.

use super::*;
use crate::autonomous_agents::{ComplianceMonitorAgent, ViolationKind};
use crate::oracle::{OracleContext, OracleRegistry};
use crate::workflows::WorkflowContext;
use crate::{
    AttributeBasedContext, BasicEntity, ComparisonOp, DefaultValueContext, Effect, EffectType,
    FallbackContext, StatuteException,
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

fn state(pairs: &[(&str, &str)]) -> EntityState {
    let mut s = EntityState::new();
    for (k, v) in pairs {
        s.set_attribute(k.to_string(), v.to_string());
    }
    s
}

fn geo(region_type: RegionType, id: &str) -> Condition {
    Condition::Geographic {
        region_type,
        region_id: id.into(),
    }
}

fn rel(relationship_type: RelationshipType, target: Option<&str>) -> Condition {
    Condition::EntityRelationship {
        relationship_type,
        target_entity_id: target.map(str::to_string),
    }
}

fn conditions() -> Vec<Condition> {
    let mut out = vec![
        geo(RegionType::Country, "JP"),
        geo(RegionType::Country, "US"),
        geo(RegionType::State, "Tokyo"),
        geo(RegionType::PostalCode, "100-0001"),
        rel(RelationshipType::Spouse, Some("p-2")),
        rel(RelationshipType::Spouse, Some("p-9")),
        rel(RelationshipType::Spouse, None),
        rel(RelationshipType::Employment, None),
        rel(RelationshipType::ParentChild, Some("kid")),
    ];
    let negated: Vec<Condition> = out
        .iter()
        .map(|c| Condition::Not(Box::new(c.clone())))
        .collect();
    out.extend(negated);
    out
}

fn fact_sets() -> Vec<Vec<(&'static str, &'static str)>> {
    vec![
        vec![],
        vec![("region.country", "JP")],
        vec![("region.country", "JP, US"), ("region.state", "Tokyo")],
        vec![("region", "JP")],
        vec![("region", "US,JP")],
        vec![("region", "JP"), ("region.state", "Tokyo")],
        vec![("region.prefecture", "Tokyo"), ("region", "JP")],
        vec![("relationship.spouse", "p-2")],
        vec![("relationship.spouse", "")],
        vec![("relationship", "p-2")],
        vec![("relationship", "p-9,p-2")],
        vec![
            ("relationship.spouse", "p-2"),
            ("relationship.parent_child", "kid"),
            ("region.city", "Osaka"),
        ],
    ]
}

/// The statute whose single precondition is `condition`.
fn prohibition(condition: Condition) -> Statute {
    Statute::new("p", "P", Effect::new(EffectType::Prohibition, "act")).with_precondition(condition)
}

#[test]
fn every_context_assesses_the_same_facts_alike() {
    for facts in fact_sets() {
        let abc = AttributeBasedContext::new(attrs(&facts));
        let e = entity(&facts);
        let ec = EntityContext::new(&e);
        let st = state(&facts);
        let sc = StateContext::new(&st);
        let mut wf = WorkflowContext::new();
        for (k, v) in &facts {
            wf.set_attribute(k, v);
        }
        for c in conditions() {
            let s = prohibition(c.clone());
            let expected = assess(&s, &abc);
            assert_eq!(assess(&s, &ec), expected, "EntityContext: {c} on {facts:?}");
            assert_eq!(assess(&s, &sc), expected, "StateContext: {c} on {facts:?}");
            assert_eq!(
                assess(&s, &wf),
                expected,
                "WorkflowContext: {c} on {facts:?}"
            );
            // `evaluate` and `evaluate_simple` decide alike, and agree on
            // what they cannot decide.
            match (c.evaluate(&abc), c.evaluate_simple(&abc)) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "{c} on {facts:?}"),
                (Err(_), Err(_)) => {}
                (a, b) => panic!("{c} on {facts:?}: evaluate {a:?}, evaluate_simple {b:?}"),
            }
        }
    }
}

#[test]
fn typed_region_is_read_by_entity_and_state_contexts() {
    let facts = [("region.country", "JP")];
    let s = prohibition(geo(RegionType::Country, "JP"));
    let e = entity(&facts);
    let st = state(&facts);
    assert_eq!(
        assess(&s, &AttributeBasedContext::new(attrs(&facts))),
        Applicability::Applies
    );
    assert_eq!(assess(&s, &EntityContext::new(&e)), Applicability::Applies);
    assert_eq!(assess(&s, &StateContext::new(&st)), Applicability::Applies);

    let list = [("region", "US,JP")];
    let e = entity(&list);
    assert_eq!(assess(&s, &EntityContext::new(&e)), Applicability::Applies);
    let spouse = [("relationship.spouse", "p-2")];
    let e = entity(&spouse);
    let st = state(&spouse);
    for target in [Some("p-2"), None] {
        let s = prohibition(rel(RelationshipType::Spouse, target));
        assert_eq!(assess(&s, &EntityContext::new(&e)), Applicability::Applies);
        assert_eq!(assess(&s, &StateContext::new(&st)), Applicability::Applies);
    }
}

#[test]
fn compliance_monitor_reads_the_typed_region() {
    let mut agent = ComplianceMonitorAgent::new("m".into());
    let found = agent.monitor(
        &entity(&[("region.country", "JP")]),
        &[prohibition(geo(RegionType::Country, "JP"))],
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind(), ViolationKind::ProhibitionApplies);
}

#[test]
fn unknown_region_leaves_a_prohibition_undetermined() {
    let s = prohibition(geo(RegionType::Country, "JP"));
    let empty = AttributeBasedContext::new(HashMap::new());
    assert!(matches!(
        geo(RegionType::Country, "JP").evaluate(&empty),
        Err(EvaluationError::MissingContext { .. })
    ));
    assert!(assess(&s, &empty).is_undetermined());
    let e = entity(&[("age", "30")]);
    assert!(assess(&s, &EntityContext::new(&e)).is_undetermined());
    let st = state(&[]);
    assert!(assess(&s, &StateContext::new(&st)).is_undetermined());
    // Known: only a state is recorded, so the country is unknown.
    let e2 = entity(&[("region.state", "Tokyo")]);
    assert!(assess(&s, &EntityContext::new(&e2)).is_undetermined());

    let mut agent = ComplianceMonitorAgent::new("m".into());
    let found = agent.monitor(&e, std::slice::from_ref(&s));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind(), ViolationKind::Undetermined);
}

#[test]
fn negated_unknown_relationship_is_undetermined() {
    let grant =
        Statute::new("g", "G", Effect::new(EffectType::Grant, "benefit")).with_precondition(
            Condition::Not(Box::new(rel(RelationshipType::Spouse, None))),
        );
    let empty = AttributeBasedContext::new(HashMap::new());
    assert!(assess(&grant, &empty).is_undetermined());
    let e = entity(&[]);
    assert!(assess(&grant, &EntityContext::new(&e)).is_undetermined());
    let st = EntityState::new();
    assert!(assess(&grant, &StateContext::new(&st)).is_undetermined());
    // A relationship map entry for another type does not decide this one.
    let mut st2 = EntityState::new();
    st2.add_relationship("Employment".into(), "acme".into());
    assert!(assess(&grant, &StateContext::new(&st2)).is_undetermined());
    // Known: no spouse is listed.
    let known = AttributeBasedContext::new(attrs(&[("relationship.spouse", "")]));
    assert_eq!(assess(&grant, &known), Applicability::Applies);
}

#[test]
fn unknown_exception_region_is_undetermined() {
    let grant = Statute::new("g", "G", Effect::new(EffectType::Grant, "benefit"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
        .with_exception(StatuteException::new(
            "xx",
            "residents of XX",
            geo(RegionType::Country, "XX"),
        ));
    let facts = [("age", "30")];
    assert!(assess(&grant, &AttributeBasedContext::new(attrs(&facts))).is_undetermined());
    let e = entity(&facts);
    assert!(assess(&grant, &EntityContext::new(&e)).is_undetermined());
    let st = state(&facts);
    assert!(assess(&grant, &StateContext::new(&st)).is_undetermined());
    let known = AttributeBasedContext::new(attrs(&[("age", "30"), ("region.country", "JP")]));
    assert_eq!(assess(&grant, &known), Applicability::Applies);
}

#[test]
fn wrapping_contexts_keep_unknown_unknown() {
    let empty = AttributeBasedContext::new(HashMap::new());
    let jp = AttributeBasedContext::new(attrs(&[("region.country", "JP")]));
    let us = AttributeBasedContext::new(attrs(&[("region.country", "US")]));
    let c = geo(RegionType::Country, "JP");
    let missing =
        |r: Result<bool, EvaluationError>| matches!(r, Err(EvaluationError::MissingContext { .. }));

    let defaults = DefaultValueContext::new(&empty, HashMap::new());
    assert!(missing(c.evaluate(&defaults)));
    assert!(missing(c.evaluate(&FallbackContext::new(&empty, &empty))));
    assert_eq!(c.evaluate(&FallbackContext::new(&empty, &jp)), Ok(true));
    assert_eq!(c.evaluate(&FallbackContext::new(&us, &jp)), Ok(true));
    assert_eq!(c.evaluate(&FallbackContext::new(&us, &us)), Ok(false));
    // One context knows the region is elsewhere, the other does not know.
    assert!(missing(c.evaluate(&FallbackContext::new(&us, &empty))));

    assert!(missing(c.evaluate(&WorkflowContext::new())));
    let oracle = OracleContext::new("e", OracleRegistry::new());
    assert!(missing(c.evaluate(&oracle)));
    assert!(missing(
        rel(RelationshipType::Spouse, None).evaluate(&oracle)
    ));
    // Through `assess`, which wraps unsized contexts.
    let dyn_ctx: &dyn EvaluationContext = &empty;
    assert!(assess(&prohibition(c), dyn_ctx).is_undetermined());
}
