use super::log::{Counts, Entry, entry_hash};
use super::*;
use crate::storage::AuditStorage;
use crate::{Actor, AuditTrail, DecisionContext, DecisionResult, EventType};
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use legalis_core::transport::hub::{HubEndpoint, HubLimits, InProcessHub};
use std::sync::atomic::{AtomicBool, Ordering};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_millis(20);

fn at(second: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, second)
        .single()
        .unwrap_or_default()
}

fn create_test_record() -> AuditRecord {
    record_at("TEST-1", 0)
}

fn record_at(statute: &str, second: u32) -> AuditRecord {
    let mut record = AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "test".to_string(),
        },
        statute.to_string(),
        Uuid::new_v4(),
        DecisionContext::default(),
        DecisionResult::Deterministic {
            effect_applied: "allowed".to_string(),
            parameters: std::collections::HashMap::new(),
        },
        None,
    );
    record.timestamp = at(second);
    record.record_hash = record.compute_hash();
    record
}

/// A hub endpoint whose link can be cut (sends fail as unreachable).
struct Link {
    inner: HubEndpoint,
    cut: Arc<AtomicBool>,
}

impl Transport for Link {
    fn local_peer(&self) -> &PeerId {
        self.inner.local_peer()
    }
    fn max_payload(&self) -> usize {
        self.inner.max_payload()
    }
    fn authenticates_peers(&self) -> bool {
        self.inner.authenticates_peers()
    }
    fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError> {
        if self.cut.load(Ordering::SeqCst) {
            return Err(TransportError::Unreachable {
                peer: to.to_string(),
                reason: "link cut".into(),
            });
        }
        self.inner.send(to, payload)
    }
    fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError> {
        self.inner.recv_timeout(timeout)
    }
    fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
        self.inner.try_recv()
    }
}

struct Pair {
    a: PartitionTolerantStorage,
    b: PartitionTolerantStorage,
    cut: Arc<AtomicBool>,
    clock: Arc<FixedClock>,
}

fn pair(strategy: ConflictStrategy) -> Result<Pair, Box<dyn std::error::Error>> {
    let hub = InProcessHub::new(HubLimits::default());
    let cut = Arc::new(AtomicBool::new(false));
    let clock = Arc::new(FixedClock::new(at(0)));
    let config = PartitionTolerantConfig {
        conflict_strategy: strategy,
        ..Default::default()
    };
    let node =
        |name: &str, other: &str| -> Result<PartitionTolerantStorage, Box<dyn std::error::Error>> {
            let link = Link {
                inner: hub.join(PeerId::new(name)?)?,
                cut: Arc::clone(&cut),
            };
            Ok(PartitionTolerantStorage::connected(
                NodeId::new(name),
                config.clone(),
                Arc::new(link),
                [NodeId::new(other)],
            )?
            .with_clock(clock.clone())
            .with_heartbeat_timeout(Duration::from_secs(5)))
        };
    Ok(Pair {
        a: node("a", "b")?,
        b: node("b", "a")?,
        cut,
        clock,
    })
}

fn converge(a: &PartitionTolerantStorage, b: &PartitionTolerantStorage) -> AuditResult<()> {
    for _ in 0..4 {
        a.sync_round(WAIT)?;
        b.sync_round(WAIT)?;
    }
    Ok(())
}

fn ids(storage: &PartitionTolerantStorage) -> AuditResult<Vec<Uuid>> {
    Ok(storage.get_all()?.into_iter().map(|r| r.id).collect())
}

#[test]
fn test_partition_tolerant_config() {
    let config = PartitionTolerantConfig::default();
    assert_eq!(config.conflict_strategy, ConflictStrategy::LastWriteWins);
    assert_eq!(config.max_pending_writes, 10000);
    assert!(config.enable_read_repair);
}

#[test]
fn test_versioned_record() {
    let record = create_test_record();
    let mut versioned = VersionedRecord::new(record, VectorClock::new(), NodeId::new("node-1"));
    assert!(!versioned.is_conflicted);
    versioned.add_version(create_test_record());
    assert!(versioned.is_conflicted);
    assert_eq!(versioned.versions.len(), 1);
}

