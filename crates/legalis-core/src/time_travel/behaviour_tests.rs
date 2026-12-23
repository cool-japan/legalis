use super::*;
use crate::event_sourcing::EventType;
use crate::{Effect, EffectType};

fn ev(id: &str, ts: u64, ty: EventType) -> LegalEvent {
    let mut e = LegalEvent::new(id, "e1", ty);
    e.timestamp = ts;
    e
}

fn attr(key: &str, old: Option<&str>, new: &str) -> EventType {
    EventType::AttributeChanged {
        key: key.into(),
        old_value: old.map(String::from),
        new_value: new.into(),
    }
}

fn rel(kind: &str, target: &str) -> EventType {
    EventType::RelationshipEstablished {
        relationship_type: kind.into(),
        target_id: target.into(),
    }
}

fn dissolve(kind: &str, target: &str) -> EventType {
    EventType::RelationshipDissolved {
        relationship_type: kind.into(),
        target_id: target.into(),
    }
}

#[test]
fn dissolved_relationship_is_absent_at_a_later_time() {
    // 0.1.6 ignored RelationshipDissolved.
    let mut d = TimeTravelDebugger::new();
    d.record_event(ev("1", 10, rel("spouse", "p2")));
    d.record_event(ev("2", 20, dissolve("spouse", "p2")));
    let at15 = d.reconstruct_state_at("e1", 15).unwrap();
    assert_eq!(
        at15.get_relationships("spouse"),
        Some(&vec!["p2".to_string()])
    );
    let at25 = d.reconstruct_state_at("e1", 25).unwrap();
    assert!(at25.get_relationships("spouse").is_none());
}

#[test]
fn effects_change_the_reconstructed_state() {
    let mut d = TimeTravelDebugger::new();
    let grant = Effect::new(EffectType::Grant, "vote");
    d.record_event(ev(
        "1",
        10,
        EventType::EffectGranted {
            effect: grant.clone(),
        },
    ));
    d.record_event(ev("2", 20, EventType::EffectRevoked { effect: grant }));
    assert!(
        d.reconstruct_state_at("e1", 15)
            .unwrap()
            .get_attribute("grant.vote")
            .is_some()
    );
    assert!(
        d.reconstruct_state_at("e1", 25)
            .unwrap()
            .get_attribute("grant.vote")
            .is_none()
    );
}

#[test]
fn events_after_the_time_are_not_applied() {
    let mut d = TimeTravelDebugger::new();
    d.record_event(ev("1", 10, attr("age", None, "25")));
    d.record_event(ev("2", 30, attr("age", Some("25"), "26")));
    assert_eq!(
        d.reconstruct_state_at("e1", 20)
            .unwrap()
            .get_attribute("age"),
        Some(&"25".to_string())
    );
    assert_eq!(
        d.reconstruct_state_at("e1", 30)
            .unwrap()
            .get_attribute("age"),
        Some(&"26".to_string())
    );
}

#[test]
fn no_data_is_an_error_not_an_empty_state() {
    // 0.1.6 returned Ok(empty state).
    let mut d = TimeTravelDebugger::new();
    assert!(matches!(
        d.reconstruct_state_at("e1", 100),
        Err(TimeTravelError::ReconstructionFailed(_))
    ));
    d.record_event(ev("1", 50, attr("a", None, "1")));
    assert!(matches!(
        d.reconstruct_state_at("e1", 10),
        Err(TimeTravelError::ReconstructionFailed(_))
    ));
}

