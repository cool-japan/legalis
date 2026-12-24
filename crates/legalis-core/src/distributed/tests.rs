use super::*;
use crate::clock::FixedClock;
use crate::sim_rng::SimRng;
use crate::transport::hub::{HubLimits, InProcessHub};
use crate::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, EntailmentEngine};
use proptest::prelude::*;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

fn fixed_clock() -> Arc<dyn Clock> {
    Arc::new(FixedClock::new(chrono::DateTime::<chrono::Utc>::UNIX_EPOCH))
}

/// A hub node whose replication membership is every other test name.
fn hub_node(hub: &InProcessHub, name: &str) -> Result<LocalNode, TransportError> {
    let members = ["a", "b", "c", "raw"]
        .into_iter()
        .filter(|member| *member != name)
        .map(NodeId::new);
    Ok(LocalNode::connected(
        Arc::new(hub.join(PeerId::new(name)?)?),
        members,
    ))
}

#[test]
fn test_node_id() {
    let node_id = NodeId::new("node-1");
    assert_eq!(node_id.as_str(), "node-1");
}

#[test]
fn test_vector_clock_increment() {
    let mut clock = VectorClock::new();
    let node = NodeId::new("node-1");
    clock.increment(&node);
    assert_eq!(clock.get(&node), 1);
    clock.increment(&node);
    assert_eq!(clock.get(&node), 2);
}

#[test]
fn test_vector_clock_merge() {
    let mut clock1 = VectorClock::new();
    let mut clock2 = VectorClock::new();
    let node1 = NodeId::new("node-1");
    let node2 = NodeId::new("node-2");
    clock1.increment(&node1);
    clock1.increment(&node1);
    clock2.increment(&node2);
    clock1.merge(&clock2);
    assert_eq!(clock1.get(&node1), 2);
    assert_eq!(clock1.get(&node2), 1);
}

#[test]
fn test_vector_clock_happens_before() {
    let mut clock1 = VectorClock::new();
    let mut clock2 = VectorClock::new();
    let node = NodeId::new("node-1");
    clock1.increment(&node);
    clock2.increment(&node);
    clock2.increment(&node);
    assert!(clock1.happens_before(&clock2));
    assert!(!clock2.happens_before(&clock1));
}

#[test]
fn test_local_node() {
    let node = LocalNode::new(NodeId::new("node-1"));
    assert!(node.is_available());
    assert_eq!(node.node_id().as_str(), "node-1");
}

#[test]
fn test_distributed_registry() {
    let node = LocalNode::new(NodeId::new("node-1"));
    let mut registry = DistributedRegistry::new(node).with_clock(fixed_clock());
    registry.add_local(statute("law-1", "Tax Law"));
    assert_eq!(registry.len(), 1);
    assert!(registry.get("law-1").is_some());
}

#[test]
fn versioned_statute_uses_the_injected_clock() {
    let clock = FixedClock::from_unix_seconds(1_700_000_000)
        .ok_or("clock")
        .unwrap();
    let mut v = VersionedStatute::with_clock(statute("s", "A"), NodeId::new("n"), &clock);
    assert_eq!(v.timestamp, 1_700_000_000);
    clock.advance(chrono::Duration::seconds(5));
    v.update_with_clock(statute("s", "B"), NodeId::new("n"), &clock);
    assert_eq!(v.timestamp, 1_700_000_005);
    assert_eq!(v.version.get(&NodeId::new("n")), 2);
}

#[test]
fn test_conflict_resolution_last_write_wins_by_timestamp() {
    // Node ids chosen so that the id tie-break would pick the other one:
    // the timestamp must decide.
    let v1 = VersionedStatute::new_at(statute("law-1", "Version 1"), NodeId::new("node-2"), 100);
    let v2 = VersionedStatute::new_at(statute("law-1", "Version 2"), NodeId::new("node-1"), 101);
    assert_eq!(
        VersionedStatute::resolve_conflict(&v1, &v2).statute.title,
        "Version 2"
    );
    let resolver = ConflictResolver::new(ConflictStrategy::LastWriteWins);
    assert!(
        matches!(resolver.try_resolve(&v1, &v2), Resolution::Remote(v) if v.statute.title == "Version 2")
    );
    assert!(
        matches!(resolver.try_resolve(&v2, &v1), Resolution::Local(v) if v.statute.title == "Version 2")
    );
}

