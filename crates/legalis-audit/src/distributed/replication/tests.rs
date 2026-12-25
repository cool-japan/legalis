use super::*;
use crate::async_batch::LockedStorage;
use crate::chain::tests::sample;
use crate::storage::AuditStorage;
use crate::storage::memory::MemoryStorage;
use chrono::{TimeZone, Utc};
use legalis_core::clock::FixedClock;
use legalis_core::transport::hub::{HubLimits, InProcessHub};
use proptest::prelude::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

fn shared() -> SharedAuditStorage {
    let store: Box<dyn AuditStorage> = Box::new(MemoryStorage::new());
    Arc::new(Mutex::new(store))
}

fn append(store: &SharedAuditStorage, from: usize, n: usize) {
    let mut guard = store.lock().unwrap();
    for i in from..from + n {
        guard.append_linked(sample(i)).unwrap();
    }
}

fn records_of(store: &SharedAuditStorage) -> Vec<AuditRecord> {
    store.lock().unwrap().get_all().unwrap()
}

fn id(name: &str) -> NodeId {
    NodeId::new(name)
}

fn endpoint(hub: &InProcessHub, name: &str) -> Arc<dyn Transport> {
    Arc::new(hub.join(PeerId::new(name).unwrap()).unwrap())
}

/// Origin `a` serving `trail`, and `b` mirroring it into `replica`.
fn pair(
    hub: &InProcessHub,
    trail: &SharedAuditStorage,
    replica: &SharedAuditStorage,
) -> (DistributedAuditManager, DistributedAuditManager) {
    let a = DistributedAuditManager::new(id("a"), Arc::new(LockedStorage(trail.clone())))
        .connected(endpoint(hub, "a"), [id("b")])
        .unwrap();
    let b = DistributedAuditManager::new(id("b"), Arc::new(MemoryStorage::new()))
        .with_replica(id("a"), replica.clone())
        .connected(endpoint(hub, "b"), [id("a")])
        .unwrap();
    (a, b)
}

/// Runs `server` on another thread while `f` runs here.
fn serving<T>(server: &DistributedAuditManager, f: impl FnOnce() -> T) -> T {
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::SeqCst) {
                let _ = server.process_incoming(Duration::from_millis(20));
            }
        });
        let out = f();
        stop.store(true, Ordering::SeqCst);
        out
    })
}

#[test]
fn a_replica_receives_the_whole_trail_in_verified_batches() {
    let hub = InProcessHub::new(HubLimits::default());
    let (trail, replica) = (shared(), shared());
    append(&trail, 1, MAX_PULL_RECORDS + 44);
    let (a, b) = pair(&hub, &trail, &replica);
    let status = serving(&a, || b.sync_from(&id("a"), Duration::from_secs(20))).unwrap();
    assert!(status.caught_up);
    assert_eq!(status.records, MAX_PULL_RECORDS + 44);
    let original = records_of(&trail);
    let copy = records_of(&replica);
    assert_eq!(copy.len(), original.len());
    for (x, y) in original.iter().zip(&copy) {
        assert_eq!(x.id, y.id);
        assert_eq!(x.record_hash, y.record_hash);
    }
    crate::chain::verify_chain(&copy).unwrap();
    assert_eq!(status.head, original.last().map(|r| r.record_hash.clone()));
    assert_eq!(a.refused_count(), 0);
    assert_eq!(b.refused_count(), 0);
}

