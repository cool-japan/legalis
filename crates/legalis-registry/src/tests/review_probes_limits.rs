//! Regression tests for what the independent review of 0.1.7 found around
//! limits and concurrency: durations and sizes at the ends of their range,
//! deep graphs, lock order, stale identifiers and unread pipes.

use super::super::*;
use legalis_core::{Effect, EffectType};
use std::sync::mpsc;
use std::time::Duration;

fn statute(id: &str) -> Statute {
    Statute::new(id, "T", Effect::new(EffectType::Grant, "grant"))
}

const EXTREMES: [i64; 4] = [i64::MAX, i64::MIN, 200_000_000, -200_000_000];

/// Runs `work` on its own thread; fails when it takes longer than 60 s.
fn within_deadline<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(value) => value,
        Err(err) => panic!("{what}: {err}"),
    }
}

#[test]
fn a_grant_of_any_duration_can_be_made() {
    for hours in EXTREMES {
        let grant = TemporaryAccess::new("u", vec![], hours, "r", "admin");
        assert_eq!(grant.is_valid(), hours > 0, "{hours}");
    }
}

#[test]
fn activity_windows_of_any_length_are_answered() {
    let mut analytics = ActivityAnalytics::new();
    analytics.recently_modified.push(("s".into(), Utc::now()));
    for days in EXTREMES {
        let found = analytics.modified_within_days(days).len();
        assert_eq!(found, usize::from(days > 0), "{days}");
    }
}

#[test]
fn a_circuit_breaker_with_any_timeout_answers() {
    for seconds in [i64::MAX, i64::MIN] {
        let mut breaker = CircuitBreaker::new(CircuitBreakerConfig::new(1, seconds, 1));
        breaker.force_open();
        // An endless timeout never ends; one in the past is over.
        assert_eq!(breaker.is_request_allowed(), seconds < 0, "{seconds}");
    }
}

#[test]
fn a_rate_limiter_with_any_window_answers() {
    for seconds in [i64::MAX, 10_000_000_000_000] {
        let mut limiter = RateLimiter::new(RateLimitConfig::new(1, seconds));
        assert!(limiter.check_rate_limit("k"));
        assert!(!limiter.check_rate_limit("k"), "{seconds}");
    }
    let mut limiter = RateLimiter::new(RateLimitConfig::new(1, i64::MIN));
    assert!(limiter.check_rate_limit("k"));
    assert!(limiter.check_rate_limit("k"), "an empty window");
}

#[test]
fn sla_targets_of_any_length_are_kept() {
    use crate::sla::{SlaDefinition, SlaMetric, SlaStatus, SlaTracker};
    for seconds in [i64::MAX, i64::MIN] {
        let mut tracker = SlaTracker::new();
        let id =
            tracker.add_definition(SlaDefinition::new("x", SlaMetric::TimeToApproval, seconds));
        let start = Utc::now();
        tracker.start_tracking_at(id, "s", start);
        let expected = if seconds > 0 {
            SlaStatus::Met
        } else {
            SlaStatus::Breached
        };
        assert_eq!(tracker.status_of("s", start), Some(expected), "{seconds}");
    }
}

#[test]
fn an_interval_beyond_the_calendar_is_never_due() {
    use crate::sync::SyncSchedule;
    let now = Utc::now();
    for seconds in [u64::MAX, u64::MAX / 2, 10_000_000_000_000] {
        let schedule = SyncSchedule::Interval { seconds };
        assert!(!schedule.is_due(now, now), "{seconds}");
    }
    for schedule in [
        SyncSchedule::Hourly,
        SyncSchedule::Daily { hour: 1 },
        SyncSchedule::Weekly { day: 1, hour: 1 },
        SyncSchedule::Monthly { day: 1, hour: 1 },
    ] {
        assert!(!schedule.is_due(DateTime::<Utc>::MAX_UTC, now));
    }
}

#[test]
fn anomalies_of_any_age_can_be_cleared() {
    let detector = crate::autonomous::IntrusionDetector::new();
    for days in EXTREMES {
        detector.clear_old_anomalies(days);
    }
    assert!(detector.get_anomalies().is_empty());
}