#[test]
fn manual_strategy_reports_concurrent_versions() {
    let local = VersionedStatute::new_at(statute("law-1", "Local"), NodeId::new("a"), 100);
    let remote = VersionedStatute::new_at(statute("law-1", "Remote"), NodeId::new("b"), 200);
    let resolver = ConflictResolver::new(ConflictStrategy::Manual);
    // 0.1.6 silently returned the local version.
    match resolver.try_resolve(&local, &remote) {
        Resolution::Conflict {
            local: l,
            remote: r,
        } => {
            assert_eq!(l.statute.title, "Local");
            assert_eq!(r.statute.title, "Remote");
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
    // Causally ordered versions are not conflicts.
    let mut newer = local.clone();
    newer.update_at(statute("law-1", "Newer"), NodeId::new("a"), 50);
    assert!(matches!(
        resolver.try_resolve(&local, &newer),
        Resolution::Remote(_)
    ));
    assert!(matches!(
        resolver.try_resolve(&newer, &local),
        Resolution::Local(_)
    ));
    // Equal clocks: same content is no conflict, different content is.
    let same = local.clone();
    assert!(matches!(
        resolver.try_resolve(&local, &same),
        Resolution::Local(_)
    ));
    let mut forked = local.clone();
    forked.statute.title = "Forked".to_string();
    assert!(matches!(
        resolver.try_resolve(&local, &forked),
        Resolution::Conflict { .. }
    ));
}

#[test]
#[allow(deprecated)]
fn deprecated_resolve_keeps_its_0_1_6_answers() {
    let v1 = VersionedStatute::new_at(statute("law-1", "V1"), NodeId::new("node-1"), 1);
    let v2 = VersionedStatute::new_at(statute("law-1", "V2"), NodeId::new("node-2"), 2);
    let lww = ConflictResolver::new(ConflictStrategy::LastWriteWins);
    assert_eq!(lww.resolve(&v1, &v2).statute.title, "V2");
    let manual = ConflictResolver::new(ConflictStrategy::Manual);
    assert_eq!(manual.resolve(&v1, &v2).statute.title, "V1");
}

#[test]
fn registry_queues_manual_conflicts_and_resolves_them() {
    let clock = Arc::new(FixedClock::from_unix_seconds(500).ok_or("clock").unwrap());
    let mut registry = DistributedRegistry::new(LocalNode::new(NodeId::new("a")))
        .with_clock(clock)
        .with_conflict_strategy(ConflictStrategy::Manual);
    registry.add_local(statute("law-1", "Local"));
    let remote = VersionedStatute::new_at(statute("law-1", "Remote"), NodeId::new("b"), 900);
    assert_eq!(
        registry.merge_checked(remote.clone()),
        MergeOutcome::Conflict
    );
    assert_eq!(
        registry.get("law-1").map(|s| s.title.as_str()),
        Some("Local")
    );
    assert_eq!(registry.pending_conflicts().len(), 1);
    // The same remote version again does not duplicate the entry.
    assert_eq!(
        registry.merge_checked(remote.clone()),
        MergeOutcome::Conflict
    );
    assert_eq!(
        registry.pending_conflict("law-1").map(|c| c.remotes.len()),
        Some(1)
    );

    let resolved = registry
        .resolve_pending("law-1", ConflictChoice::Remote(0))
        .unwrap()
        .clone();
    assert_eq!(resolved.statute.title, "Remote");
    assert_eq!(resolved.timestamp, 500);
    assert!(remote.version.happens_before(&resolved.version));
    assert!(registry.pending_conflicts().is_empty());
    assert!(matches!(
        registry.resolve_pending("law-1", ConflictChoice::Local),
        Err(DistributedError::NoConflict(_))
    ));
}

#[test]
fn unconnected_node_refuses_to_send() {
    // 0.1.6 returned Ok(()) and discarded the statute.
    let node = LocalNode::new(NodeId::new("node-1"));
    let v = VersionedStatute::new_at(statute("law-1", "T"), NodeId::new("node-1"), 1);
    let err = node.send_statute(&NodeId::new("node-2"), &v).unwrap_err();
    assert!(err.contains("no message transport"), "{err}");
    assert!(matches!(
        node.send_checked(&NodeId::new("node-2"), &NodeMessage::Statute(Box::new(v))),
        Err(DistributedError::NotConnected(_))
    ));
}

#[test]
fn connected_nodes_exchange_statutes_over_the_hub() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let a = hub_node(&hub, "a")?;
    let b = hub_node(&hub, "b")?;
    let v = VersionedStatute::new_at(
        statute("law-1", "T").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        NodeId::new("a"),
        42,
    );
    a.send_statute(&NodeId::new("b"), &v)?;
    assert_eq!(b.receive_statutes(), vec![v]);
    assert!(b.receive_statutes().is_empty());
    // Unknown peers are a not-delivered error.
    let err = a.send_checked(&NodeId::new("nobody"), &NodeMessage::Digest(Vec::new()));
    assert!(matches!(
        err,
        Err(DistributedError::Transport(TransportError::UnknownPeer(_)))
    ));
    Ok(())
}

#[test]
fn undecodable_messages_are_reported() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let raw = hub.join(PeerId::new("raw")?)?;
    let b = hub_node(&hub, "b")?;
    raw.send(&PeerId::new("b")?, b"not a message")?;
    assert!(b.receive_statutes().is_empty());
    let rejections = b.take_rejections();
    assert_eq!(rejections.len(), 1);
    assert_eq!(rejections[0].from, "raw");
    Ok(())
}

