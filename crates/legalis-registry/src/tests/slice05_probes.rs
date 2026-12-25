//! Probes for the slice-05 items, written against the 0.1.6 API: each one
//! states what the code claims to do and fails where it pretends. They stay
//! as regression tests.

use super::super::*;
use legalis_core::{Effect, EffectType};

fn statute(id: &str, title: &str, effect: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, effect))
}

fn scratch_dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("legalis-slice05-{name}-{}", Uuid::new_v4()))
}

#[test]
fn probe_replay_reconstructs_the_registered_statute() {
    use event_sourcing_v2::*;
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(
            statute("S1", "Real Title", "Real effect"),
            "JP",
        ))
        .unwrap();
    registry.add_tag("S1", "tax").unwrap();
    let store = Arc::new(Mutex::new(EventStore::new()));
    for event in registry.all_events() {
        store.lock().unwrap().record(event.clone());
    }
    // Without a source of statute content the engine must refuse; it must
    // never answer with a made-up statute.
    let engine = EventReplayEngine::new(store);
    if let Ok(result) = engine.replay(TimeTravelQuery::new(DateTime::<Utc>::MAX_UTC)) {
        let entry = &result.statutes["S1"];
        assert_eq!(entry.statute.title, "Real Title");
        assert_eq!(entry.statute.effect.description, "Real effect");
        assert_eq!(entry.tags, vec!["tax".to_string()]);
    }
}

#[test]
fn probe_replay_without_content_is_an_error() {
    use event_sourcing_v2::*;
    let store = Arc::new(Mutex::new(EventStore::new()));
    store
        .lock()
        .unwrap()
        .record(RegistryEvent::StatuteRegistered {
            registry_id: Uuid::new_v4(),
            statute_id: "S1".into(),
            jurisdiction: "JP".into(),
            timestamp: DateTime::<Utc>::MIN_UTC,
        });
    let engine = EventReplayEngine::new(store);
    assert!(
        engine
            .replay(TimeTravelQuery::new(DateTime::<Utc>::MAX_UTC))
            .is_err(),
        "a statute whose content is unknown must not be invented"
    );
}

#[test]
fn probe_unconfigured_webhook_is_not_counted_as_sent() {
    use event_sourcing_v2::*;
    let manager = NotificationManager::new();
    manager.add_rule(NotificationRule::new("all".into(), "*".into()).add_channel(
        NotificationChannel::Webhook("https://127.0.0.1:9/hook".into()),
    ));
    let event = RegistryEvent::TagAdded {
        statute_id: "S1".into(),
        tag: "t".into(),
        timestamp: DateTime::<Utc>::MIN_UTC,
    };
    assert_eq!(manager.process_event(&event), 0, "nothing was delivered");
}

#[test]
fn probe_archiver_writes_to_its_archive_path_and_restores_after_restart() {
    use event_sourcing_v2::*;
    let dir = scratch_dir("archive");
    let config = ColdStorageConfig {
        archive_after: chrono::Duration::days(1),
        compression: true,
        archive_path: dir.to_string_lossy().into_owned(),
    };
    let mut store = EventStore::new();
    store.record(RegistryEvent::TagAdded {
        statute_id: "S1".into(),
        tag: "old".into(),
        timestamp: Utc::now() - chrono::Duration::days(30),
    });
    let archived = EventArchiver::new(config.clone())
        .archive_old_events(&mut store)
        .unwrap();
    assert_eq!(archived, 1);
    let files = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
    let fresh = EventArchiver::new(config);
    let batches = fresh.get_archived_events();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(files >= 1, "nothing was written under archive_path");
    assert_eq!(batches.len(), 1, "a new archiver cannot see the archive");
}

#[test]
fn probe_merge_keeps_a_one_sided_target_edit() {
    use version_control::*;
    let mut vc = VersionControlManager::new();
    let base = StatuteEntry::new(statute("S1", "Base title", "Base effect"), "JP");
    vc.commit("main", "S1", base.clone(), "base", "alice")
        .unwrap();
    vc.create_branch("feature", Some("main".into()), "bob")
        .unwrap();
    let mut source = base.clone();
    source.statute.title = "Feature title".into();
    vc.commit("feature", "S1", source, "title", "bob").unwrap();
    let mut target = base;
    target.statute.effect.description = "Main effect".into();
    vc.commit("main", "S1", target, "effect", "alice").unwrap();

    let result = vc.merge_branch("feature", "main", "carol");
    assert!(result.success, "{:?}", result.conflicts);
    let merged = vc
        .get_commit(result.merge_commit_id.unwrap())
        .unwrap()
        .statute_entry
        .clone();
    assert_eq!(merged.statute.title, "Feature title");
    assert_eq!(merged.statute.effect.description, "Main effect");
}