#[test]
fn contradicting_events_are_reported() {
    let mut d = TimeTravelDebugger::new();
    d.record_event(ev("1", 10, dissolve("spouse", "p2")));
    assert!(matches!(
        d.reconstruct_state_at("e1", 20),
        Err(TimeTravelError::ReconstructionFailed(_))
    ));
    let mut d = TimeTravelDebugger::new();
    d.record_event(ev("1", 10, attr("a", None, "1")));
    d.record_event(ev("2", 11, attr("a", Some("9"), "2")));
    assert!(d.reconstruct_state_at("e1", 20).is_err());
    let mut d = TimeTravelDebugger::new();
    let s = Effect::new(EffectType::StatusChange, "s");
    d.record_event(ev("1", 10, EventType::EffectGranted { effect: s }));
    assert!(d.reconstruct_state_at("e1", 20).is_err());
}

#[test]
fn snapshot_store_is_used_as_the_starting_point() {
    let mut d = TimeTravelDebugger::new();
    d.record_event(ev("1", 10, rel("spouse", "p2")));
    d.record_event(ev("2", 20, attr("age", None, "30")));
    d.snapshot_entity("e1", "snap-1").unwrap();
    assert_eq!(d.snapshot_store().snapshot_count("e1"), 1);
    d.record_event(ev("3", 40, dissolve("spouse", "p2")));
    // Same answer through the snapshot as without it.
    let s30 = d.reconstruct_state_at("e1", 30).unwrap();
    assert_eq!(s30.get_attribute("age"), Some(&"30".to_string()));
    assert!(s30.get_relationships("spouse").is_some());
    let s50 = d.reconstruct_state_at("e1", 50).unwrap();
    assert!(s50.get_relationships("spouse").is_none());
    assert_eq!(s50.get_attribute("age"), Some(&"30".to_string()));
    // A time before the snapshot ignores it.
    let s15 = d.reconstruct_state_at("e1", 15).unwrap();
    assert!(s15.get_attribute("age").is_none());
    // Proof that the snapshot is read: a snapshot with different content wins.
    let mut fake = crate::event_sourcing::StateSnapshot::new("fake", "e1", 1);
    fake.timestamp = 25;
    fake.set_attribute("age".into(), "99".into());
    d.snapshot_store.save(fake);
    let s30 = d.reconstruct_state_at("e1", 30).unwrap();
    assert_eq!(s30.get_attribute("age"), Some(&"99".to_string()));
}

#[test]
fn snapshot_of_an_entity_without_events_fails() {
    let mut d = TimeTravelDebugger::new();
    assert!(d.snapshot_entity("e1", "s").is_err());
}

#[test]
fn comparison_reports_relationship_changes() {
    // 0.1.6: changed_relationships was always empty.
    let mut a = EntityState::new();
    a.add_relationship("spouse".into(), "p2".into());
    a.add_relationship("employer".into(), "acme".into());
    let mut b = EntityState::new();
    b.add_relationship("employer".into(), "acme".into());
    b.add_relationship("employer".into(), "globex".into());
    let c = StateComparison::compare(a, b, 1, 2);
    assert_eq!(c.change_count(), 2);
    assert!(c.changed_relationships.iter().any(|r| matches!(
        r,
        RelationshipChange::Removed { relationship_type, target_id }
            if relationship_type == "spouse" && target_id == "p2"
    )));
    assert!(c.changed_relationships.iter().any(|r| matches!(
        r,
        RelationshipChange::Added { relationship_type, target_id }
            if relationship_type == "employer" && target_id == "globex"
    )));
    assert!(!c.is_identical());
}

#[test]
fn debugger_state_at_uses_twin_then_events() {
    let mut d = TimeTravelDebugger::new();
    d.track(crate::digital_twin::LegalDigitalTwin::new_at(
        "e1",
        "Individual",
        100,
    ));
    d.record_event(ev("1", 10, attr("age", None, "25")));
    // Before the twin existed the events answer.
    assert_eq!(
        d.get_state_at("e1", 50).unwrap().get_attribute("age"),
        Some(&"25".to_string())
    );
    // At and after the twin's creation its (empty) state is in force.
    assert!(
        d.get_state_at("e1", 150)
            .unwrap()
            .get_attribute("age")
            .is_none()
    );
}