#[test]
fn registries_converge_over_the_hub() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let mut a = DistributedRegistry::new(hub_node(&hub, "a")?).with_clock(fixed_clock());
    let mut b = DistributedRegistry::new(hub_node(&hub, "b")?).with_clock(fixed_clock());
    a.add_local(statute("law-a", "A"));
    b.add_local(statute("law-b", "B"));
    for (id, registry) in [("law-a", &a), ("law-b", &b)] {
        let target = if id == "law-a" { "b" } else { "a" };
        let v = registry.get_versioned(id).ok_or("missing")?.clone();
        registry.node().send_statute(&NodeId::new(target), &v)?;
    }
    a.sync_report(&GossipProtocol::default());
    b.sync_report(&GossipProtocol::default());
    assert_eq!(a.len(), 2);
    assert_eq!(b.len(), 2);
    assert_eq!(a.get_versioned("law-b"), b.get_versioned("law-b"));
    Ok(())
}

#[test]
fn nodes_exchange_statutes_over_loopback_tcp() -> TestResult {
    let (ta, tb) = crate::transport::test_support::signed_pair(
        "a",
        "b",
        crate::transport::test_support::quick(),
        crate::transport::test_support::quick(),
    )?;
    let a = LocalNode::connected(Arc::new(ta), [NodeId::new("b")]);
    let b = LocalNode::connected(Arc::new(tb), [NodeId::new("a")]);
    let v = VersionedStatute::new_at(statute("law-1", "Over TCP"), NodeId::new("a"), 7);
    a.send_statute(&NodeId::new("b"), &v)?;
    // The send returned after the acknowledgement: the message is in b's
    // inbox, but receive_statutes does not wait, so poll briefly.
    let mut received = Vec::new();
    for _ in 0..200 {
        received = b.receive_statutes();
        if !received.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(received, vec![v]);
    Ok(())
}

#[test]
fn select_peers_with_is_seeded_and_excludes_current() {
    let gossip = GossipProtocol::new();
    let nodes: Vec<NodeId> = (0..10).map(|i| NodeId::new(format!("n{i}"))).collect();
    let me = NodeId::new("n0");
    let a = gossip.select_peers_with(&nodes, &me, 3, &mut SimRng::seed_from_u64(7));
    let b = gossip.select_peers_with(&nodes, &me, 3, &mut SimRng::seed_from_u64(7));
    assert_eq!(a, b);
    assert_eq!(a.len(), 3);
    assert!(!a.contains(&me));
    let mut distinct = a.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 3);
    // Duplicates in the input count once; asking for more gives all.
    let doubled: Vec<NodeId> = nodes.iter().chain(nodes.iter()).cloned().collect();
    assert_eq!(
        gossip
            .select_peers_with(&doubled, &me, 50, &mut SimRng::seed_from_u64(1))
            .len(),
        9
    );
}