#[test]
fn test_conflict_resolution_last_write_wins() {
    let record1 = record_at("s", 0);
    let mut record2 = record_at("s", 10);
    record2.id = record1.id;
    let mut versioned = VersionedRecord::new(record1, VectorClock::new(), NodeId::new("node-1"));
    versioned.add_version(record2.clone());
    versioned.resolve_conflict(ConflictStrategy::LastWriteWins);
    assert!(!versioned.is_conflicted);
    assert_eq!(versioned.record.timestamp, record2.timestamp);
}

#[test]
fn test_conflict_resolution_first_write_wins() {
    let record1 = create_test_record();
    let mut record2 = create_test_record();
    record2.id = record1.id;
    let mut versioned =
        VersionedRecord::new(record1.clone(), VectorClock::new(), NodeId::new("node-1"));
    versioned.add_version(record2);
    versioned.resolve_conflict(ConflictStrategy::FirstWriteWins);
    assert!(!versioned.is_conflicted);
    assert_eq!(versioned.record.id, record1.id);
    assert_eq!(versioned.versions.len(), 0);
}

#[test]
fn standalone_node_keeps_writes_and_flags() -> TestResult {
    let mut storage =
        PartitionTolerantStorage::new(NodeId::new("node-1"), PartitionTolerantConfig::default());
    assert!(!storage.is_partitioned_status()?);
    assert_eq!(storage.count()?, 0);

    // A manual partition does not hide local writes, and without members
    // nothing is pending.
    storage.mark_partitioned()?;
    assert!(storage.is_partitioned_status()?);
    let record = create_test_record();
    storage.store(record.clone())?;
    assert_eq!(storage.count()?, 1);
    assert_eq!(storage.pending_write_count()?, 0);
    storage.mark_healed()?;
    assert!(!storage.is_partitioned_status()?);
    assert_eq!(storage.get(record.id)?.id, record.id);
    Ok(())
}

#[test]
fn test_get_by_statute() -> TestResult {
    let mut storage =
        PartitionTolerantStorage::new(NodeId::new("node-1"), PartitionTolerantConfig::default());
    storage.store(record_at("STATUTE-1", 1))?;
    storage.store(record_at("STATUTE-2", 2))?;
    let results = storage.get_by_statute("STATUTE-1")?;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].statute_id, "STATUTE-1");
    assert_eq!(storage.get_by_time_range(at(2), at(3))?.len(), 1);
    assert_eq!(
        storage.get_by_subject(results[0].subject_id)?[0].id,
        results[0].id
    );
    assert!(storage.get_conflicted_records()?.is_empty());
    Ok(())
}

#[test]
fn test_resolve_conflict_manually() -> TestResult {
    let mut storage =
        PartitionTolerantStorage::new(NodeId::new("node-1"), PartitionTolerantConfig::default());
    let record = create_test_record();
    storage.store(record.clone())?;
    let mut resolved = record.clone();
    resolved.statute_id = "RESOLVED".to_string();
    storage.resolve_conflict(&record.id, resolved)?;
    assert_eq!(storage.get(record.id)?.statute_id, "RESOLVED");
    assert_eq!(storage.count()?, 1);
    assert!(matches!(
        storage.resolve_conflict(&Uuid::new_v4(), create_test_record()),
        Err(AuditError::StorageError(_))
    ));
    let missing = create_test_record();
    assert!(matches!(
        storage.resolve_conflict(&missing.id, missing.clone()),
        Err(AuditError::RecordNotFound(_))
    ));
    Ok(())
}

#[test]
fn trail_on_one_node_verifies() -> TestResult {
    let storage =
        PartitionTolerantStorage::new(NodeId::new("node-1"), PartitionTolerantConfig::default());
    let mut trail = AuditTrail::with_storage(Box::new(storage));
    for i in 0..3 {
        trail.record(record_at(&format!("s-{i}"), i))?;
    }
    assert!(trail.verify_integrity()?);
    Ok(())
}

