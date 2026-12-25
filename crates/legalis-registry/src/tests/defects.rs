//! Regression tests for the registry defects fixed in 0.1.7: `update`
//! dropping state, pagination panics, panicking lock durations, unarchive
//! losing entries and history, recursive dependency walks, and the injected
//! clock.

use super::super::*;
use chrono::TimeZone;
use legalis_core::clock::{Clock, FixedClock};
use legalis_core::{Effect, EffectType};
use std::time::Duration;

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "grant"))
}

fn fixed_clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0)
            .single()
            .unwrap_or(DateTime::<Utc>::MIN_UTC),
    ))
}

#[test]
fn update_keeps_every_field_the_update_does_not_cover() {
    let clock = fixed_clock();
    let mut registry = StatuteRegistry::new().with_clock(clock.clone());
    let effective = Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    let expiry = Utc
        .with_ymd_and_hms(2030, 1, 1, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    let entry = StatuteEntry::new(statute("s-1", "Original"), "JP")
        .with_status(StatuteStatus::Active)
        .with_effective_date(effective)
        .with_expiry_date(expiry)
        .with_amends("s-0")
        .with_supersedes("s-old")
        .with_metadata("source", "gazette")
        .with_tag("civil")
        .with_reference("s-2");
    let registry_id = entry.registry_id;
    let created_at = entry.created_at;
    registry.register(entry).expect("register");
    assert_eq!(registry.list_active().len(), 1);

    clock.advance(chrono::Duration::hours(1));
    let version = registry
        .update("s-1", statute("s-1", "Amended"))
        .expect("update");
    assert_eq!(version, 2);

    let updated = registry.get_uncached("s-1").expect("present").clone();
    assert_eq!(updated.statute.title, "Amended");
    assert_eq!(updated.status, StatuteStatus::Active, "status was reset");
    assert_eq!(
        updated.registry_id, registry_id,
        "registry id was regenerated"
    );
    assert_eq!(updated.effective_date, Some(effective));
    assert_eq!(updated.expiry_date, Some(expiry));
    assert_eq!(updated.amends.as_deref(), Some("s-0"));
    assert_eq!(updated.supersedes, vec!["s-old".to_string()]);
    assert_eq!(
        updated.metadata.get("source").map(String::as_str),
        Some("gazette")
    );
    assert_eq!(updated.created_at, created_at);
    assert_eq!(updated.tags, vec!["civil".to_string()]);
    assert_eq!(updated.references, vec!["s-2".to_string()]);
    assert_eq!(updated.modified_at, clock.now());
    // Still active and listed after the update.
    assert_eq!(registry.list_active().len(), 1);
    // The old version is intact.
    let v1 = registry.get_version("s-1", 1).expect("v1");
    assert_eq!(v1.statute.title, "Original");
}

#[test]
fn update_refuses_a_statute_filed_under_another_key() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("s-1", "A"), "JP"))
        .expect("register");
    let err = registry.update("s-1", statute("s-2", "B"));
    assert!(matches!(err, Err(RegistryError::InvalidOperation(_))));
    assert_eq!(registry.latest_version("s-1"), Some(1));
    assert!(
        registry
            .get_uncached("s-1")
            .is_some_and(|e| e.statute.title == "A")
    );
}

#[test]
fn pagination_with_zero_or_huge_values_never_panics() {
    let mut registry = StatuteRegistry::new();
    for i in 0..5 {
        registry
            .register(StatuteEntry::new(statute(&format!("s-{i}"), "t"), "JP"))
            .expect("register");
    }
    // per_page = 0 through the constructor and through the public field.
    let page = registry.list_paged(Pagination::new(0, 0));
    assert_eq!(page.per_page, 1);
    assert_eq!(page.len(), 1);
    assert_eq!(page.total_pages, 5);
    let literal = Pagination {
        page: 0,
        per_page: 0,
    };
    assert_eq!(literal.limit(), 1);
    let page = registry.search_paged(&SearchQuery::new(), literal);
    assert_eq!(page.total_pages, 5);

    // Offsets that would overflow saturate past the end.
    let far = Pagination {
        page: usize::MAX,
        per_page: usize::MAX,
    };
    assert_eq!(far.offset(), usize::MAX);
    let page = registry.list_paged(far);
    assert!(page.is_empty());
    assert!(!page.has_next());
    assert_eq!(page.first_item_number(), 0);
    let _ = far.next();
    let result: PagedResult<u8> = PagedResult::new(vec![1], usize::MAX, usize::MAX, 3);
    assert_eq!(result.first_item_number(), usize::MAX);
    assert_eq!(result.last_item_number(), usize::MAX);
    assert!(result.next_page().is_none());
    let empty: PagedResult<u8> = PagedResult::new(Vec::new(), 0, 0, 0);
    assert_eq!(empty.total_pages, 0);
}