#[test]
fn select_peers_from_system_entropy_picks_distinct_other_peers() {
    let gossip = GossipProtocol::new();
    assert_eq!(gossip.sync_interval(), 1000);
    assert_eq!(gossip.max_batch_size(), 100);
    let nodes: Vec<NodeId> = (0..3).map(|i| NodeId::new(format!("node-{i}"))).collect();
    let current = NodeId::new("node-0");
    let peers = gossip.select_peers(&nodes, &current, 2);
    assert_eq!(peers.len(), 2);
    assert!(!peers.contains(&current));
    assert_ne!(peers[0], peers[1]);
}

#[test]
fn select_peers_with_draws_subsets_uniformly() {
    // 4 candidates, subsets of 2: 6 subsets, each with probability 1/6.
    // Pearson's chi-square over 12,000 draws, 5 degrees of freedom; the
    // 0.999 quantile is 20.515 (checked in python3 with the regularized
    // incomplete gamma function). 0.1.6's first-N choice always gave the
    // same subset (statistic 60,000).
    let gossip = GossipProtocol::new();
    let nodes: Vec<NodeId> = (0..5).map(|i| NodeId::new(format!("n{i}"))).collect();
    let me = NodeId::new("n0");
    let mut rng = SimRng::seed_from_u64(20_261_223);
    let mut counts: HashMap<Vec<NodeId>, u32> = HashMap::new();
    let draws = 12_000u32;
    for _ in 0..draws {
        let mut chosen = gossip.select_peers_with(&nodes, &me, 2, &mut rng);
        chosen.sort();
        *counts.entry(chosen).or_default() += 1;
    }
    assert_eq!(counts.len(), 6);
    let expected = f64::from(draws) / 6.0;
    let statistic: f64 = counts
        .values()
        .map(|&c| (f64::from(c) - expected).powi(2) / expected)
        .sum();
    assert!(statistic < 20.515, "chi-square {statistic}");
}

#[test]
fn gossip_converges_three_registries() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let names = ["a", "b", "c"];
    let mut registries = Vec::new();
    for name in names {
        let mut r = DistributedRegistry::new(hub_node(&hub, name)?).with_clock(fixed_clock());
        r.add_local(statute(&format!("law-{name}"), name));
        registries.push(r);
    }
    // A concurrent edit of one statute on two nodes.
    let shared = VersionedStatute::new_at(statute("shared", "from a"), NodeId::new("a"), 10);
    let other = VersionedStatute::new_at(statute("shared", "from b"), NodeId::new("b"), 20);
    registries[0].merge_checked(shared);
    registries[1].merge_checked(other);

    let peers: Vec<NodeId> = names.iter().map(|n| NodeId::new(*n)).collect();
    let protocol = GossipProtocol::with_config(0, 2);
    let mut rng = SimRng::seed_from_u64(3);
    let mut rounds = 0;
    loop {
        for r in &registries {
            let report = r.gossip_round(&protocol, &peers, 1, &mut rng);
            assert!(report.failed.is_empty(), "{:?}", report.failed);
        }
        // Deliver until quiet.
        for _ in 0..4 {
            for r in &mut registries {
                let report = r.sync_report(&protocol);
                assert!(report.send_failures.is_empty());
            }
        }
        rounds += 1;
        let digests: Vec<_> = registries.iter().map(DistributedRegistry::digest).collect();
        if registries.iter().all(|r| r.len() == 4) && digests.windows(2).all(|w| w[0] == w[1]) {
            break;
        }
        assert!(rounds < 30, "no convergence after {rounds} rounds");
    }
    for r in &registries {
        // Last write wins: the later timestamp.
        assert_eq!(r.get("shared").map(|s| s.title.as_str()), Some("from b"));
    }
    Ok(())
}

#[test]
fn test_shard_router() {
    let router = ShardRouter::new(4);
    assert_eq!(router.num_shards(), 4);
    let shard1 = router.assign_shard("statute-1");
    assert_eq!(shard1, router.assign_shard("statute-1"));
    assert!(router.assign_shard("statute-2").as_u32() < 4);
}

