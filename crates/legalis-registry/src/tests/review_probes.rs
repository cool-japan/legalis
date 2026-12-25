//! Regression tests for what the independent review of 0.1.7 found in the
//! registry itself: retention, comparison, backups, enrichment and the
//! approval workflow.

use super::super::*;
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "grant"))
}

fn at(days: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0)
        .single()
        .and_then(|t| t.checked_add_signed(chrono::Duration::days(days)))
        .expect("date")
}

/// A registry at day 0 and its clock.
fn registry() -> (StatuteRegistry, Arc<FixedClock>) {
    let clock = Arc::new(FixedClock::new(at(0)));
    (StatuteRegistry::new().with_clock(clock.clone()), clock)
}

fn entry(id: &str, age_days: i64) -> StatuteEntry {
    let mut entry = StatuteEntry::new(statute(id, "T"), "JP");
    entry.created_at = at(-age_days);
    entry.modified_at = at(-age_days);
    entry
}

// --- Retention -----------------------------------------------------------

#[test]
fn retention_rules_combine_to_one_outcome_per_statute() {
    use DataRetentionRule::*;
    let keep: (usize, usize) = (0, 0);
    let delete = (1, 0);
    let archive = (0, 1);
    // An inactive (draft) statute, ten days old.
    let cases: Vec<(&str, Vec<DataRetentionRule>, (usize, usize))> = vec![
        ("no rule", vec![], keep),
        ("indefinitely", vec![RetainIndefinitely], keep),
        (
            "indefinitely beats deletion",
            vec![RetainIndefinitely, DeleteInactiveAfterDays(1)],
            keep,
        ),
        (
            "indefinitely beats deletion in any order",
            vec![RetainForDays(1), RetainIndefinitely],
            keep,
        ),
        (
            "until a later date beats deletion",
            vec![DeleteInactiveAfterDays(1), RetainUntil(at(1))],
            keep,
        ),
        (
            "until a later date beats archiving",
            vec![ArchiveAfterDays(1), RetainUntil(at(1))],
            keep,
        ),
        ("until a past date", vec![RetainUntil(at(-1))], delete),
        ("the period is over", vec![RetainForDays(1)], delete),
        (
            "a running period blocks deletion",
            vec![RetainForDays(30), DeleteInactiveAfterDays(1)],
            keep,
        ),
        (
            "the longest period counts",
            vec![RetainForDays(1), RetainForDays(30)],
            keep,
        ),
        (
            "a running period allows archiving",
            vec![RetainForDays(30), ArchiveAfterDays(1)],
            archive,
        ),
        (
            "archiving instead of deletion",
            vec![RetainForDays(1), ArchiveAfterDays(1)],
            archive,
        ),
        (
            "not yet",
            vec![ArchiveAfterDays(30), DeleteInactiveAfterDays(30)],
            keep,
        ),
    ];
    for (name, rules, expected) in cases {
        for dry_run in [true, false] {
            let (mut registry, _) = registry();
            registry.register(entry("s", 10)).expect("register");
            let config = rules
                .iter()
                .cloned()
                .fold(DataRetentionConfig::new(), DataRetentionConfig::add_rule)
                .with_dry_run(dry_run);
            let result = registry.apply_retention_rules(&config);
            assert_eq!(
                (result.deleted.len(), result.archived.len()),
                expected,
                "{name}, dry run {dry_run}"
            );
            let gone = !dry_run && expected != keep;
            assert_eq!(registry.contains("s"), !gone, "{name}");
            let archived = !dry_run && expected == archive;
            assert_eq!(registry.archived_count(), usize::from(archived), "{name}");
            if archived {
                registry.unarchive_statute("s").expect("unarchive");
                assert!(registry.contains("s"), "{name}");
            }
        }
    }
}

