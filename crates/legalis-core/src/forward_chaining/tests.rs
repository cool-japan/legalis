use super::*;
use crate::{ComparisonOp, Effect, ForwardChainingEngine, StatuteException};

fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

fn grant(id: &str, params: &[(&str, &str)]) -> Statute {
    let effect = params
        .iter()
        .fold(Effect::grant(id), |e, (k, v)| e.with_parameter(*k, *v));
    Statute::new(id, id, effect)
}

#[test]
fn derived_facts_enable_later_statutes_with_provenance() {
    // 0.1.6 never added derived facts and returned depends_on = [].
    let a = grant("a", &[("resident", "true")])
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let b = grant("b", &[("voter", "yes")]).with_precondition(Condition::has_attribute("resident"));
    let c = grant("c", &[]).with_precondition(Condition::AttributeEquals {
        key: "voter".into(),
        value: "yes".into(),
    });
    // Listed in reverse so that each pass fires one statute.
    let engine = ForwardChainingEngine::new(vec![c, b, a]);
    let out = engine.run(&ctx(&[("age", "30")]), 10);
    let ids: Vec<&str> = out.steps.iter().map(|s| s.statute_id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c"]);
    assert_eq!(out.steps[0].depends_on, Vec::<usize>::new());
    assert_eq!(out.steps[1].depends_on, vec![0]);
    assert_eq!(out.steps[2].depends_on, vec![1]);
    assert_eq!(out.facts.get("voter").map(String::as_str), Some("yes"));
    assert_eq!(out.derived_by.get("resident"), Some(&0));
    assert!(out.saturated);
    assert_eq!(out.passes, 4);
    // Too few passes: not saturated, and the last statute has not fired.
    let short = engine.run(&ctx(&[("age", "30")]), 2);
    assert_eq!(short.steps.len(), 2);
    assert!(!short.saturated);
}

#[test]
fn conflicting_assertions_are_reported_not_overwritten() {
    let a = grant("a", &[("status", "approved")]);
    let b = grant("b", &[("status", "rejected")]);
    let out = ForwardChainingEngine::new(vec![a, b]).run(&ctx(&[]), 5);
    assert_eq!(
        out.facts.get("status").map(String::as_str),
        Some("approved")
    );
    assert_eq!(
        out.conflicts,
        vec![FactConflict {
            statute_id: "b".into(),
            step: 1,
            key: "status".into(),
            existing: "approved".into(),
            asserted: "rejected".into(),
        }]
    );
    // A base fact is kept too.
    let base = ForwardChainingEngine::new(vec![grant("a", &[("status", "approved")])])
        .run(&ctx(&[("status", "pending")]), 5);
    assert_eq!(
        base.facts.get("status").map(String::as_str),
        Some("pending")
    );
    assert_eq!(base.conflicts.len(), 1);
}

#[test]
fn exceptions_validity_and_undetermined_statutes() {
    let with_exception = grant("x", &[("x", "1")]).with_exception(StatuteException::new(
        "minors",
        "not for minors",
        Condition::age(ComparisonOp::LessThan, 18),
    ));
    let needs_income =
        grant("y", &[]).with_precondition(Condition::income(ComparisonOp::LessThan, 10));
    let engine = ForwardChainingEngine::new(vec![with_exception, needs_income]);
    let minor = engine.run(&ctx(&[("age", "12")]), 5);
    assert!(minor.steps.is_empty());
    assert_eq!(minor.undetermined.len(), 1);
    assert_eq!(minor.undetermined[0].0, "y");
    let unknown_age = engine.run(&ctx(&[]), 5);
    let ids: Vec<&str> = unknown_age
        .undetermined
        .iter()
        .map(|(id, _)| id.as_str())
        .collect();
    assert_eq!(ids, ["x", "y"]);
    let adult = engine.run(&ctx(&[("age", "40"), ("income", "5")]), 5);
    assert_eq!(adult.steps.len(), 2);
    assert!(adult.undetermined.is_empty());
}

#[test]
fn referenced_keys_follow_the_evaluate_simple_conventions() {
    let mut keys = BTreeSet::new();
    let c = Condition::Calculation {
        formula: "tax_rate * income + 2".into(),
        operator: ComparisonOp::GreaterThan,
        value: 1.0,
    }
    .and(Condition::Not(Box::new(Condition::Percentage {
        operator: ComparisonOp::GreaterOrEqual,
        value: 25,
        context: "ownership".into(),
    })));
    referenced_keys(&c, &mut keys);
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    assert_eq!(keys, ["income", "percentage_ownership", "tax_rate"]);
}

#[test]
fn region_and_relationship_conditions_refer_to_their_typed_lists() {
    let mut keys = BTreeSet::new();
    let c = Condition::Geographic {
        region_type: crate::RegionType::PostalCode,
        region_id: "100-0001".into(),
    }
    .and(Condition::EntityRelationship {
        relationship_type: crate::RelationshipType::ParentChild,
        target_entity_id: None,
    });
    referenced_keys(&c, &mut keys);
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "region",
            "region.postal_code",
            "relationship",
            "relationship.parent_child"
        ]
    );
}

#[test]
fn a_later_fact_that_defeats_an_earlier_conclusion_is_reported() {
    // A fires first (nobody is convicted yet); B then asserts `convicted`,
    // which makes A's exception hold.
    let a = grant("a", &[("licence", "granted")]).with_exception(StatuteException::new(
        "convicted",
        "not after a conviction",
        Condition::has_attribute("convicted"),
    ));
    let b = grant("b", &[("convicted", "yes")]);
    let out = ForwardChainingEngine::new(vec![a.clone(), b.clone()]).run(&ctx(&[]), 5);
    assert_eq!(out.steps.len(), 2);
    assert_eq!(out.invalidated.len(), 1);
    assert_eq!(out.invalidated[0].0, 0);
    // In the other order A never fires, and nothing is invalidated.
    let out = ForwardChainingEngine::new(vec![b, a]).run(&ctx(&[]), 5);
    assert_eq!(out.steps.len(), 1);
    assert!(out.invalidated.is_empty());
}