#[test]
fn a_heartbeat_of_a_longer_trail_makes_the_replica_pull() {
    let hub = InProcessHub::new(HubLimits::default());
    let (trail, replica) = (shared(), shared());
    append(&trail, 1, 3);
    let (a, b) = pair(&hub, &trail, &replica);
    let wait = Duration::from_millis(200);

    let outcomes = a.send_heartbeats().unwrap();
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].result.is_ok());
    assert_eq!(b.process_incoming(wait).unwrap(), 1); // heartbeat -> pull
    assert_eq!(a.process_incoming(wait).unwrap(), 1); // pull -> records
    assert_eq!(b.process_incoming(wait).unwrap(), 1); // records stored
    assert_eq!(records_of(&replica).len(), 3);
    let info = b.get_node(&id("a")).unwrap();
    assert_eq!(info.status, NodeStatus::Active);
    assert_eq!(info.record_count, 3);

    // The origin grows; the next heartbeat brings only the new records.
    append(&trail, 4, 2);
    a.send_heartbeats().unwrap();
    b.process_incoming(wait).unwrap();
    a.process_incoming(wait).unwrap();
    b.process_incoming(wait).unwrap();
    let copy = records_of(&replica);
    assert_eq!(copy.len(), 5);
    crate::chain::verify_chain(&copy).unwrap();
    assert!(b.replica_status(&id("a")).unwrap().caught_up);

    // An up-to-date replica does not pull.
    a.send_heartbeats().unwrap();
    b.process_incoming(wait).unwrap();
    assert_eq!(a.process_incoming(Duration::from_millis(20)).unwrap(), 0);
}

#[test]
fn a_tampered_record_stops_replication_before_it_is_stored() {
    let hub = InProcessHub::new(HubLimits::default());
    let (trail, replica) = (shared(), shared());
    {
        let mut guard = trail.lock().unwrap();
        let first = guard.append_linked(sample(1)).unwrap();
        let mut second = sample(2);
        second.relink(Some(first.record_hash.clone()));
        second.statute_id = "edited after hashing".into();
        guard.store(second.clone()).unwrap();
        guard
            .set_last_hash(Some(second.record_hash.clone()))
            .unwrap();
    }
    let (a, b) = pair(&hub, &trail, &replica);
    let err = serving(&a, || b.sync_from(&id("a"), Duration::from_secs(10))).unwrap_err();
    assert!(matches!(err, DistributedError::SyncFailed(_)), "{err}");
    assert_eq!(records_of(&replica).len(), 1);
    assert!(b.replica_status(&id("a")).unwrap().last_error.is_some());
}

#[test]
fn a_replica_of_another_chain_is_refused_not_merged() {
    let hub = InProcessHub::new(HubLimits::default());
    let (trail, replica) = (shared(), shared());
    append(&trail, 1, 4);
    append(&replica, 100, 2); // a different chain
    let (a, b) = pair(&hub, &trail, &replica);
    let err = serving(&a, || b.sync_from(&id("a"), Duration::from_secs(10))).unwrap_err();
    assert!(err.to_string().contains("refused the pull"), "{err}");
    assert_eq!(records_of(&replica).len(), 2);
}

#[test]
fn records_that_do_not_continue_the_replica_are_refused() {
    let hub = InProcessHub::new(HubLimits::default());
    let replica = shared();
    let b = DistributedAuditManager::new(id("b"), Arc::new(MemoryStorage::new()))
        .with_replica(id("a"), replica.clone())
        .connected(endpoint(&hub, "b"), [id("a")])
        .unwrap();
    let a = endpoint(&hub, "a");
    // A forged answer: a valid record whose link points elsewhere.
    let mut record = sample(1);
    record.relink(Some(format!("sha256:{}", "00".repeat(32))));
    let forged = wire::encode(&Message::Records {
        after: None,
        records: vec![record.clone()],
        has_more: false,
        head: Some(record.record_hash.clone()),
    })
    .unwrap();
    a.send(&PeerId::new("b").unwrap(), &forged).unwrap();
    b.process_incoming(Duration::from_millis(200)).unwrap();
    assert_eq!(records_of(&replica).len(), 0);
    let status = b.replica_status(&id("a")).unwrap();
    assert!(status.last_error.is_some());
    assert!(!status.caught_up);
}