#[test]
fn a_batch_size_of_zero_processes_everything() {
    let config = BulkConfig {
        batch_size: 0,
        ..BulkConfig::default()
    };
    assert_eq!(BulkConfig::new(0).batch_size, 1);
    let mut registry = StatuteRegistry::new();
    let entries = vec![
        StatuteEntry::new(statute("a"), "JP"),
        StatuteEntry::new(statute("b"), "JP"),
    ];
    assert_eq!(
        registry.bulk_register(entries, config.clone()).successful,
        2
    );
    assert_eq!(registry.stream_entries(|_| true, 0).concat().len(), 2);
    let result = registry.bulk_delete_with_config(vec!["a".into(), "b".into()], config);
    assert_eq!(result.successful, 2);
}

#[cfg(feature = "async")]
#[tokio::test]
async fn streams_with_a_chunk_size_of_zero_deliver_everything() {
    use futures::StreamExt;
    let mut registry = StatuteRegistry::new();
    for id in ["a", "b"] {
        registry
            .register(StatuteEntry::new(statute(id), "JP"))
            .expect("register");
    }
    let shared = Arc::new(tokio::sync::RwLock::new(registry));
    let all: Vec<_> = crate::streaming::stream_all(shared.clone(), 0)
        .collect()
        .await;
    assert_eq!(all.concat().len(), 2);
    let found: Vec<_> = crate::streaming::stream_search(shared.clone(), SearchQuery::default(), 0)
        .collect()
        .await;
    assert_eq!(found.concat().len(), 2);
    let summaries: Vec<_> = crate::streaming::stream_summaries(shared, 0)
        .collect()
        .await;
    assert_eq!(summaries.concat().len(), 2);
}

#[test]
fn circular_dependencies_are_found_on_a_small_stack() {
    use crate::graph_db::{DependencyAnalyzer, GraphEdgeType};
    const LEN: usize = 30_000;
    let mut analyzer = DependencyAnalyzer::new();
    for i in 0..LEN {
        analyzer.add_edge(
            format!("n{i}"),
            format!("n{}", (i + 1) % LEN),
            GraphEdgeType::References,
            1.0,
        );
    }
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || analyzer.detect_circular_dependencies("n0"))
        .expect("spawn");
    let cycles = handle.join().expect("join");
    assert_eq!(cycles.len(), 1);
    assert_eq!((cycles[0].nodes.len(), cycles[0].edges.len()), (LEN, LEN));
}

#[test]
fn a_cycle_has_its_own_edges_only() {
    use crate::graph_db::{DependencyAnalyzer, GraphEdgeType};
    let mut analyzer = DependencyAnalyzer::new();
    let mut edge = |a: &str, b: &str, kind| analyzer.add_edge(a.into(), b.into(), kind, 1.0);
    edge("start", "a", GraphEdgeType::References);
    edge("a", "b", GraphEdgeType::Amends);
    edge("b", "a", GraphEdgeType::Supersedes);
    edge("b", "b", GraphEdgeType::References);
    let cycles: Vec<_> = analyzer
        .detect_circular_dependencies("start")
        .into_iter()
        .map(|p| (p.nodes, p.edges))
        .collect();
    assert_eq!(
        cycles,
        [
            (
                vec!["a".to_string(), "b".to_string()],
                vec![GraphEdgeType::Amends, GraphEdgeType::Supersedes]
            ),
            (vec!["b".to_string()], vec![GraphEdgeType::References]),
        ]
    );
}

#[test]
fn conflict_queries_and_registrations_do_not_deadlock() {
    use crate::realtime::{ConflictManager, ConflictNotification, ConflictType};
    within_deadline("deadlock in ConflictManager", || {
        let manager = Arc::new(ConflictManager::new());
        let writer = Arc::clone(&manager);
        let handle = std::thread::spawn(move || {
            for _ in 0..50_000 {
                writer.register_conflict(ConflictNotification::new(
                    "s".into(),
                    ConflictType::ConcurrentEdit,
                    vec![],
                    String::new(),
                ));
            }
        });
        for _ in 0..200_000 {
            let _ = manager.get_conflicts_for_statute("other");
        }
        handle.join().expect("writer");
        assert_eq!(manager.get_conflicts_for_statute("s").len(), 50_000);
    });
}