#[test]
fn a_statute_that_supersedes_another_is_not_archived_for_it() {
    let (mut registry, _) = registry();
    let in_force = |e: StatuteEntry| e.with_status(StatuteStatus::Active);
    registry.register(in_force(entry("old", 9))).expect("old");
    registry
        .register(in_force(entry("new", 1)).with_supersedes("old"))
        .expect("new");
    // Marked superseded, whoever superseded it.
    registry
        .register(entry("marked", 9).with_status(StatuteStatus::Superseded))
        .expect("marked");
    // A bill that would supersede a law does not take it out of force.
    registry
        .register(in_force(entry("threatened", 9)))
        .expect("threatened");
    registry
        .register(entry("bill", 1).with_supersedes("threatened"))
        .expect("bill");
    registry
        .register(
            in_force(entry("future", 1))
                .with_supersedes("threatened")
                .with_effective_date(at(30)),
        )
        .expect("future");
    // A statute naming itself is not superseded by it.
    registry
        .register(in_force(entry("odd", 1)).with_supersedes("odd"))
        .expect("odd");
    registry.set_retention_policy(RetentionPolicy::new().add_rule(
        RetentionRule::SupersededStatutes {
            reason: "superseded".into(),
        },
    ));
    assert_eq!(
        registry
            .generate_compliance_dashboard(0.0)
            .statutes_pending_retention,
        2
    );
    let mut archived = registry.apply_retention_policy().archived_ids;
    archived.sort();
    assert_eq!(archived, ["marked", "old"]);
    assert!(registry.contains("new"));
}

#[test]
fn retention_periods_beyond_the_calendar_never_apply() {
    for days in [i64::MAX, i64::MIN, 200_000_000] {
        let (mut registry, _) = registry();
        registry
            .register(entry("s", 10).with_effective_date(at(-10)))
            .expect("register");
        registry.set_retention_policy(
            RetentionPolicy::new()
                .add_rule(RetentionRule::OlderThanDays {
                    days,
                    reason: "old".into(),
                })
                .add_rule(RetentionRule::InactiveForDays {
                    days,
                    reason: "idle".into(),
                }),
        );
        assert_eq!(
            registry.apply_retention_policy().archived_count(),
            0,
            "{days}"
        );
    }
}

// --- Comparison ----------------------------------------------------------

#[test]
fn compare_with_sees_every_field() {
    type Change = fn(&mut StatuteEntry);
    let changes: Vec<(&str, Change)> = vec![
        ("content", |e| e.statute.effect.description = "x".into()),
        ("title", |e| e.statute.title = "x".into()),
        ("status", |e| e.status = StatuteStatus::Repealed),
        ("version", |e| e.version = 7),
        ("jurisdiction", |e| e.jurisdiction = "US".into()),
        ("tags", |e| e.tags.push("x".into())),
        ("effective_date", |e| e.effective_date = Some(at(3))),
        ("expiry_date", |e| e.expiry_date = Some(at(3))),
        ("amends", |e| e.amends = Some("x".into())),
        ("supersedes", |e| e.supersedes.push("x".into())),
        ("references", |e| e.references.push("x".into())),
        ("metadata", |e| {
            e.metadata.insert("k".into(), "v".into());
        }),
    ];
    let base = entry("s", 1);
    let (mut left, _) = registry();
    left.register(base.clone()).expect("left");
    for (field, change) in changes {
        let mut other = base.clone();
        change(&mut other);
        let (mut right, _) = registry();
        right.register(other).expect("right");
        let diff = left.compare_with(&right);
        assert!(!diff.is_identical(), "{field}");
        assert_eq!(diff.different_statutes.len(), 1, "{field}");
        assert!(
            diff.different_statutes[0]
                .differing_fields
                .contains(&field.to_string()),
            "{field}: {:?}",
            diff.different_statutes[0].differing_fields
        );
    }
    // Bookkeeping that differs between two registries by nature does not
    // make statutes different.
    let mut again = base.clone();
    again.registry_id = Uuid::from_u128(1);
    again.etag = "other".into();
    again.modified_at = at(5);
    let (mut right, _) = registry();
    right.register(again).expect("right");
    assert!(left.compare_with(&right).is_identical());
}