#[test]
fn non_members_get_no_answer_and_are_recorded() {
    let hub = InProcessHub::new(HubLimits::default());
    let (trail, replica) = (shared(), shared());
    append(&trail, 1, 2);
    let (a, _b) = pair(&hub, &trail, &replica);
    let stranger = endpoint(&hub, "mallory");
    let pull = wire::encode(&Message::Pull {
        after: None,
        limit: 10,
    })
    .unwrap();
    stranger.send(&PeerId::new("a").unwrap(), &pull).unwrap();
    assert_eq!(a.process_incoming(Duration::from_millis(200)).unwrap(), 1);
    assert!(matches!(
        stranger.recv_timeout(Duration::from_millis(50)),
        Err(TransportError::Timeout)
    ));
    assert_eq!(a.refused_count(), 1);
    assert!(a.refusals()[0].contains("mallory"));
}

/// A transport that says it authenticates peers but delivers claimed
/// names (as a misconfigured or compromised layer would).
struct ClaimingTransport {
    inner: Arc<dyn Transport>,
}

impl Transport for ClaimingTransport {
    fn local_peer(&self) -> &PeerId {
        self.inner.local_peer()
    }
    fn max_payload(&self) -> usize {
        self.inner.max_payload()
    }
    fn authenticates_peers(&self) -> bool {
        true
    }
    fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError> {
        self.inner.send(to, payload)
    }
    fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError> {
        let e = self.inner.recv_timeout(timeout)?;
        Ok(Envelope::claimed(
            e.claimed_sender().clone(),
            e.payload().to_vec(),
        ))
    }
    fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
        Ok(self
            .inner
            .try_recv()?
            .map(|e| Envelope::claimed(e.claimed_sender().clone(), e.payload().to_vec())))
    }
}

#[test]
fn unauthenticated_senders_are_refused_even_with_a_member_name() {
    let hub = InProcessHub::new(HubLimits::default());
    let trail = shared();
    append(&trail, 1, 2);
    let a = DistributedAuditManager::new(id("a"), Arc::new(LockedStorage(trail)))
        .connected(
            Arc::new(ClaimingTransport {
                inner: endpoint(&hub, "a"),
            }),
            [id("b")],
        )
        .unwrap();
    let b = endpoint(&hub, "b");
    let pull = wire::encode(&Message::Pull {
        after: None,
        limit: 10,
    })
    .unwrap();
    b.send(&PeerId::new("a").unwrap(), &pull).unwrap();
    a.process_incoming(Duration::from_millis(200)).unwrap();
    assert!(b.recv_timeout(Duration::from_millis(50)).is_err());
    assert!(a.refusals()[0].contains("unauthenticated"));
}

#[test]
fn unauthenticated_transports_need_the_explicit_opt_in() {
    use legalis_core::transport::PeerAuthentication;
    use legalis_core::transport::tcp::{TcpConfig, TcpTransport};
    let loopback = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
    let tcp: Arc<dyn Transport> = Arc::new(
        TcpTransport::bind(
            PeerId::new("a").unwrap(),
            loopback,
            TcpConfig::default(),
            PeerAuthentication::Unauthenticated,
        )
        .unwrap(),
    );
    let storage = || Arc::new(MemoryStorage::new());
    assert!(
        DistributedAuditManager::new(id("a"), storage())
            .connected(tcp.clone(), [id("b")])
            .is_err()
    );
    let insecure = DistributedAuditManager::new(id("a"), storage())
        .insecure_trust_claimed_sender_names(tcp.clone(), [id("b")])
        .unwrap();
    assert!(insecure.is_connected());
    // The transport's name must be the node id.
    let hub = InProcessHub::new(HubLimits::default());
    assert!(
        DistributedAuditManager::new(id("x"), storage())
            .connected(endpoint(&hub, "y"), [id("b")])
            .is_err()
    );
}