#[test]
fn huge_lock_durations_do_not_panic() {
    use realtime::{EditingLock, LockManager};
    // Accepted by chrono::Duration::from_std, but `now + huge` overflows.
    let huge = Duration::from_secs(1 << 50);
    let lock = EditingLock::exclusive("s".into(), "alice".into(), huge);
    assert_eq!(lock.expires_at, DateTime::<Utc>::MAX_UTC);
    let lock = EditingLock::shared("s".into(), "bob".into(), Duration::MAX);
    assert_eq!(lock.expires_at, DateTime::<Utc>::MAX_UTC);

    let now = Utc
        .with_ymd_and_hms(2026, 4, 1, 9, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    assert!(EditingLock::try_exclusive_at("s".into(), "a".into(), huge, now).is_err());
    assert!(EditingLock::try_shared_at("s".into(), "a".into(), Duration::MAX, now).is_err());
    let mut ok =
        EditingLock::try_exclusive_at("s".into(), "a".into(), Duration::from_secs(60), now)
            .expect("fits");
    assert_eq!(ok.expires_at, now + chrono::Duration::seconds(60));
    assert!(ok.try_extend(huge).is_err());
    assert_eq!(ok.expires_at, now + chrono::Duration::seconds(60));
    ok.extend(huge);
    assert_eq!(ok.expires_at, DateTime::<Utc>::MAX_UTC);

    let manager = LockManager::new().with_default_duration(huge);
    assert!(
        manager
            .acquire_exclusive("s".into(), "alice".into())
            .is_err()
    );
    assert!(manager.acquire_shared("s".into(), "alice".into()).is_err());
    let manager = LockManager::new();
    assert!(
        manager
            .acquire_exclusive("s".into(), "alice".into())
            .is_ok()
    );
    assert!(!manager.extend_lock("s", "alice", huge));
    assert!(manager.extend_lock("s", "alice", Duration::from_secs(1)));

    let conflicts = realtime::ConflictManager::new();
    assert_eq!(conflicts.cleanup_resolved(huge), 0);
    assert_eq!(conflicts.cleanup_resolved(Duration::MAX), 0);
}

#[test]
fn unarchive_keeps_the_entry_when_registration_fails_and_restores_history() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("s-1", "v1"), "JP"))
        .expect("register");
    registry
        .update("s-1", statute("s-1", "v2"))
        .expect("update");
    registry
        .archive_statute("s-1", "repealed".into())
        .expect("archive");
    assert_eq!(registry.list_versions("s-1"), Vec::<u32>::new());

    // A new statute takes the ID in the meantime: unarchiving must fail
    // without losing the archived entry.
    registry
        .register(StatuteEntry::new(statute("s-1", "squatter"), "JP"))
        .expect("register squatter");
    assert!(matches!(
        registry.unarchive_statute("s-1"),
        Err(RegistryError::DuplicateId(_))
    ));
    assert!(
        registry.get_archived("s-1").is_some(),
        "archived entry lost"
    );

    registry.delete("s-1").expect("delete squatter");
    registry.unarchive_statute("s-1").expect("unarchive");
    assert!(registry.get_archived("s-1").is_none());
    assert_eq!(registry.list_versions("s-1"), vec![1, 2], "history lost");
    assert_eq!(
        registry
            .get_version("s-1", 1)
            .map(|e| e.statute.title.clone())
            .ok(),
        Some("v1".to_string())
    );
}

#[test]
fn archive_reads_the_0_1_6_form_without_history() {
    let entry = StatuteEntry::new(statute("s-1", "t"), "JP");
    let mut archive = StatuteArchive::new();
    archive.archive(entry, "old".into());
    let json = serde_json::to_value(&archive).expect("serialize");
    assert!(
        json.get("history").is_none(),
        "0.1.6 layout kept when empty"
    );
    let back: StatuteArchive = serde_json::from_value(json).expect("deserialize");
    assert_eq!(back.count(), 1);
    assert!(back.history("s-1").is_empty());
}

#[test]
fn long_reference_chains_do_not_overflow_the_stack() {
    const LEN: usize = 50_000;
    let mut registry = StatuteRegistry::new();
    for i in 0..LEN {
        let mut entry = StatuteEntry::new(statute(&format!("s-{i}"), "t"), "JP");
        if i + 1 < LEN {
            entry = entry.with_reference(format!("s-{}", i + 1));
        }
        registry.register(entry).expect("register");
    }
    // Run on a small stack: the recursive walk needed one frame per link.
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let graph = registry.get_dependency_graph("s-0");
            (
                registry.get_dependencies("s-0").len(),
                graph.map(|g| g.dependencies.len()),
            )
        })
        .expect("spawn");
    assert_eq!(handle.join().ok(), Some((LEN - 1, Some(LEN))));
}

#[test]
fn dependency_walk_handles_cycles() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("a", "t"), "JP").with_reference("b"))
        .expect("a");
    registry
        .register(StatuteEntry::new(statute("b", "t"), "JP").with_reference("a"))
        .expect("b");
    let deps = registry.get_dependencies("a");
    assert!(deps.contains("a") && deps.contains("b"));
    assert_eq!(deps.len(), 2);
}

#[test]
fn registry_events_use_the_injected_clock() {
    let clock = fixed_clock();
    let mut registry = StatuteRegistry::new().with_clock(clock.clone());
    registry
        .register(StatuteEntry::new(statute("s-1", "t"), "JP"))
        .expect("register");
    clock.advance(chrono::Duration::days(2));
    registry
        .set_status("s-1", StatuteStatus::Active)
        .expect("status");
    assert_eq!(
        registry.get_uncached("s-1").map(|e| e.modified_at),
        Some(clock.now())
    );
}
