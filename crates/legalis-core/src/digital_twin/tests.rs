use super::*;
use crate::EffectType;

fn state_with(timestamp: u64, pairs: &[(&str, &str)]) -> EntityState {
    let mut s = EntityState::new();
    s.timestamp = timestamp;
    for (k, v) in pairs {
        s.set_attribute((*k).to_string(), (*v).to_string());
    }
    s
}

fn effect(ty: EffectType, what: &str, params: &[(&str, &str)]) -> Effect {
    let mut e = Effect::new(ty, what);
    for (k, v) in params {
        e.parameters.insert((*k).to_string(), (*v).to_string());
    }
    e
}

#[test]
fn grant_sets_and_revoke_removes() {
    // 0.1.6: the effect was only logged; the state never changed.
    let mut twin = LegalDigitalTwin::new_at("t", "Individual", 100);
    twin.try_apply_effect_at("s1".into(), effect(EffectType::Grant, "vote", &[]), 200)
        .unwrap();
    assert_eq!(
        twin.get_current_state().get_attribute("grant.vote"),
        Some(&"true".to_string())
    );
    twin.try_apply_effect_at("s2".into(), effect(EffectType::Revoke, "vote", &[]), 300)
        .unwrap();
    assert_eq!(twin.get_current_state().get_attribute("grant.vote"), None);
    assert_eq!(twin.get_effect_history().len(), 2);
    // The grant is visible exactly while it is in force.
    assert!(
        twin.get_state_at(250)
            .unwrap()
            .get_attribute("grant.vote")
            .is_some()
    );
    assert!(
        twin.get_state_at(150)
            .unwrap()
            .get_attribute("grant.vote")
            .is_none()
    );
}

#[test]
fn obligation_prohibition_status_and_custom() {
    let mut twin = LegalDigitalTwin::new_at("t", "Corp", 0);
    twin.try_apply_effect_at("s".into(), effect(EffectType::Obligation, "file", &[]), 1)
        .unwrap();
    twin.try_apply_effect_at(
        "s".into(),
        effect(EffectType::Prohibition, "emit", &[("value", "strict")]),
        2,
    )
    .unwrap();
    twin.try_apply_effect_at(
        "s".into(),
        effect(EffectType::StatusChange, "x", &[("value", "dissolved")]),
        3,
    )
    .unwrap();
    twin.try_apply_effect_at(
        "s".into(),
        effect(
            EffectType::Custom,
            "x",
            &[("attribute", "tier"), ("value", "gold")],
        ),
        4,
    )
    .unwrap();
    let st = twin.get_current_state();
    assert_eq!(
        st.get_attribute("obligation.file").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        st.get_attribute("prohibition.emit").map(String::as_str),
        Some("strict")
    );
    assert_eq!(
        st.get_attribute("status").map(String::as_str),
        Some("dissolved")
    );
    assert_eq!(st.get_attribute("tier").map(String::as_str), Some("gold"));
}

#[test]
fn monetary_transfer_books_the_balance() {
    let mut twin = LegalDigitalTwin::new_at("t", "Individual", 0);
    twin.try_apply_effect_at(
        "s".into(),
        effect(
            EffectType::MonetaryTransfer,
            "subsidy",
            &[("amount", "10.50")],
        ),
        1,
    )
    .unwrap();
    twin.try_apply_effect_at(
        "s".into(),
        effect(
            EffectType::MonetaryTransfer,
            "fine",
            &[("amount", "3"), ("direction", "debit")],
        ),
        2,
    )
    .unwrap();
    assert_eq!(
        twin.get_current_state()
            .get_attribute("balance")
            .map(String::as_str),
        Some("7.50")
    );
    assert_eq!(
        twin.get_state_at(1)
            .unwrap()
            .get_attribute("balance")
            .map(String::as_str),
        Some("10.50")
    );
}

#[test]
fn effects_that_cannot_apply_change_nothing() {
    let mut twin = LegalDigitalTwin::new_at("t", "Individual", 0);
    let before = twin.history_length();
    let bad = [
        effect(EffectType::MonetaryTransfer, "x", &[]),
        effect(EffectType::MonetaryTransfer, "x", &[("amount", "abc")]),
        effect(EffectType::MonetaryTransfer, "x", &[("amount", "-5")]),
        effect(
            EffectType::MonetaryTransfer,
            "x",
            &[("amount", "5"), ("direction", "sideways")],
        ),
        effect(EffectType::StatusChange, "x", &[]),
        effect(EffectType::Custom, "x", &[]),
        effect(EffectType::Custom, "x", &[("attribute", "a")]),
    ];
    for e in bad {
        assert!(twin.try_apply_effect_at("s".into(), e, 5).is_err());
    }
    assert_eq!(twin.history_length(), before);
    assert!(twin.get_effect_history().is_empty());
    assert!(twin.get_current_state().all_attributes().is_empty());
}