#[test]
fn without_a_transport_or_replica_nothing_pretends_to_work() {
    let m = DistributedAuditManager::new(id("solo"), Arc::new(MemoryStorage::new()));
    assert!(!m.is_connected());
    assert_eq!(m.get_node(&id("solo")).unwrap().address, "");
    assert!(m.send_heartbeats().unwrap_err().is_not_configured());
    assert!(m.request_sync(&id("a")).unwrap_err().is_not_configured());
    assert!(
        m.process_incoming(Duration::ZERO)
            .unwrap_err()
            .is_not_configured()
    );
    let m = m.with_address("10.0.0.7:7400");
    assert_eq!(m.get_node(&id("solo")).unwrap().address, "10.0.0.7:7400");

    let hub = InProcessHub::new(HubLimits::default());
    let b = DistributedAuditManager::new(id("b"), Arc::new(MemoryStorage::new()))
        .connected(endpoint(&hub, "b"), [id("a")])
        .unwrap();
    assert!(b.request_sync(&id("a")).unwrap_err().is_not_configured());
    assert!(matches!(
        b.request_sync(&id("zed")),
        Err(DistributedError::NodeNotFound(_))
    ));
    // Members are registered as not yet heard from.
    assert_eq!(
        b.get_node(&id("a")).unwrap().status,
        NodeStatus::Unavailable
    );
}

#[test]
fn silent_members_are_marked_unavailable_by_the_injected_clock() {
    let hub = InProcessHub::new(HubLimits::default());
    let t0 = Utc
        .with_ymd_and_hms(2026, 12, 24, 8, 0, 0)
        .single()
        .unwrap();
    let clock = Arc::new(FixedClock::new(t0));
    let a = DistributedAuditManager::new(id("a"), Arc::new(MemoryStorage::new()))
        .connected(endpoint(&hub, "a"), [id("b")])
        .unwrap();
    let b = DistributedAuditManager::new(id("b"), Arc::new(MemoryStorage::new()))
        .with_clock(clock.clone())
        .connected(endpoint(&hub, "b"), [id("a")])
        .unwrap();
    a.send_heartbeats().unwrap();
    b.process_incoming(Duration::from_millis(200)).unwrap();
    let info = b.get_node(&id("a")).unwrap();
    assert_eq!(info.status, NodeStatus::Active);
    assert_eq!(info.last_seen, t0);
    assert!(
        b.mark_unresponsive(chrono::Duration::minutes(5))
            .unwrap()
            .is_empty()
    );
    clock.advance(chrono::Duration::minutes(6));
    assert_eq!(
        b.mark_unresponsive(chrono::Duration::minutes(5)).unwrap(),
        vec![id("a")]
    );
    assert_eq!(
        b.get_node(&id("a")).unwrap().status,
        NodeStatus::Unavailable
    );
    assert_eq!(b.active_node_count().unwrap(), 1);
}

#[test]
fn an_undeliverable_heartbeat_is_reported_per_member() {
    let hub = InProcessHub::new(HubLimits::default());
    let a = DistributedAuditManager::new(id("a"), Arc::new(MemoryStorage::new()))
        .connected(endpoint(&hub, "a"), [id("gone")])
        .unwrap();
    let outcomes = a.send_heartbeats().unwrap();
    assert_eq!(outcomes.len(), 1);
    let err = outcomes[0].result.as_ref().unwrap_err();
    assert!(matches!(err, DistributedError::NetworkError(_)));
    assert!(!err.is_outcome_unknown());
    let unknown = send_error(
        &id("x"),
        TransportError::OutcomeUnknown {
            peer: "x".into(),
            reason: "reset after send".into(),
        },
    );
    assert!(unknown.is_outcome_unknown());
}