// --- Backups -------------------------------------------------------------

type Versions = BTreeMap<(String, u32), serde_json::Value>;

/// Statutes, version records and events of a registry, comparable.
fn state(
    registry: &StatuteRegistry,
) -> (
    BTreeMap<String, serde_json::Value>,
    Versions,
    Vec<serde_json::Value>,
) {
    let json = |e: &StatuteEntry| serde_json::to_value(e).expect("json");
    let backup = registry.create_backup(None);
    (
        backup
            .statutes
            .iter()
            .map(|e| (e.statute.id.clone(), json(e)))
            .collect(),
        backup
            .versions
            .iter()
            .flat_map(|(id, all)| all.iter().map(move |(v, e)| ((id.clone(), *v), json(e))))
            .collect(),
        backup
            .events
            .iter()
            .map(|e| serde_json::to_value(e).expect("json"))
            .collect(),
    )
}

fn assert_same_state(left: &StatuteRegistry, right: &StatuteRegistry) {
    let (a, b) = (state(left), state(right));
    assert_eq!(a.0, b.0, "statutes");
    assert_eq!(a.1, b.1, "versions");
    assert_eq!(a.2, b.2, "events");
}

#[test]
fn snapshot_and_increment_rebuild_the_source() {
    let (mut source, clock) = registry();
    for id in ["kept", "edited", "gone", "reborn", "status"] {
        source.register(entry(id, 5).with_tag("old")).expect("base");
    }
    source
        .update("reborn", statute("reborn", "second"))
        .expect("v2");
    let snapshot = source.create_snapshot(None);
    assert_eq!(snapshot.created_at, at(0), "the registry's clock");

    // Every kind of change, one at the very instant of the snapshot.
    source.add_tag("edited", "same-instant").expect("tag");
    clock.set(at(1));
    source
        .update("edited", statute("edited", "v2"))
        .expect("update");
    source.add_metadata("edited", "k", "v").expect("metadata");
    source
        .update("edited", statute("edited", "v3"))
        .expect("update");
    source.remove_tag("edited", "old").expect("untag");
    source
        .set_status("status", StatuteStatus::Active)
        .expect("status");
    source.delete("gone").expect("delete");
    source.delete("reborn").expect("delete");
    source.register(entry("reborn", 0)).expect("again");
    // Registered now, with the older modification time of its source.
    source.register(entry("imported", 400)).expect("import");
    source
        .register(entry("new", 0).with_reference("kept"))
        .expect("new");

    let increment = source.create_incremental_backup(&snapshot);
    let text = serde_json::to_string(&increment).expect("json");
    let increment: IncrementalBackup = serde_json::from_str(&text).expect("json");

    let (mut target, _) = registry();
    target.restore_from_snapshot(snapshot).expect("restore");
    let _ = target.get("edited"); // in the read cache
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    target.subscribe_webhook(None, None, move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    target.apply_incremental_backup(increment).expect("apply");

    assert_same_state(&source, &target);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "restoring is not a new change"
    );
    assert_eq!(
        target.get("edited").map(|e| e.statute.title),
        Some("v3".into())
    );
    assert_eq!(target.query_by_tag("same-instant").len(), 1);
    assert!(
        target
            .query_by_tag("old")
            .iter()
            .all(|e| e.statute.id != "edited")
    );
    assert!(target.get_uncached("gone").is_none());
    assert_eq!(target.health_check().status, source.health_check().status);
}

#[test]
fn an_unchanged_registry_has_an_empty_increment() {
    let (mut source, clock) = registry();
    source.register(entry("s", 1)).expect("register");
    source.add_tag("s", "t").expect("tag");
    let snapshot = source.create_snapshot(None);
    clock.set(at(3));
    assert_eq!(
        source.create_incremental_backup(&snapshot).change_count(),
        0
    );
}