#[test]
fn unauthenticated_transport_is_refused() -> TestResult {
    #[derive(Debug)]
    struct Plain(HubEndpoint);
    impl Transport for Plain {
        fn local_peer(&self) -> &PeerId {
            self.0.local_peer()
        }
        fn max_payload(&self) -> usize {
            self.0.max_payload()
        }
        fn authenticates_peers(&self) -> bool {
            false
        }
        fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError> {
            self.0.send(to, payload)
        }
        fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError> {
            self.0.recv_timeout(timeout)
        }
        fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
            self.0.try_recv()
        }
    }
    let hub = InProcessHub::new(HubLimits::default());
    let plain = || -> Result<Arc<dyn Transport>, Box<dyn std::error::Error>> {
        Ok(Arc::new(Plain(hub.join(PeerId::new("a")?)?)))
    };
    let config = PartitionTolerantConfig::default();
    assert!(
        PartitionTolerantStorage::connected(
            NodeId::new("a"),
            config.clone(),
            plain()?,
            [NodeId::new("b")]
        )
        .is_err()
    );
    let hub2 = InProcessHub::new(HubLimits::default());
    let wrong_name: Arc<dyn Transport> = Arc::new(hub2.join(PeerId::new("x")?)?);
    assert!(
        PartitionTolerantStorage::connected(
            NodeId::new("a"),
            config.clone(),
            wrong_name,
            [NodeId::new("b")]
        )
        .is_err()
    );
    let hub3 = InProcessHub::new(HubLimits::default());
    let insecure: Arc<dyn Transport> = Arc::new(Plain(hub3.join(PeerId::new("a")?)?));
    let storage = PartitionTolerantStorage::insecure_trust_claimed_sender_names(
        NodeId::new("a"),
        config,
        insecure,
        [NodeId::new("b"), NodeId::new("a")],
    )?;
    assert_eq!(storage.members()?, vec![NodeId::new("b")]);
    Ok(())
}

/// The scenario of the item: two in-process nodes, the link is dropped,
/// both sides write, the link heals, both converge.
#[test]
fn two_nodes_converge_after_a_partition() -> TestResult {
    let Pair { a, b, cut, clock } = pair(ConflictStrategy::LastWriteWins)?;
    let mut a = a;
    let mut b = b;
    let shared = a.append_linked(record_at("before", 1))?;
    converge(&a, &b)?;
    assert_eq!(ids(&b)?, vec![shared.id]);
    assert_eq!(a.pending_write_count()?, 0);
    assert!(!a.is_partitioned_status()?);

    // The link drops: both sides keep taking writes.
    cut.store(true, Ordering::SeqCst);
    let left = a.append_linked(record_at("left", 2))?;
    let right1 = b.append_linked(record_at("right-1", 3))?;
    let right2 = b.append_linked(record_at("right-2", 4))?;
    let report = a.sync_round(WAIT)?;
    assert_eq!(report.unreachable, vec![NodeId::new("b")]);
    b.sync_round(WAIT)?;
    assert_eq!(a.count()?, 2);
    assert_eq!(b.count()?, 3);
    assert_eq!(a.pending_write_count()?, 1);
    assert_eq!(b.pending_write_count()?, 2);

    // The failure detector notices once the timeout has passed.
    clock.advance(chrono::Duration::seconds(6));
    assert!(a.is_partitioned_status()?);
    assert_eq!(b.suspected_peers()?, vec![NodeId::new("a")]);

    // Heal.
    cut.store(false, Ordering::SeqCst);
    converge(&a, &b)?;
    assert!(!a.is_partitioned_status()?);
    assert!(!b.is_partitioned_status()?);
    assert_eq!(a.pending_write_count()?, 0);
    assert_eq!(b.pending_write_count()?, 0);
    assert_eq!(a.count()?, 4);
    assert_eq!(ids(&a)?, ids(&b)?);
    assert_eq!(a.get_last_hash()?, b.get_last_hash()?);
    for id in [left.id, right1.id, right2.id] {
        assert_eq!(a.get(id)?.record_hash, b.get(id)?.record_hash);
    }

    // The two sides forked the chain; the history says so, both agree.
    let history_a = a.verify_replicated_history()?;
    assert_eq!(history_a, b.verify_replicated_history()?);
    assert_eq!(history_a.entries, 4);
    assert_eq!(history_a.forks, 1);
    assert!(history_a.dangling_links.is_empty());

    // A write after the heal links to the merged head and reaches b.
    let after = b.append_linked(record_at("after", 5))?;
    assert_eq!(after.previous_hash, a.get_last_hash()?);
    converge(&a, &b)?;
    assert_eq!(a.get_last_hash()?, Some(after.record_hash));
    assert_eq!(a.refused_count()?, 0);
    assert_eq!(b.refused_count()?, 0);
    Ok(())
}