#[test]
fn subscription_queries_and_changes_do_not_deadlock() {
    use crate::realtime::{ChangeSubscription, SubscriptionManager};
    within_deadline("deadlock in SubscriptionManager", || {
        let manager = Arc::new(SubscriptionManager::new());
        let writer = Arc::clone(&manager);
        let handle = std::thread::spawn(move || {
            for _ in 0..50_000 {
                let id = writer.subscribe(ChangeSubscription::new("u".into()));
                assert!(writer.unsubscribe(id));
            }
        });
        for _ in 0..50_000 {
            manager.subscribe(ChangeSubscription::new("v".into()));
            assert_eq!(manager.get_subscriber_subscriptions("v").len(), 1);
            assert_eq!(manager.unsubscribe_all("v"), 1);
        }
        handle.join().expect("writer");
        assert_eq!(manager.subscription_count(), 0);
        assert_eq!(manager.subscriber_count(), 0);
    });
}

#[test]
fn search_analytics_stay_right_after_the_recent_searches_rotate() {
    use crate::advanced_search::SearchAnalytics;
    let mut analytics = SearchAnalytics::new();
    for i in 0..1500 {
        analytics.record_search(&format!("hit {i}"), 2);
    }
    analytics.record_search("miss", 0);
    assert_eq!(analytics.zero_result_queries(), ["miss"]);
    assert_eq!(analytics.total_searches(), 1501);
    let average = 3000.0 / 1501.0;
    assert!((analytics.average_result_count() - average).abs() < 1e-9);
}

#[test]
fn clustering_into_zero_clusters_makes_one() {
    use crate::vector_search::{
        ClusteringAlgorithm, ClusteringConfig, ClusteringEngine, Embedding, StatuteEmbedding,
    };
    for algorithm in [
        ClusteringAlgorithm::Hierarchical,
        ClusteringAlgorithm::KMeans,
    ] {
        let mut engine = ClusteringEngine::new(ClusteringConfig {
            algorithm,
            num_clusters: 0,
            min_similarity: 0.5,
            max_iterations: 5,
        });
        for (id, vector) in [("a", vec![1.0, 0.0]), ("b", vec![0.0, 1.0])] {
            engine.add(StatuteEmbedding {
                statute_id: id.into(),
                embedding: Embedding::new(vector),
                embedded_text: String::new(),
                generated_at: Utc::now(),
                model: "m".into(),
            });
        }
        let clusters = engine.cluster();
        assert_eq!(clusters.len(), 1, "{algorithm:?}");
        assert_eq!(clusters[0].statute_ids.len(), 2, "{algorithm:?}");
    }
}

#[test]
fn one_token_id_in_two_contracts_is_two_tokens() {
    use crate::blockchain::{
        EthTxHash, EthereumNetwork, NftContractAddress, NftOwnershipManager, NftStandard,
        StatuteNft, WalletAddress,
    };
    let nft = |contract: &str, statute: &str| {
        StatuteNft::new(
            statute,
            None,
            NftStandard::Erc721,
            NftContractAddress::new(contract),
            "7",
            WalletAddress::new("0xalice"),
            EthereumNetwork::Mainnet,
            "ipfs://m",
            EthTxHash::new("0xmint"),
        )
    };
    let mut manager = NftOwnershipManager::new();
    manager.add_nft(nft("0xAA", "s-1"));
    assert!(manager.get_nft_by_token_id("7").is_some());
    manager.add_nft(nft("0xBB", "s-2"));
    // The token id alone no longer says which token.
    assert!(manager.get_nft_by_token_id("7").is_none());
    assert!(manager.get_nft_by_token_id_mut("7").is_none());
    assert!(
        manager
            .record_unverified_transfer(
                "7",
                WalletAddress::new("0xalice"),
                WalletAddress::new("0xbob"),
                EthTxHash::new("0x1"),
            )
            .is_err()
    );
    assert_eq!(
        manager
            .get_nfts_by_owner(&WalletAddress::new("0xalice"))
            .len(),
        2
    );
}