#[test]
fn zero_shard_router_does_not_panic() {
    // 0.1.6 divided by zero.
    let router = ShardRouter::new(0);
    assert_eq!(router.assign_shard("x"), ShardId::new(0));
    assert!(matches!(
        router.try_assign_shard("x"),
        Err(DistributedError::NoShards)
    ));
    assert!(matches!(
        ShardRouter::try_new(0),
        Err(DistributedError::NoShards)
    ));
    let mut engine = DistributedEntailmentEngine::new(router);
    assert!(matches!(
        engine.add_statute(statute("x", "X")),
        Err(DistributedError::NoShards)
    ));
}

#[test]
fn test_distributed_entailment_engine() {
    let router = ShardRouter::new(4);
    let mut engine = DistributedEntailmentEngine::new(router);
    engine.add_shard(ShardId::new(0), LocalNode::new(NodeId::new("node-1")));
    assert_eq!(engine.shard_count(), 1);
}

fn sample_statutes() -> Vec<Statute> {
    (0..12)
        .map(|i| {
            let s = statute(&format!("law-{i}"), &format!("Law {i}"));
            match i % 3 {
                0 => s.with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
                1 => s.with_precondition(Condition::income(ComparisonOp::LessThan, 30_000)),
                _ => s,
            }
        })
        .collect()
}

fn context() -> AttributeBasedContext {
    let mut attributes = HashMap::new();
    attributes.insert("age".to_string(), "30".to_string());
    attributes.insert("income".to_string(), "50000".to_string());
    AttributeBasedContext::new(attributes)
}

#[test]
fn distributed_entailment_equals_single_node_engine() -> TestResult {
    let statutes = sample_statutes();
    let mut engine = DistributedEntailmentEngine::new(ShardRouter::try_new(3)?);
    let shards: Vec<Arc<LocalShard>> = (0..3).map(|_| Arc::new(LocalShard::new())).collect();
    for (i, shard) in shards.iter().enumerate() {
        engine.add_entailment_shard(
            ShardId::new(i as u32),
            Arc::clone(shard) as Arc<dyn EntailmentShard>,
        );
    }
    for s in &statutes {
        engine.add_statute(s.clone())?;
    }
    // The statutes really are spread over the shards.
    assert!(shards.iter().filter(|s| !s.is_empty()).count() >= 2);
    let expected = EntailmentEngine::new(statutes).entail(&context());
    let got = engine.entail(&context()).into_complete()?;
    assert_eq!(got, expected);
    assert!(got.iter().any(|r| r.conditions_satisfied));
    assert!(got.iter().any(|r| !r.conditions_satisfied));
    Ok(())
}

#[test]
fn missing_shard_evaluator_is_an_error() -> TestResult {
    let mut engine = DistributedEntailmentEngine::new(ShardRouter::try_new(2)?);
    engine.add_entailment_shard(ShardId::new(0), Arc::new(LocalShard::new()));
    let mut saw_missing = false;
    for s in sample_statutes() {
        if let Err(DistributedError::MissingShard(1)) = engine.add_statute(s) {
            saw_missing = true;
        }
    }
    assert!(saw_missing);
    Ok(())
}

struct FailingShard;

impl EntailmentShard for FailingShard {
    fn store(&self, _: u64, _: Statute) -> Result<(), String> {
        Ok(())
    }
    fn entail(&self, _: &ShardQuery) -> Result<Vec<ShardResult>, String> {
        Err("disk on fire".to_string())
    }
}

/// Stores, then answers with nothing (lost its statutes).
struct AmnesiacShard;

impl EntailmentShard for AmnesiacShard {
    fn store(&self, _: u64, _: Statute) -> Result<(), String> {
        Ok(())
    }
    fn entail(&self, _: &ShardQuery) -> Result<Vec<ShardResult>, String> {
        Ok(Vec::new())
    }
}

#[test]
fn failing_and_amnesiac_shards_make_the_result_incomplete() -> TestResult {
    for bad in [
        Arc::new(FailingShard) as Arc<dyn EntailmentShard>,
        Arc::new(AmnesiacShard),
    ] {
        let mut engine = DistributedEntailmentEngine::new(ShardRouter::try_new(2)?);
        engine.add_entailment_shard(ShardId::new(0), Arc::new(LocalShard::new()));
        engine.add_entailment_shard(ShardId::new(1), bad);
        for s in sample_statutes() {
            engine.add_statute(s)?;
        }
        let outcome = engine.entail(&context());
        assert!(!outcome.is_complete());
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].0, ShardId::new(1));
        assert!(!outcome.results.is_empty());
        assert!(outcome.into_complete().is_err());
    }
    Ok(())
}