#[test]
fn manual_isolation_sends_and_takes_nothing() -> TestResult {
    let Pair { a, b, .. } = pair(ConflictStrategy::LastWriteWins)?;
    let mut a = a;
    let mut b = b;
    a.mark_partitioned()?;
    a.store(record_at("a", 1))?;
    b.store(record_at("b", 2))?;
    assert_eq!(a.send_pulls()?.sent, 0);
    converge(&a, &b)?;
    assert_eq!(a.count()?, 1);
    assert_eq!(b.count()?, 1);
    assert!(a.is_partitioned_status()?);
    a.mark_healed()?;
    converge(&a, &b)?;
    assert_eq!(a.count()?, 2);
    assert_eq!(ids(&a)?, ids(&b)?);
    Ok(())
}

fn concurrent_versions(
    strategy: ConflictStrategy,
) -> Result<(Pair, AuditRecord, AuditRecord), Box<dyn std::error::Error>> {
    let pair = pair(strategy)?;
    let mut a = pair.a;
    let mut b = pair.b;
    let early = record_at("early", 1);
    let mut late = record_at("late", 9);
    late.id = early.id;
    late.record_hash = late.compute_hash();
    pair.cut.store(true, Ordering::SeqCst);
    // b writes the later timestamp first, so order of arrival is not what
    // decides.
    b.store(late.clone())?;
    a.store(early.clone())?;
    pair.cut.store(false, Ordering::SeqCst);
    converge(&a, &b)?;
    Ok((
        Pair {
            a,
            b,
            cut: pair.cut,
            clock: pair.clock,
        },
        early,
        late,
    ))
}

#[test]
fn concurrent_versions_follow_the_strategy() -> TestResult {
    let (pair, early, late) = concurrent_versions(ConflictStrategy::LastWriteWins)?;
    assert_eq!(pair.a.get(early.id)?.record_hash, late.record_hash);
    assert_eq!(pair.b.get(early.id)?.statute_id, "late");
    assert_eq!(pair.a.count()?, 1);
    assert!(pair.a.get_conflicted_records()?.is_empty());

    let (pair, early, _) = concurrent_versions(ConflictStrategy::FirstWriteWins)?;
    assert_eq!(pair.a.get(early.id)?.statute_id, "early");
    assert_eq!(pair.b.get(early.id)?.statute_id, "early");

    let (pair, early, late) = concurrent_versions(ConflictStrategy::KeepAll)?;
    let mut a = pair.a;
    let conflicted = a.get_conflicted_records()?;
    assert_eq!(conflicted.len(), 1);
    assert_eq!(conflicted[0].record.statute_id, "late");
    assert_eq!(conflicted[0].versions.len(), 1);
    assert_eq!(conflicted[0].versions[0].statute_id, "early");
    assert_eq!(conflicted[0].origin_node, NodeId::new("b"));
    assert_eq!(conflicted[0].vector_clock.get(&NodeId::new("b")), 1);
    assert_eq!(pair.b.get_conflicted_records()?.len(), 1);

    // A manual resolution supersedes both versions everywhere.
    let mut chosen = early.clone();
    chosen.statute_id = "chosen".into();
    a.resolve_conflict(&late.id, chosen)?;
    converge(&a, &pair.b)?;
    assert!(a.get_conflicted_records()?.is_empty());
    assert!(pair.b.get_conflicted_records()?.is_empty());
    assert_eq!(pair.b.get(early.id)?.statute_id, "chosen");
    Ok(())
}

#[test]
fn pending_writes_are_bounded() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let transport: Arc<dyn Transport> = Arc::new(hub.join(PeerId::new("a")?)?);
    let mut storage = PartitionTolerantStorage::connected(
        NodeId::new("a"),
        PartitionTolerantConfig {
            max_pending_writes: 2,
            ..Default::default()
        },
        transport,
        [NodeId::new("b")],
    )?;
    storage.store(record_at("1", 1))?;
    storage.store(record_at("2", 2))?;
    assert_eq!(storage.pending_write_count()?, 2);
    assert!(storage.store(record_at("3", 3)).is_err());
    Ok(())
}

/// A raw endpoint of member "b" that sends crafted messages to node "a".
struct Forger {
    a: PartitionTolerantStorage,
    b: HubEndpoint,
}