#[test]
fn a_sandbox_checkpoint_survives_json_and_a_bad_one_changes_nothing() {
    use crate::sandbox::{IsolationLevel, SandboxCheckpoint, SandboxEnvironment};
    let mut env = SandboxEnvironment::empty("e", IsolationLevel::CopyOnWrite);
    let mut entry = StatuteEntry::new(statute("s"), "JP");
    for i in 0..12 {
        entry.metadata.insert(format!("key-{i}"), format!("{i}"));
    }
    env.stage(entry).expect("stage");
    let checkpoint = env.checkpoint().expect("checkpoint");
    let text = serde_json::to_string(&checkpoint).expect("json");
    let back: SandboxCheckpoint = serde_json::from_str(&text).expect("json");
    env.restore(&back).expect("the same state");

    env.stage(StatuteEntry::new(statute("later"), "JP"))
        .expect("stage");
    let mut forged = back;
    forged.digest = "00".repeat(32);
    let before = env.integrity_digest().expect("digest");
    assert!(env.restore(&forged).is_err());
    assert!(env.contains("later"), "the refused checkpoint was applied");
    assert_eq!(env.integrity_digest().expect("digest"), before);
}

#[cfg(unix)]
#[test]
fn a_local_model_that_does_not_read_its_input_times_out() {
    use crate::ai_features::models::LocalCommandModel;
    use crate::model_provider::{CompletionModel, CompletionRequest};
    let result = within_deadline("the prompt was never read", || {
        LocalCommandModel::new("/bin/sleep")
            .with_args(vec!["120".into()])
            .with_timeout(Duration::from_millis(300))
            .complete(&CompletionRequest::new("x".repeat(1 << 20)))
            .map(|c| c.text)
    });
    assert!(result.is_err());
}

#[cfg(unix)]
#[test]
fn a_local_model_without_a_representable_deadline_still_answers() {
    use crate::ai_features::models::LocalCommandModel;
    use crate::model_provider::{CompletionModel, CompletionRequest};
    let answer = LocalCommandModel::new("/bin/sh")
        .with_args(vec![
            "-c".into(),
            "cat >/dev/null; printf '{\"text\":\"ok\"}'".into(),
        ])
        .with_timeout(Duration::MAX)
        .complete(&CompletionRequest::new("q"))
        .expect("answer");
    assert_eq!(answer.text, "ok");
}

/// Poisons `mutex` as a caller that panics while holding it does.
fn poison<T: Send + 'static>(mutex: &Arc<std::sync::Mutex<T>>) {
    let shared = Arc::clone(mutex);
    let _ = std::thread::spawn(move || {
        let _guard = shared.lock();
        panic!("poison the lock");
    })
    .join();
    assert!(mutex.is_poisoned());
}

#[test]
fn bulk_operations_go_on_after_another_caller_panicked() {
    use crate::api_extensions::bulk::{
        BulkOperationExecutor, BulkOperationRequest, BulkOperationType,
    };
    let registry = Arc::new(std::sync::Mutex::new(StatuteRegistry::new()));
    poison(&registry);
    let executor = BulkOperationExecutor::new(registry);
    for operation_type in [
        BulkOperationType::Register,
        BulkOperationType::ChangeStatus,
        BulkOperationType::Update,
        BulkOperationType::Archive,
        BulkOperationType::Delete,
    ] {
        let response = executor.execute(BulkOperationRequest {
            operation_type,
            statute_ids: vec!["s".into()],
            statute_entries: vec![StatuteEntry::new(statute("s"), "JP")],
            new_status: Some(StatuteStatus::Active),
            continue_on_error: true,
        });
        assert_eq!(response.total_processed, 1);
    }
}

#[cfg(feature = "compression")]
#[test]
fn a_compressed_backup_that_expands_too_far_is_refused() {
    let mut registry = StatuteRegistry::new();
    let statute = legalis_core::Statute::new(
        "s-1",
        "x".repeat(200_000),
        legalis_core::Effect::new(legalis_core::EffectType::Grant, "g"),
    );
    registry
        .register(StatuteEntry::new(statute, "US"))
        .expect("register");
    let small = registry.export_compressed_backup(None).expect("export");
    assert!(small.len() < 20_000, "{}", small.len());
    let mut target = StatuteRegistry::new();
    assert!(
        target
            .import_compressed_backup_within(&small, 100_000)
            .is_err()
    );
    assert_eq!(target.count(), 0);
    assert!(target.import_compressed_backup(&small).is_ok());
    assert_eq!(target.count(), 1);
}