#[test]
fn a_statute_written_by_0_1_6_replaces_the_whole_entry() {
    // A 0.1.6 increment carries each changed statute once.
    let (mut target, _) = registry();
    target
        .register(entry("s", 5).with_tag("old"))
        .expect("base");
    let mut changed = entry("s", 5).with_tag("new").with_metadata("k", "v");
    changed.version = 2;
    changed.status = StatuteStatus::Active;
    let mut increment = IncrementalBackup::new(Uuid::from_u128(1));
    increment.changed_statutes.push(changed.clone());
    target.apply_incremental_backup(increment).expect("apply");
    assert_eq!(
        serde_json::to_value(target.get("s")).expect("json"),
        serde_json::to_value(Some(changed)).expect("json")
    );
    assert_eq!(target.list_versions("s"), [1, 2]);
    assert!(target.query_by_tag("old").is_empty());
    assert_eq!(target.query_by_tag("new").len(), 1);
}

#[test]
fn merging_a_backup_leaves_present_statutes_alone() {
    let (mut mine, _) = registry();
    mine.register(entry("shared", 1).with_tag("mine"))
        .expect("mine");
    let before = state(&mine);

    let (mut theirs, _) = registry();
    theirs
        .register(entry("shared", 3).with_tag("theirs"))
        .expect("theirs");
    theirs
        .update("shared", statute("shared", "their second"))
        .expect("v2");
    theirs.register(entry("extra", 3)).expect("extra");

    let merged = mine
        .merge_backup(theirs.create_backup(None))
        .expect("merge");
    assert_eq!(merged, ["extra"]);
    let after = state(&mine);
    assert_eq!(after.0["shared"], before.0["shared"]);
    assert_eq!(mine.list_versions("shared"), [1]);
    assert_eq!(
        after.1[&("shared".to_string(), 1)],
        before.1[&("shared".to_string(), 1)]
    );
    assert_eq!(mine.events_for_statute("shared").len(), 1);
    assert_eq!(mine.events_for_statute("extra").len(), 1);
    assert_eq!(mine.list_versions("extra"), [1]);
}

// --- Enrichment ----------------------------------------------------------

#[test]
fn enrichment_stores_facts_and_no_remarks() {
    let (mut registry, clock) = registry();
    let mut tax = entry("s", 3).with_tag("tax");
    tax.statute.title = "General Act".into();
    registry.register(tax).expect("register");
    clock.set(at(1));
    let events = registry.event_count();
    let config = EnrichmentConfig::new().with_min_confidence(0.0);
    assert_eq!(registry.auto_enrich_all(&config), [("s".to_string(), 1)]);
    let stored = registry.get("s").expect("entry");
    // The category itself, and nothing about what is missing.
    let metadata: Vec<_> = stored.metadata.iter().collect();
    assert_eq!(
        metadata,
        [(&"category".to_string(), &"tax".to_string())],
        "{metadata:?}"
    );
    assert_eq!(stored.modified_at, at(1));
    assert_eq!(registry.event_count(), events + 1, "the change is an event");

    // Nothing left to store: nothing changes.
    clock.set(at(2));
    let etag = stored.etag;
    assert!(registry.auto_enrich_all(&config).is_empty());
    let suggestions = registry
        .analyze_enrichment("s", &config)
        .expect("analysis")
        .suggestions;
    assert!(!suggestions.is_empty(), "the remarks are still reported");
    assert_eq!(
        registry.apply_enrichment("s", &suggestions, 0.0).ok(),
        Some(0)
    );
    let stored = registry.get("s").expect("entry");
    assert_eq!((stored.etag, stored.modified_at), (etag, at(1)));
}