#[test]
fn two_signed_tcp_nodes_replicate_over_loopback() {
    use legalis_core::transport::PeerAuthentication;
    use legalis_core::transport::tcp::{PeerAddress, TcpConfig, TcpTransport};
    use legalis_crypto::rand::DeterministicRng;
    use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
    let key = |seed: u8| {
        SigningKey::generate_with(
            SignatureAlgorithm::default(),
            &mut DeterministicRng::from_seed([seed; 32]),
        )
        .unwrap()
    };
    let (ka, kb) = (key(1), key(2));
    let (pa, pb) = (ka.public_key().clone(), kb.public_key().clone());
    let loopback = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
    let ta = TcpTransport::bind(
        PeerId::new("a").unwrap(),
        loopback,
        TcpConfig::default(),
        PeerAuthentication::signed(Arc::new(ka)),
    )
    .unwrap();
    let tb = TcpTransport::bind(
        PeerId::new("b").unwrap(),
        loopback,
        TcpConfig::default(),
        PeerAuthentication::signed(Arc::new(kb)),
    )
    .unwrap();
    ta.add_signed_peer(
        PeerId::new("b").unwrap(),
        PeerAddress::plain(tb.local_addr()),
        pb,
    )
    .unwrap();
    tb.add_signed_peer(
        PeerId::new("a").unwrap(),
        PeerAddress::plain(ta.local_addr()),
        pa,
    )
    .unwrap();
    let address = ta.local_addr().to_string();

    let (trail, replica) = (shared(), shared());
    append(&trail, 1, 20);
    let a = DistributedAuditManager::new(id("a"), Arc::new(LockedStorage(trail.clone())))
        .with_address(address.clone())
        .connected(Arc::new(ta), [id("b")])
        .unwrap();
    let b = DistributedAuditManager::new(id("b"), Arc::new(MemoryStorage::new()))
        .with_replica(id("a"), replica.clone())
        .connected(Arc::new(tb), [id("a")])
        .unwrap();
    let status = serving(&a, || b.sync_from(&id("a"), Duration::from_secs(30))).unwrap();
    assert_eq!(status.records, 20);
    assert!(status.caught_up);
    crate::chain::verify_chain(&records_of(&replica)).unwrap();
    assert_eq!(a.get_node(&id("a")).unwrap().address, address);
}

fn valid_messages() -> Vec<Vec<u8>> {
    let mut r = sample(1);
    r.relink(None);
    [
        Message::Heartbeat {
            record_count: 3,
            head: Some(r.record_hash.clone()),
        },
        Message::Pull {
            after: Some(r.record_hash.clone()),
            limit: 5,
        },
        Message::Records {
            after: None,
            records: vec![r.clone(), sample(2)],
            has_more: true,
            head: Some(r.record_hash.clone()),
        },
        Message::Error { reason: "x".into() },
    ]
    .iter()
    .map(|m| wire::encode(m).unwrap())
    .collect()
}

#[test]
fn the_wire_format_round_trips_and_refuses_what_it_does_not_know() {
    for bytes in valid_messages() {
        let message = wire::decode(&bytes, 1 << 20).unwrap();
        assert_eq!(wire::encode(&message).unwrap(), bytes);
        assert!(wire::decode(&bytes, bytes.len() - 1).is_err());
    }
    let text = String::from_utf8(valid_messages()[1].clone()).unwrap();
    for bad in [
        text.replace(REPLICATION_PROTOCOL, "other-protocol"),
        text.replace("\"version\":1", "\"version\":2"),
        text.replace("\"limit\":5", "\"limit\":0"),
        text.replace("\"limit\":5", "\"limit\":100000"),
        text.replace("\"limit\":5", "\"limit\":5,\"extra\":1"),
        text.replace("\"type\":\"pull\"", "\"type\":\"push\""),
    ] {
        assert!(wire::decode(bad.as_bytes(), 1 << 20).is_err(), "{bad}");
    }
    let too_many = Message::Records {
        after: None,
        records: (0..=MAX_PULL_RECORDS).map(sample).collect(),
        has_more: false,
        head: None,
    };
    assert!(wire::decode(&wire::encode(&too_many).unwrap(), 1 << 24).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(512)
    })]

    /// Mutated valid messages (flipped bytes, truncation, insertion) never
    /// make the decoder panic.
    #[test]
    fn mutated_messages_never_panic(
        which in 0usize..4,
        flips in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..8),
        cut in any::<prop::sample::Index>(),
        insert in proptest::collection::vec(any::<u8>(), 0..16),
    ) {
        let mut bytes = valid_messages()[which].clone();
        for (at, value) in &flips {
            let i = at.index(bytes.len());
            bytes[i] ^= value;
        }
        let at = cut.index(bytes.len() + 1);
        bytes.splice(at..at, insert.iter().copied());
        let _ = wire::decode(&bytes, 1 << 20);
        let _ = wire::decode(&bytes[..at.min(bytes.len())], 1 << 20);
    }
}