fn forger() -> Result<Forger, Box<dyn std::error::Error>> {
    let hub = InProcessHub::new(HubLimits::default());
    let transport: Arc<dyn Transport> = Arc::new(hub.join(PeerId::new("a")?)?);
    let a = PartitionTolerantStorage::connected(
        NodeId::new("a"),
        PartitionTolerantConfig::default(),
        transport,
        [NodeId::new("b")],
    )?;
    Ok(Forger {
        a,
        b: hub.join(PeerId::new("b")?)?,
    })
}

fn valid_entry(origin: &str, seq: u64, previous: Option<String>, record: AuditRecord) -> Entry {
    let mut clock = Counts::new();
    clock.insert(origin.to_string(), seq);
    let hash = entry_hash(origin, seq, &clock, previous.as_deref(), &record).unwrap_or_default();
    Entry {
        origin: origin.to_string(),
        seq,
        clock,
        previous,
        hash,
        record,
    }
}

fn entries_message(entries: Vec<Entry>) -> Vec<u8> {
    sync::encode(sync::Message::Entries {
        entries,
        more: false,
    })
    .unwrap_or_default()
}

#[test]
fn forged_entries_are_refused() -> TestResult {
    let f = forger()?;
    let a = PeerId::new("a")?;
    let first = valid_entry("b", 1, None, record_at("b-1", 1));

    let mut wrong_origin = valid_entry("c", 1, None, record_at("c", 1));
    wrong_origin.origin = "c".into();
    let mut bad_hash = first.clone();
    bad_hash.record.statute_id = "edited".into();
    let gap = valid_entry("b", 3, None, record_at("gap", 1));
    let mut bad_clock = first.clone();
    bad_clock.clock.insert("z".into(), 1);
    bad_clock.hash = entry_hash("b", 1, &bad_clock.clock, None, &bad_clock.record)?;
    let mut claims_mine = first.clone();
    claims_mine.clock.insert("a".into(), 5);
    claims_mine.hash = entry_hash("b", 1, &claims_mine.clock, None, &claims_mine.record)?;
    for forged in [wrong_origin, bad_hash, gap, bad_clock, claims_mine] {
        f.b.send(&a, &entries_message(vec![forged]))?;
    }
    f.b.send(&a, b"not json")?;
    f.b.send(
        &a,
        &sync::encode(sync::Message::Pull {
            after_seq: 0,
            limit: 1,
        })
        .unwrap_or_default()
        .iter()
        .map(|b| if *b == b'1' { b'2' } else { *b })
        .collect::<Vec<u8>>(),
    )?;
    f.a.process_incoming(WAIT)?;
    assert_eq!(f.a.count()?, 0);
    assert!(f.a.refused_count()? >= 6, "{:?}", f.a.refusals()?);

    // The valid entry is taken; a repeat is harmless; a different second
    // entry with the same number (equivocation) is refused.
    f.b.send(&a, &entries_message(vec![first.clone()]))?;
    f.b.send(&a, &entries_message(vec![first.clone()]))?;
    let other = valid_entry("b", 1, None, record_at("other", 2));
    f.b.send(&a, &entries_message(vec![other]))?;
    let refused = f.a.refused_count()?;
    f.a.process_incoming(WAIT)?;
    assert_eq!(f.a.count()?, 1);
    assert_eq!(f.a.refused_count()?, refused + 1);
    assert!(
        f.a.refusals()?
            .last()
            .is_some_and(|r| r.contains("equivocation"))
    );

    // An unlinked second entry is refused.
    let unlinked = valid_entry("b", 2, Some("sha256:00".into()), record_at("b-2", 3));
    f.b.send(&a, &entries_message(vec![unlinked]))?;
    f.a.process_incoming(WAIT)?;
    assert_eq!(f.a.count()?, 1);
    Ok(())
}

#[test]
fn messages_from_non_members_are_refused() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let transport: Arc<dyn Transport> = Arc::new(hub.join(PeerId::new("a")?)?);
    let a = PartitionTolerantStorage::connected(
        NodeId::new("a"),
        PartitionTolerantConfig::default(),
        transport,
        [NodeId::new("b")],
    )?;
    let outsider = hub.join(PeerId::new("mallory")?)?;
    let entry = valid_entry("mallory", 1, None, record_at("m", 1));
    outsider.send(&PeerId::new("a")?, &entries_message(vec![entry]))?;
    a.process_incoming(WAIT)?;
    assert_eq!(a.count()?, 0);
    assert_eq!(a.refused_count()?, 1);
    Ok(())
}