#[test]
fn enrichment_records_tags_and_references_as_events() {
    let (mut registry, clock) = registry();
    registry.register(entry("s", 3)).expect("register");
    clock.set(at(1));
    let suggestion = |kind, value: &str| {
        EnrichmentSuggestion::new(kind, value.to_string(), 1.0, "because".to_string())
    };
    let applied = registry.apply_enrichment(
        "s",
        &[
            suggestion(EnrichmentType::AutoTag, "tax"),
            suggestion(EnrichmentType::RelatedStatute, "other"),
            suggestion(EnrichmentType::JurisdictionInference, "jurisdiction_family"),
        ],
        0.5,
    );
    assert_eq!(applied.ok(), Some(2));
    let kinds: Vec<_> = registry
        .events_for_statute("s")
        .into_iter()
        .map(event_sourcing_v2::event_type_name)
        .collect();
    assert_eq!(kinds, ["StatuteRegistered", "TagAdded", "ReferenceAdded"]);
    let stored = registry.get("s").expect("entry");
    assert_eq!(stored.references, ["other"]);
    assert!(stored.metadata.is_empty());
    assert_eq!(registry.query_by_tag("tax").len(), 1);
}

#[test]
fn a_category_is_as_certain_as_the_corpus_makes_it() {
    let (mut registry, _) = registry();
    let config = EnrichmentConfig::new();
    let confidence = |registry: &StatuteRegistry| {
        registry
            .analyze_enrichment("s", &config)
            .expect("analysis")
            .suggestions
            .into_iter()
            .find(|s| s.enrichment_type == EnrichmentType::CategoryClassification)
            .map(|s| (s.suggestion, s.confidence))
            .expect("a category")
    };
    // Two tags and nothing to go by: one of two.
    registry
        .register(entry("s", 1).with_tag("tax").with_tag("civil"))
        .expect("s");
    assert_eq!(confidence(&registry), ("tax".to_string(), 0.5));
    // Three statutes tagged "tax" are filed under "tax", one is not.
    for (id, category) in [("a", "tax"), ("b", "tax"), ("c", "tax"), ("d", "budget")] {
        registry
            .register(
                entry(id, 1)
                    .with_tag("tax")
                    .with_metadata("category", category),
            )
            .expect("corpus");
    }
    let (_, certain) = confidence(&registry);
    assert!((certain - 3.5 / 5.0).abs() < 1e-9, "{certain}");
}

// --- Approval workflow ---------------------------------------------------

mod approvals {
    use super::*;
    use crate::workflow::{
        ApprovalDecision, ApprovalRequest, ApprovalResponse, ChangeType, WorkflowManager,
        WorkflowStatus,
    };

    fn pending(manager: &mut WorkflowManager, approvers: &[&str]) -> Uuid {
        let request = approvers.iter().fold(
            ApprovalRequest::new(ChangeType::Create, "alice", "data"),
            |r, a| r.with_approver(*a),
        );
        manager.submit_request(request)
    }

    fn answer(who: &str, decision: ApprovalDecision) -> ApprovalResponse {
        ApprovalResponse::new(who, decision)
    }

    fn status(manager: &WorkflowManager, id: Uuid) -> Option<WorkflowStatus> {
        manager.get_request(id).map(|r| r.status)
    }

    #[test]
    fn only_assigned_approvers_decide() {
        use ApprovalDecision::*;
        let mut manager = WorkflowManager::new();
        let id = pending(&mut manager, &["bob", "carol"]);
        assert!(
            manager
                .add_response(id, answer("mallory", Approved))
                .is_err()
        );
        assert!(
            manager
                .add_response(id, answer("mallory", Rejected))
                .is_err()
        );
        assert!(manager.add_response(id, answer("bob", Approved)).is_ok());
        assert!(
            manager.add_response(id, answer("bob", Approved)).is_err(),
            "one decision each"
        );
        assert_eq!(status(&manager, id), Some(WorkflowStatus::PendingApproval));
        // A question is not a decision.
        assert!(manager.add_response(id, answer("carol", NeedsInfo)).is_ok());
        assert_eq!(status(&manager, id), Some(WorkflowStatus::PendingApproval));
        assert!(manager.add_response(id, answer("carol", Approved)).is_ok());
        assert_eq!(status(&manager, id), Some(WorkflowStatus::Approved));
    }