#[test]
fn probe_merge_reports_divergent_effects_with_their_base() {
    use version_control::*;
    let mut vc = VersionControlManager::new();
    let base = StatuteEntry::new(statute("S1", "T", "Base effect"), "JP");
    vc.commit("main", "S1", base.clone(), "base", "alice")
        .unwrap();
    vc.create_branch("feature", Some("main".into()), "bob")
        .unwrap();
    let mut source = base.clone();
    source.statute.effect.description = "Feature effect".into();
    vc.commit("feature", "S1", source, "f", "bob").unwrap();
    let mut target = base;
    target.statute.effect.description = "Main effect".into();
    vc.commit("main", "S1", target, "m", "alice").unwrap();

    let result = vc.merge_branch("feature", "main", "carol");
    assert!(!result.success);
    let conflict = result
        .conflicts
        .iter()
        .find(|c| c.field_name.contains("effect"))
        .expect("effect conflict");
    assert!(conflict.base_value.is_some());
}

#[test]
fn probe_commit_hash_binds_parents() {
    use version_control::*;
    let commit = Commit::new(
        "main",
        "S1",
        StatuteEntry::new(statute("S1", "T", "E"), "JP"),
        "m",
        "a",
    );
    let before = commit.commit_hash.clone();
    #[allow(deprecated)]
    let after = commit.with_parent(Uuid::new_v4()).commit_hash;
    assert_ne!(before, after, "the parent is not covered by the hash");
}

#[test]
fn probe_forged_commit_signature_is_rejected() {
    use version_control::*;
    let mut vc = VersionControlManager::new();
    let id = vc
        .commit(
            "main",
            "S1",
            StatuteEntry::new(statute("S1", "T", "E"), "JP"),
            "m",
            "a",
        )
        .unwrap();
    #[allow(deprecated)]
    let _ = vc.sign_commit(id, "SIG:alice:abcdef");
    assert!(!vc.get_commit(id).unwrap().verify_signature("alice"));
}

#[test]
fn probe_metrics_count_operations() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("S1", "T", "E"), "JP"))
        .unwrap();
    let _ = registry.get("S1");
    let _ = registry.get("S1");
    let metrics = registry.metrics();
    assert_eq!(metrics.registrations, 1);
    assert_eq!(metrics.reads, 2);
    assert_eq!(metrics.cache_hits, 1);
    assert_eq!(metrics.cache_misses, 1);
}

#[test]
fn probe_health_check_sees_a_broken_index_and_the_hit_rate() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("S1", "T", "E"), "JP"))
        .unwrap();
    let _ = registry.get("S1");
    let _ = registry.get("S1");
    assert!((registry.health_check().cache_hit_rate - 0.5).abs() < 1e-12);
    registry
        .tag_index
        .entry("ghost".into())
        .or_default()
        .insert("missing".into());
    assert!(matches!(
        registry.health_check().status,
        HealthStatus::Unhealthy { .. }
    ));
}

#[test]
fn probe_identical_statutes_are_fully_similar() {
    let registry = StatuteRegistry::new();
    let a = StatuteEntry::new(statute("S1", "Income Tax Act", "Tax on income"), "JP");
    let score = registry.calculate_similarity(&a, &a.clone());
    assert!((score.overall - 1.0).abs() < 1e-12, "{score:?}");
}

#[test]
fn probe_audit_report_counts_operations_pii_and_quality() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(
            StatuteEntry::new(statute("S1", "Some statute title", "E"), "JP")
                .with_metadata("contact", "mail officer@example.com today"),
        )
        .unwrap();
    let config = AuditReportConfig::new("R").with_format(AuditReportFormat::Csv);
    let report = registry.generate_audit_report(&config);
    assert!(report.total_operations >= 1);
    assert!(report.pii_detections >= 1);
    assert!(report.avg_quality_score > 0.0);
    assert!(
        report.export().starts_with("section,"),
        "{}",
        report.export()
    );
}

#[test]
fn probe_dashboard_counts_statutes_with_pii() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(
            StatuteEntry::new(statute("S1", "T", "E"), "JP")
                .with_metadata("contact", "mail officer@example.com today"),
        )
        .unwrap();
    assert_eq!(
        registry
            .generate_compliance_dashboard(0.0)
            .statutes_with_pii,
        1
    );
}

#[test]
fn probe_sovereignty_access_looks_at_the_statute() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("S1", "T", "E"), "EU"))
        .unwrap();
    let config = DataSovereigntyConfig::new(GeographicRegion::US);
    assert!(
        !registry.check_sovereignty_access("S1", &GeographicRegion::US, &config),
        "EU-resident data may not be read from the US"
    );
    assert!(
        !registry.check_sovereignty_access("unknown", &GeographicRegion::US, &config),
        "an unknown statute is not accessible"
    );
}