/// Blocks until released.
struct BlockedShard {
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl EntailmentShard for BlockedShard {
    fn store(&self, _: u64, _: Statute) -> Result<(), String> {
        Ok(())
    }
    fn entail(&self, _: &ShardQuery) -> Result<Vec<ShardResult>, String> {
        let _ = lock(&self.release).recv();
        Ok(Vec::new())
    }
}

#[test]
fn coordinator_reports_a_hung_shard_and_merges_the_others() -> TestResult {
    let (release, wait) = std::sync::mpsc::channel();
    let mut engine = DistributedEntailmentEngine::new(ShardRouter::try_new(2)?)
        .with_coordinator(CrossShardCoordinator::with_timeout(200));
    engine.add_entailment_shard(ShardId::new(0), Arc::new(LocalShard::new()));
    engine.add_entailment_shard(
        ShardId::new(1),
        Arc::new(BlockedShard {
            release: Mutex::new(wait),
        }),
    );
    for s in sample_statutes() {
        engine.add_statute(s)?;
    }
    let started = std::time::Instant::now();
    let outcome = engine.entail(&context());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(outcome.timed_out, vec![ShardId::new(1)]);
    assert!(outcome.failed.is_empty());
    let on_shard_0 = sample_statutes()
        .iter()
        .filter(|s| ShardRouter::new(2).assign_shard(&s.id) == ShardId::new(0))
        .count();
    assert_eq!(outcome.results.len(), on_shard_0);
    let _ = release.send(());
    Ok(())
}

#[test]
fn scatter_gather_separates_answers_failures_and_panics() {
    let coordinator = CrossShardCoordinator::with_timeout(2_000);
    type Task = Box<dyn FnOnce() -> Result<u32, String> + Send>;
    let tasks: Vec<(ShardId, Task)> = vec![
        (ShardId::new(0), Box::new(|| Ok(10))),
        (ShardId::new(1), Box::new(|| Err("refused".to_string()))),
        (ShardId::new(2), Box::new(|| panic!("boom"))),
        (ShardId::new(3), Box::new(|| Ok(13))),
    ];
    let outcome = coordinator.scatter_gather(tasks);
    assert_eq!(
        outcome.responses,
        vec![(ShardId::new(0), 10), (ShardId::new(3), 13)]
    );
    assert_eq!(outcome.failed.len(), 2);
    assert!(outcome.timed_out.is_empty());
}

#[test]
#[allow(deprecated)]
fn test_cross_shard_coordinator() {
    let coordinator = CrossShardCoordinator::new();
    assert_eq!(coordinator.timeout(), 5000);
    let shards = vec![ShardId::new(0), ShardId::new(1), ShardId::new(0)];
    assert_eq!(
        coordinator.coordinate_query(&shards),
        vec![ShardId::new(0), ShardId::new(1)]
    );
}

#[test]
fn test_coordinator_aggregate() {
    let coordinator = CrossShardCoordinator::new();
    let results = vec![vec![1, 2, 3], vec![4, 5], vec![6]];
    assert_eq!(
        coordinator.aggregate_results(results),
        vec![1, 2, 3, 4, 5, 6]
    );
}

#[test]
fn remote_shards_over_the_hub_match_the_single_node_engine() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let mut servers = Vec::new();
    let mut engine = DistributedEntailmentEngine::new(ShardRouter::try_new(2)?);
    for i in 0..2u32 {
        let server_name = format!("shard-server-{i}");
        let server_end = Arc::new(hub.join(PeerId::new(server_name.clone())?)?);
        let client_name = PeerId::new(format!("client-{i}"))?;
        servers.push(ShardServer::spawn(
            server_end,
            Arc::new(LocalShard::new()),
            ShardServerPolicy::coordinators([client_name.clone()]),
        )?);
        let client_end = Arc::new(hub.join(client_name)?);
        engine.add_entailment_shard(
            ShardId::new(i),
            Arc::new(RemoteShard::new(
                client_end,
                PeerId::new(server_name)?,
                Duration::from_secs(5),
            )),
        );
    }
    let statutes = sample_statutes();
    for s in &statutes {
        engine.add_statute(s.clone())?;
    }
    let expected = EntailmentEngine::new(statutes).entail(&context());
    assert_eq!(engine.entail(&context()).into_complete()?, expected);
    for server in servers {
        server.stop();
    }
    Ok(())
}

