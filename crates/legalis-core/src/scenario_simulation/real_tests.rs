//! Tests of statute evaluation and full comparison (0.1.7).

use super::*;
use crate::applicability::NotApplicableReason;
use crate::clock::FixedClock;
use crate::{ComparisonOp, Condition, EffectType, RelationshipType};

fn simulator() -> ScenarioSimulator {
    let clock = FixedClock::from_unix_seconds(1_700_000_000).expect("instant");
    let mut sim = ScenarioSimulator::new().with_clock(Arc::new(clock));
    let mut twin = LegalDigitalTwin::new("p1", "Individual");
    let mut state = EntityState::new();
    state.timestamp = 1_717_200_000; // 2024-06-01
    state.set_attribute("age".into(), "40".into());
    state.set_attribute("income".into(), "30000".into());
    twin.update_state(state);
    sim.add_twin(twin);
    sim
}

fn low_income_credit() -> Statute {
    Statute::new(
        "credit",
        "Low income credit",
        Effect::new(EffectType::Grant, "tax credit"),
    )
    .with_precondition(Condition::income(ComparisonOp::LessThan, 50_000))
}

fn scenario(id: &str, income: &str) -> Scenario {
    let mut s = Scenario::new(id);
    s.add_parameter(SimulationParameter::Attribute {
        key: "income".into(),
        value: income.into(),
    });
    s.add_statute(low_income_credit());
    s
}

#[test]
fn income_scenario_toggles_eligibility() {
    let mut sim = simulator();
    let poor = sim.simulate("p1", &scenario("low", "20000")).expect("sim");
    assert_eq!(poor.effects.len(), 1);
    assert_eq!(poor.timestamp, 1_700_000_000);
    // 0.1.6 returned the effect of every statute without evaluating it.
    let rich = sim.simulate("p1", &scenario("high", "90000")).expect("sim");
    assert!(rich.effects.is_empty());
    let detailed = sim
        .simulate_detailed("p1", &scenario("high", "90000"))
        .expect("sim");
    assert_eq!(
        detailed.statutes,
        vec![StatuteOutcome::NotApplicable {
            statute_id: "credit".into(),
            reason: NotApplicableReason::PreconditionFalse { index: 0 },
        }]
    );
}

#[test]
fn undecidable_statute_fails_simulate_and_is_reported_in_detail() {
    let mut sim = simulator();
    let mut s = Scenario::new("custom");
    s.add_statute(low_income_credit());
    s.add_statute(
        Statute::new("judge", "Judge", Effect::new(EffectType::Grant, "x"))
            .with_precondition(Condition::custom("good character")),
    );
    let err = sim.simulate("p1", &s).expect_err("undecidable");
    assert!(err.to_string().contains("judge"), "{err}");
    let detailed = sim.simulate_detailed("p1", &s).expect("sim");
    assert_eq!(detailed.applied_ids(), vec!["credit"]);
    assert_eq!(detailed.undetermined().len(), 1);
    assert_eq!(detailed.result.effects.len(), 1);
}

#[test]
fn relationships_and_time_come_from_the_simulated_state() {
    let mut sim = simulator();
    let spouse_benefit = Statute::new("spouse", "Spouse", Effect::new(EffectType::Grant, "s"))
        .with_precondition(Condition::EntityRelationship {
            relationship_type: RelationshipType::Spouse,
            target_entity_id: None,
        });
    let in_2030 = Statute::new("y2030", "2030", Effect::new(EffectType::Grant, "t"))
        .with_precondition(Condition::DateRange {
            start: chrono::NaiveDate::from_ymd_opt(2030, 1, 1),
            end: None,
        });
    let mut s = Scenario::new("married-2030");
    s.add_statute(spouse_benefit.clone());
    s.add_statute(in_2030.clone());
    // A state that records no spouse relationship does not decide the
    // spouse benefit (before review wave 3a it was read as "no spouse").
    let unknown = sim.simulate("p1", &s).expect_err("undecided");
    assert!(unknown.to_string().contains("spouse"), "{unknown}");
    s.add_parameter(SimulationParameter::Relationship {
        relationship_type: "Spouse".into(),
        target_id: "p2".into(),
    });
    s.add_parameter(SimulationParameter::Timestamp(1_893_456_000)); // 2030-01-01
    let both = sim.simulate("p1", &s).expect("sim");
    assert_eq!(both.effects.len(), 2);
}

#[test]
fn comparison_reports_added_removed_relationships_and_effects() {
    let mut a = EntityState::new();
    a.set_attribute("income".into(), "20000".into());
    a.set_attribute("old".into(), "x".into());
    a.add_relationship("Spouse".into(), "p2".into());
    let mut b = EntityState::new();
    b.set_attribute("income".into(), "90000".into());
    b.set_attribute("new".into(), "y".into());
    b.add_relationship("Employment".into(), "acme".into());
    let credit = Effect::new(EffectType::Grant, "tax credit");
    let fine = Effect::new(EffectType::MonetaryTransfer, "surtax");
    let r1 = SimulationResult::success_at("s1".into(), "p".into(), vec![credit.clone()], a, 0);
    let r2 = SimulationResult::success_at("s2".into(), "p".into(), vec![fine.clone()], b, 0);
    let c = SimulationComparison::compare(vec![r1, r2]);
    let d = c.changes();
    // 0.1.6 reported only the changed income.
    assert_eq!(d.len(), 7, "{d:?}");
    assert!(matches!(&d[0], StateChange::AttributeChanged { key, .. } if key == "income"));
    assert!(
        matches!(&d[1], StateChange::AttributeAdded { key, value } if key == "new" && value == "y")
    );
    assert!(matches!(&d[2], StateChange::AttributeRemoved { key, .. } if key == "old"));
    assert!(
        matches!(&d[3], StateChange::RelationshipAdded { relationship_type, .. } if relationship_type == "Employment")
    );
    assert!(
        matches!(&d[4], StateChange::RelationshipRemoved { target_id, .. } if target_id == "p2")
    );
    assert!(matches!(&d[5], StateChange::EffectAdded { effect } if *effect == fine));
    assert!(matches!(&d[6], StateChange::EffectRemoved { effect } if *effect == credit));
    // The 0.1.6 field keeps the kinds its enum can express (review
    // finding: new variants on StateDifference break exhaustive matches).
    let old = &c.differences;
    assert_eq!(old.len(), 3, "{old:?}");
    assert!(matches!(&old[0], StateDifference::AttributeChanged { key, .. } if key == "income"));
    assert!(matches!(&old[1], StateDifference::RelationshipAdded { .. }));
    assert!(matches!(
        &old[2],
        StateDifference::RelationshipRemoved { .. }
    ));
}