    #[test]
    fn nobody_approves_their_own_request() {
        let mut manager = WorkflowManager::new();
        let id = pending(&mut manager, &["alice", "bob"]);
        assert!(
            manager
                .add_response(id, answer("alice", ApprovalDecision::Approved))
                .is_err()
        );
        let mut request =
            ApprovalRequest::new(ChangeType::Create, "alice", "data").with_approver("alice");
        request.submit();
        request.add_response(answer("alice", ApprovalDecision::Approved));
        assert!(!request.is_approved());
    }

    #[test]
    fn a_request_counts_people_and_not_responses() {
        use ApprovalDecision::*;
        let mut request = ApprovalRequest::new(ChangeType::Create, "alice", "data")
            .with_approver("bob")
            .with_approver("carol");
        for _ in 0..3 {
            request.add_response(answer("bob", Approved));
            request.add_response(answer("mallory", Approved));
        }
        assert!(!request.is_approved());
        request.add_response(answer("mallory", Rejected));
        assert!(!request.is_rejected());
        request.add_response(answer("carol", Approved));
        assert!(request.is_approved());
        request.add_response(answer("carol", Rejected));
        assert!(request.is_rejected() && !request.is_approved());
        // The same person listed twice is one approver.
        let mut twice = ApprovalRequest::new(ChangeType::Create, "alice", "data")
            .with_approver("bob")
            .with_approver("bob");
        twice.add_response(answer("bob", Approved));
        assert!(twice.is_approved());
    }

    #[test]
    fn a_pull_request_is_approved_by_others_and_by_their_last_word() {
        use crate::version_control::{PullRequest, PullRequestReview, ReviewDecision};
        let review =
            |who: &str, decision| PullRequestReview::new(Uuid::nil(), who, decision, "comment");
        let mut pr = PullRequest::new(1, "t", "d", "feature", "main", "alice");
        pr.add_review(review("alice", ReviewDecision::Approve));
        assert!(!pr.is_approved(), "the author approved it");
        pr.add_review(review("bob", ReviewDecision::RequestChanges));
        assert!(!pr.is_approved());
        pr.add_review(review("bob", ReviewDecision::Approve));
        assert!(pr.is_approved(), "the changes were made");
    }
}

#[test]
fn a_submitter_among_the_approvers_neither_decides_nor_blocks() {
    use crate::workflow::{ApprovalDecision, ApprovalRequest, ApprovalResponse, ChangeType};
    let approve = |who: &str| ApprovalResponse::new(who, ApprovalDecision::Approved);
    let mut request = ApprovalRequest::new(ChangeType::Create, "alice", "change")
        .with_approver("alice")
        .with_approver("bob");
    request.add_response(approve("alice"));
    assert!(!request.is_approved(), "own approval");
    request.add_response(approve("bob"));
    assert!(request.is_approved(), "every approver who may decide did");

    // Alone, nobody can approve the request.
    let mut alone =
        ApprovalRequest::new(ChangeType::Create, "alice", "change").with_approver("alice");
    alone.add_response(approve("alice"));
    assert!(!alone.is_approved());
}

#[test]
fn a_statute_with_a_large_number_equals_itself() {
    let entry = |limit: u64| {
        let mut entry = StatuteEntry::new(
            legalis_core::Statute::new(
                "s-1",
                "Title",
                legalis_core::Effect::new(legalis_core::EffectType::Grant, "g"),
            ),
            "US",
        );
        entry
            .statute
            .preconditions
            .push(legalis_core::Condition::Income {
                operator: legalis_core::ComparisonOp::GreaterThan,
                value: limit,
            });
        entry
    };
    let registry = |limit: u64| {
        let mut registry = StatuteRegistry::new();
        registry.register(entry(limit)).expect("register");
        registry
    };
    let diff = registry(u64::MAX).compare_with(&registry(u64::MAX));
    assert_eq!(diff.identical_statutes, ["s-1"]);
    let diff = registry(u64::MAX).compare_with(&registry(u64::MAX - 1));
    assert!(diff.identical_statutes.is_empty());
}