#[test]
fn mutated_messages_never_panic_or_change_entries() -> TestResult {
    let f = forger()?;
    let a = PeerId::new("a")?;
    let entry = valid_entry("b", 1, None, record_at("b-1", 1));
    let valid = entries_message(vec![entry.clone()]);
    // Deterministic mutations: every position, three kinds of change.
    for position in (0..valid.len()).step_by(3) {
        for kind in 0..3u8 {
            let mut mutated = valid.clone();
            match kind {
                0 => mutated[position] ^= 0x01,
                1 => mutated.truncate(position),
                _ => mutated.insert(position, b'"'),
            }
            f.b.send(&a, &mutated)?;
        }
        f.a.process_incoming(Duration::ZERO)?;
        // Whatever was taken is the valid entry and nothing else.
        if f.a.count()? > 0 {
            assert_eq!(
                f.a.get(entry.record.id)?.record_hash,
                entry.record.record_hash
            );
            assert_eq!(f.a.count()?, 1);
        }
    }
    assert!(f.a.verify_replicated_history().is_ok());
    Ok(())
}

#[test]
fn pull_replies_answer_only_with_own_entries() -> TestResult {
    let f = forger()?;
    let mut a = f.a;
    let mut record = record_at("a-1", 1);
    record = a.append_linked(record)?;
    let peer_a = PeerId::new("a")?;
    f.b.send(
        &peer_a,
        &sync::encode(sync::Message::Pull {
            after_seq: 0,
            limit: 10,
        })
        .unwrap_or_default(),
    )?;
    a.process_incoming(WAIT)?;
    let reply = f.b.recv_timeout(WAIT)?;
    let sync::Message::Entries { entries, more } = sync::decode(reply.payload())? else {
        return Err("expected entries".into());
    };
    assert!(!more);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].origin, "a");
    assert_eq!(entries[0].record.id, record.id);
    // The pull acknowledged nothing; a pull after 1 acknowledges the entry.
    assert_eq!(a.pending_write_count()?, 1);
    f.b.send(
        &peer_a,
        &sync::encode(sync::Message::Pull {
            after_seq: 1,
            limit: 10,
        })
        .unwrap_or_default(),
    )?;
    a.process_incoming(WAIT)?;
    assert_eq!(a.pending_write_count()?, 0);
    Ok(())
}

#[test]
fn long_logs_are_sent_in_several_messages() -> TestResult {
    let Pair { a, b, .. } = pair(ConflictStrategy::LastWriteWins)?;
    let mut a = a;
    for i in 0..(MAX_ENTRIES_PER_MESSAGE + 10) {
        a.append_linked(record_at(&format!("s-{i}"), 0))?;
    }
    converge(&a, &b)?;
    assert_eq!(b.count()?, MAX_ENTRIES_PER_MESSAGE + 10);
    assert_eq!(ids(&a)?, ids(&b)?);
    let trail = AuditTrail::with_storage(Box::new(b));
    assert!(trail.verify_integrity()?);
    Ok(())
}

#[test]
fn head_cannot_be_set_to_another_value() -> TestResult {
    let mut storage =
        PartitionTolerantStorage::new(NodeId::new("n"), PartitionTolerantConfig::default());
    storage.set_last_hash(None)?;
    let record = storage.append_linked(record_at("s", 1))?;
    storage.set_last_hash(Some(record.record_hash))?;
    assert!(storage.set_last_hash(Some("sha256:00".into())).is_err());
    Ok(())
}