#[test]
fn balance_that_is_not_a_decimal_is_an_error() {
    let mut twin = LegalDigitalTwin::new_at("t", "Individual", 0);
    twin.update_state_at(state_with(1, &[("balance", "lots")]), 1)
        .unwrap();
    let r = twin.try_apply_effect_at(
        "s".into(),
        effect(EffectType::MonetaryTransfer, "x", &[("amount", "1")]),
        2,
    );
    assert!(matches!(
        r,
        Err(TwinError::Effect(EffectApplyError::InvalidBalance { .. }))
    ));
}

#[test]
fn revert_undoes_grant_and_transfer_but_not_status() {
    let mut st = EntityState::new();
    let grant = effect(EffectType::Grant, "vote", &[]);
    apply_effect_to_state(&mut st, &grant).unwrap();
    revert_effect_on_state(&mut st, &grant).unwrap();
    assert!(st.all_attributes().is_empty());
    let pay = effect(EffectType::MonetaryTransfer, "p", &[("amount", "4")]);
    apply_effect_to_state(&mut st, &pay).unwrap();
    revert_effect_on_state(&mut st, &pay).unwrap();
    assert_eq!(st.get_attribute("balance").map(String::as_str), Some("0"));
    let status = effect(EffectType::StatusChange, "s", &[("value", "x")]);
    assert!(matches!(
        revert_effect_on_state(&mut st, &status),
        Err(EffectApplyError::Unsupported(_))
    ));
}

#[test]
fn state_at_is_the_state_in_force() {
    // 0.1.6 stored the replaced state under the replacement time, so a query
    // between two updates returned the wrong state and the current state was
    // never returned.
    let mut twin = LegalDigitalTwin::new_at("t", "Individual", 100);
    twin.update_state_at(state_with(200, &[("v", "1")]), 200)
        .unwrap();
    twin.update_state_at(state_with(300, &[("v", "2")]), 300)
        .unwrap();
    let v = |t: u64| twin.get_state_at(t).map(|s| s.get_attribute("v").cloned());
    assert_eq!(v(99), None);
    assert_eq!(v(100), Some(None));
    assert_eq!(v(199), Some(None));
    assert_eq!(v(200), Some(Some("1".to_string())));
    assert_eq!(v(250), Some(Some("1".to_string())));
    assert_eq!(v(300), Some(Some("2".to_string())));
    assert_eq!(v(10_000), Some(Some("2".to_string())));
    assert_eq!(twin.current_since(), 300);
}

#[test]
fn updates_may_not_go_back_in_time() {
    let mut twin = LegalDigitalTwin::new_at("t", "Individual", 100);
    twin.update_state_at(state_with(200, &[]), 200).unwrap();
    assert_eq!(
        twin.update_state_at(state_with(150, &[]), 150),
        Err(TwinError::TimeRegression {
            current_since: 200,
            given: 150
        })
    );
    assert_eq!(twin.history_length(), 1);
}

#[test]
fn pruned_history_has_no_answer_for_old_times() {
    let mut twin = LegalDigitalTwin::new_at("t", "Individual", 0);
    for i in 1..=4_u64 {
        twin.update_state_at(state_with(i * 10, &[("n", &i.to_string())]), i * 10)
            .unwrap();
    }
    twin.prune_history(2);
    assert!(twin.get_state_at(5).is_none());
    assert_eq!(
        twin.get_state_at(25)
            .and_then(|s| s.get_attribute("n").cloned()),
        Some("2".to_string())
    );
}

#[test]
fn deprecated_apply_effect_still_applies() {
    let mut twin = LegalDigitalTwin::new("t", "Individual");
    #[allow(deprecated)]
    twin.apply_effect("s".into(), effect(EffectType::Grant, "vote", &[]));
    assert!(
        twin.get_current_state()
            .get_attribute("grant.vote")
            .is_some()
    );
}

#[cfg(feature = "serde")]
#[test]
fn serde_round_trip_and_0_1_6_history_is_read() {
    let mut twin = LegalDigitalTwin::new_at("t", "Individual", 100);
    twin.update_state_at(state_with(200, &[("v", "1")]), 200)
        .unwrap();
    let json = serde_json::to_string(&twin).unwrap();
    let back: LegalDigitalTwin = serde_json::from_str(&json).unwrap();
    assert_eq!(back.current_since(), 200);
    assert!(back.get_state_at(150).unwrap().get_attribute("v").is_none());

    // 0.1.6 form: (time of replacement, replaced state), no current_since.
    let legacy = r#"{"id":"t","entity_type":"Individual",
        "current_state":{"attributes":{"v":"2"},"relationships":{},"timestamp":300},
        "state_history":[[200,{"attributes":{},"relationships":{},"timestamp":100}],
                         [300,{"attributes":{"v":"1"},"relationships":{},"timestamp":200}]],
        "effect_history":[],"metadata":{}}"#;
    let old: LegalDigitalTwin = serde_json::from_str(legacy).unwrap();
    assert_eq!(old.current_since(), 300);
    assert!(old.get_state_at(150).unwrap().get_attribute("v").is_none());
    assert_eq!(
        old.get_state_at(250).unwrap().get_attribute("v"),
        Some(&"1".to_string())
    );
    assert_eq!(
        old.get_state_at(999).unwrap().get_attribute("v"),
        Some(&"2".to_string())
    );
}
