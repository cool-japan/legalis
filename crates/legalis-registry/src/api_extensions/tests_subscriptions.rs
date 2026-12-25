//! Subscribers receive the events their filter matches, and only those.

use super::*;
use chrono::TimeZone;
use legalis_core::{Effect, EffectType, Statute};
use std::sync::RwLock;

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 7, 1, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn registered(id: &str) -> SubscriptionEvent {
    SubscriptionEvent::StatuteRegistered {
        statute_id: id.to_string(),
        timestamp: at(),
    }
}

fn filter() -> SubscriptionFilter {
    SubscriptionFilter {
        statute_ids: None,
        jurisdictions: None,
        tags: None,
        event_types: None,
    }
}

fn registry() -> Arc<RwLock<StatuteRegistry>> {
    let mut registry = StatuteRegistry::new();
    for (id, jurisdiction, tag) in [("jp-1", "JP", "tax"), ("us-1", "US", "labor")] {
        let mut entry = StatuteEntry::new(
            Statute::new(id, id, Effect::new(EffectType::Grant, "grant")),
            jurisdiction,
        );
        entry.tags.push(tag.to_string());
        assert!(registry.register(entry).is_ok());
    }
    Arc::new(RwLock::new(registry))
}

#[test]
fn a_subscriber_receives_matching_events_only() {
    let manager = SubscriptionManager::new();
    let only_a = manager
        .subscribe_channel(SubscriptionFilter {
            statute_ids: Some(vec!["a".to_string()]),
            ..filter()
        })
        .unwrap_or_else(|e| panic!("{e}"));
    let deletions = manager
        .subscribe_channel(SubscriptionFilter {
            event_types: Some(vec!["statute_deleted".to_string()]),
            ..filter()
        })
        .unwrap_or_else(|e| panic!("{e}"));
    let everything = manager
        .subscribe_channel(filter())
        .unwrap_or_else(|e| panic!("{e}"));

    let report = manager.publish_with_report(registered("a"));
    assert_eq!(report.delivered, 2);
    assert_eq!(report.filtered_out, 1);
    manager.publish(registered("b"));
    manager.publish(SubscriptionEvent::StatuteDeleted {
        statute_id: "b".to_string(),
        timestamp: at(),
    });

    let ids = |events: Vec<SubscriptionEvent>| -> Vec<(String, &'static str)> {
        events
            .iter()
            .map(|e| {
                (
                    match e {
                        SubscriptionEvent::StatuteRegistered { statute_id, .. }
                        | SubscriptionEvent::StatuteUpdated { statute_id, .. }
                        | SubscriptionEvent::StatuteDeleted { statute_id, .. }
                        | SubscriptionEvent::StatusChanged { statute_id, .. } => statute_id.clone(),
                    },
                    subscriptions::event_type(e),
                )
            })
            .collect()
    };
    assert_eq!(
        ids(only_a.drain()),
        vec![("a".to_string(), "StatuteRegistered")]
    );
    assert_eq!(
        ids(deletions.drain()),
        vec![("b".to_string(), "StatuteDeleted")]
    );
    assert_eq!(everything.drain().len(), 3);
    assert_eq!(manager.get_published_events().len(), 3);
}

#[test]
fn jurisdiction_and_tag_filters_need_an_attribute_source() {
    let manager = SubscriptionManager::new();
    let by_jurisdiction = SubscriptionFilter {
        jurisdictions: Some(vec!["JP".to_string()]),
        ..filter()
    };
    let refused = manager.subscribe_channel(by_jurisdiction.clone());
    assert!(refused.is_err_and(|e| e.is_not_configured()));

    let manager = SubscriptionManager::new().with_attribute_source(registry());
    let japan = manager
        .subscribe_channel(by_jurisdiction)
        .unwrap_or_else(|e| panic!("{e}"));
    let labor = manager
        .subscribe_channel(SubscriptionFilter {
            tags: Some(vec!["labor".to_string()]),
            ..filter()
        })
        .unwrap_or_else(|e| panic!("{e}"));
    manager.publish(registered("jp-1"));
    manager.publish(registered("us-1"));
    let report = manager.publish_with_report(registered("unknown"));
    assert_eq!(report.undecided, 2);
    assert_eq!(japan.drain().len(), 1);
    assert_eq!(labor.drain().len(), 1);
}

#[test]
fn unknown_event_types_are_refused_and_full_queues_drop() {
    let manager = SubscriptionManager::new();
    let typo = manager.subscribe_channel(SubscriptionFilter {
        event_types: Some(vec!["StatuteRegistred".to_string()]),
        ..filter()
    });
    assert!(typo.is_err());

    let small = manager
        .subscribe_channel_with_capacity(filter(), 2)
        .unwrap_or_else(|e| panic!("{e}"));
    for id in ["a", "b", "c"] {
        manager.publish(registered(id));
    }
    assert_eq!(manager.dropped_events(small.id()), Some(1));
    assert_eq!(small.drain().len(), 2);

    let id = small.id();
    drop(small);
    manager.publish(registered("d"));
    assert_eq!(
        manager.dropped_events(id),
        None,
        "a closed subscriber is removed"
    );
    assert_eq!(manager.subscription_count(), 0);
}