/// Three members; `c` answers through a real store, `b` is a forger.
#[test]
fn a_false_claim_does_not_spread() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let clock = Arc::new(FixedClock::new(at(0)));
    let mut stores = Vec::new();
    for name in ["a", "c"] {
        let others = ["a", "b", "c"].into_iter().filter(|n| *n != name);
        stores.push(
            PartitionTolerantStorage::connected(
                NodeId::new(name),
                PartitionTolerantConfig::default(),
                Arc::new(hub.join(PeerId::new(name)?)?),
                others.map(NodeId::new),
            )?
            .with_clock(clock.clone()),
        );
    }
    let b = hub.join(PeerId::new("b")?)?;
    let mut c = stores.pop().ok_or("c")?;
    let mut a = stores.pop().ok_or("a")?;
    // b claims to have seen writes of c that c never made.
    let mut lie = valid_entry("b", 1, None, record_at("b-1", 1));
    lie.clock.insert("c".into(), 9_007_199_254_740_991);
    lie.hash = entry_hash("b", 1, &lie.clock, None, &lie.record)?;
    b.send(&PeerId::new("a")?, &entries_message(vec![lie]))?;
    a.process_incoming(WAIT)?;
    a.append_linked(record_at("a-1", 2))?;
    converge(&a, &c)?;
    assert!(
        ids(&c)?.contains(&a.get_all()?[0].id),
        "{:?}",
        c.refusals()?
    );
    c.append_linked(record_at("c-1", 3))?;
    converge(&a, &c)?;
    assert_eq!(c.count()?, 2, "{:?}", c.refusals()?);
    assert_eq!(ids(&a)?, ids(&c)?);
    Ok(())
}

/// An entry that arrives before one it had seen waits for it.
#[test]
fn entries_are_taken_in_causal_order() -> TestResult {
    let hub = InProcessHub::new(HubLimits::default());
    let a = PartitionTolerantStorage::connected(
        NodeId::new("a"),
        PartitionTolerantConfig::default(),
        Arc::new(hub.join(PeerId::new("a")?)?),
        ["b", "c"].map(NodeId::new),
    )?;
    let (b, c) = (hub.join(PeerId::new("b")?)?, hub.join(PeerId::new("c")?)?);
    let to = PeerId::new("a")?;
    let first = valid_entry("c", 1, None, record_at("c-1", 1));
    let mut later = valid_entry("b", 1, None, record_at("b-1", 2));
    later.clock.insert("c".into(), 1);
    later.hash = entry_hash("b", 1, &later.clock, None, &later.record)?;
    b.send(&to, &entries_message(vec![later.clone()]))?;
    a.process_incoming(WAIT)?;
    assert_eq!(a.count()?, 0);
    assert_eq!(a.refused_count()?, 0, "{:?}", a.refusals()?);
    c.send(&to, &entries_message(vec![first.clone()]))?;
    a.process_incoming(WAIT)?;
    assert_eq!(ids(&a)?, [first.record.id, later.record.id]);
    a.verify_replicated_history()?;
    Ok(())
}

#[test]
fn quorums_that_are_not_enforced_are_refused() -> TestResult {
    assert!(!PartitionTolerantConfig::default().quorum_writes);
    let mut writes = PartitionTolerantStorage::new(
        NodeId::new("a"),
        PartitionTolerantConfig {
            quorum_writes: true,
            ..Default::default()
        },
    );
    assert!(writes.append_linked(create_test_record()).is_err());
    assert!(writes.store(create_test_record()).is_err());
    assert_eq!(writes.count()?, 0);
    let mut reads = PartitionTolerantStorage::new(
        NodeId::new("a"),
        PartitionTolerantConfig {
            quorum_reads: true,
            ..Default::default()
        },
    );
    reads.append_linked(create_test_record())?;
    assert!(reads.get_all().is_err());
    assert!(reads.count().is_err());
    Ok(())
}

/// A page is followed by a pull only when it brought something new: asking
/// a member again for the page that was just refused would never end.
#[test]
fn a_refused_page_is_not_pulled_again() -> TestResult {
    let page = |entry: Entry| {
        sync::encode(sync::Message::Entries {
            entries: vec![entry],
            more: true,
        })
    };
    let f = forger()?;
    let a = PeerId::new("a")?;
    while f.b.try_recv()?.is_some() {}
    let good = valid_entry("b", 1, None, record_at("b-1", 1));
    let mut bad = good.clone();
    bad.record.statute_id = "edited".into();
    f.b.send(&a, &page(bad)?)?;
    f.a.process_incoming(WAIT)?;
    assert_eq!(f.a.refused_count()?, 1);
    assert!(f.b.try_recv()?.is_none(), "the page was asked for again");
    f.b.send(&a, &page(good)?)?;
    f.a.process_incoming(WAIT)?;
    assert_eq!(f.a.count()?, 1);
    let next = f.b.try_recv()?.ok_or("no pull of the next page")?;
    assert!(matches!(
        sync::decode(next.payload())?,
        sync::Message::Pull { after_seq: 1, .. }
    ));
    Ok(())
}