#[test]
fn remote_shard_without_server_times_out() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let _silent = hub.join(PeerId::new("silent")?)?;
    let client = RemoteShard::new(
        Arc::new(hub.join(PeerId::new("client")?)?),
        PeerId::new("silent")?,
        Duration::from_millis(100),
    );
    let err = client.store(0, statute("x", "X")).unwrap_err();
    assert!(err.contains("no answer"), "{err}");
    Ok(())
}

fn sample_messages() -> Vec<wire::WireMessage> {
    let mut clock = VectorClock::new();
    clock.increment(&NodeId::new("a"));
    clock.increment(&NodeId::new("b"));
    let v = VersionedStatute {
        statute: statute("law-1", "T")
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        version: clock.clone(),
        modified_by: NodeId::new("b"),
        timestamp: 99,
    };
    let mut attributes = HashMap::new();
    attributes.insert("age".to_string(), "30".to_string());
    let result = EntailmentEngine::new(vec![v.statute.clone()]).entail(&context());
    vec![
        wire::WireMessage::Statute(Box::new(v.clone())),
        wire::WireMessage::Digest(vec![("law-1".to_string(), clock.clone())]),
        wire::WireMessage::DigestReply(vec![("law-2".to_string(), clock)]),
        wire::WireMessage::ShardStore {
            request: 1,
            sequence: 4,
            statute: Box::new(v.statute),
        },
        wire::WireMessage::ShardQuery {
            request: 2,
            attributes,
            max_depth: 100,
        },
        wire::WireMessage::ShardAnswer {
            request: 2,
            outcome: Ok(vec![(4, result[0].clone())]),
        },
        wire::WireMessage::ShardAnswer {
            request: 3,
            outcome: Err("no".to_string()),
        },
    ]
}

#[test]
fn wire_messages_round_trip() {
    for message in sample_messages() {
        let bytes = message.encode().unwrap();
        let decoded = wire::WireMessage::decode(&bytes).unwrap();
        // Encoding is deterministic (sorted clocks; JSON maps are ordered),
        // so equal bytes mean an equal message.
        assert_eq!(decoded.encode().unwrap(), bytes);
    }
}

#[test]
fn wire_rejects_bad_headers_and_unknown_members() {
    assert!(wire::WireMessage::decode(b"").is_err());
    assert!(wire::WireMessage::decode(b"LGD\x02\x01{}").is_err());
    assert!(wire::WireMessage::decode(b"LGD\x01\x09{}").is_err());
    let mut extra = b"LGD\x01\x02".to_vec();
    extra.extend_from_slice(br#"{"entries":[],"x":1}"#);
    assert!(wire::WireMessage::decode(&extra).is_err());
    let mut fine = b"LGD\x01\x02".to_vec();
    fine.extend_from_slice(br#"{"entries":[]}"#);
    assert!(wire::WireMessage::decode(&fine).is_ok());
    let doubled = br#"{"entries":[["s",[["a",1],["a",2]]]]}"#;
    let mut bytes = b"LGD\x01\x02".to_vec();
    bytes.extend_from_slice(doubled);
    assert!(wire::WireMessage::decode(&bytes).is_err());
}

proptest! {
    #[test]
    fn wire_decode_never_panics_on_mutated_messages(
        which in 0usize..7,
        edits in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..8),
        cut in any::<usize>(),
    ) {
        let messages = sample_messages();
        let mut bytes = messages[which].encode().unwrap();
        for (pos, byte) in edits {
            let len = bytes.len();
            bytes[pos % len] = byte;
        }
        let _ = wire::WireMessage::decode(&bytes);
        let len = bytes.len();
        let _ = wire::WireMessage::decode(&bytes[..cut % (len + 1)]);
    }
}
