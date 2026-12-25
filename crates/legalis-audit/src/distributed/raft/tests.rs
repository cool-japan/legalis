use super::*;
use crate::chain::tests::sample;
use crate::distributed::{DistributedError, NodeId};
use legalis_core::sim_rng::SimRng;
use legalis_core::transport::hub::{HubLimits, InProcessHub};
use legalis_core::transport::{Envelope, PeerId, Transport, TransportError};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn ids(n: usize) -> Vec<NodeId> {
    (0..n).map(|i| NodeId::new(format!("n{i}"))).collect()
}

/// An in-memory network of nodes: messages are delivered in order, except
/// between nodes in different partitions or to stopped nodes (dropped).
struct Cluster {
    nodes: Vec<RaftNode<MemoryPersistence>>,
    group: Vec<usize>,
    /// Every (term, leader) observed.
    leaders: BTreeMap<u64, HashSet<NodeId>>,
}

impl Cluster {
    fn new(n: usize, seed: u64) -> Self {
        let members = ids(n);
        let nodes = members
            .iter()
            .enumerate()
            .map(|(i, id)| {
                RaftNode::new(
                    id.clone(),
                    members.clone(),
                    RaftConfig::default(),
                    MemoryPersistence::new(),
                    SimRng::seed_from_u64(seed + i as u64),
                )
                .unwrap()
            })
            .collect();
        Self {
            nodes,
            group: vec![0; n],
            leaders: BTreeMap::new(),
        }
    }

    fn index(&self, id: &NodeId) -> usize {
        self.nodes.iter().position(|n| n.id() == id).unwrap()
    }

    fn deliver(&mut self) {
        loop {
            let mut moved = false;
            for i in 0..self.nodes.len() {
                let from = self.nodes[i].id().clone();
                for (to, msg) in self.nodes[i].take_outbox() {
                    moved = true;
                    let j = self.index(&to);
                    if self.group[i] == self.group[j] {
                        self.nodes[j].step(&from, msg).unwrap();
                    }
                }
            }
            self.observe();
            if !moved {
                break;
            }
        }
    }

    fn observe(&mut self) {
        for n in &self.nodes {
            if n.role() == Role::Leader {
                self.leaders
                    .entry(n.term())
                    .or_default()
                    .insert(n.id().clone());
            }
        }
    }

    fn run(&mut self, ticks: usize) {
        for _ in 0..ticks {
            for n in &mut self.nodes {
                n.tick().unwrap();
            }
            self.deliver();
        }
    }

    fn leader_in(&self, group: usize) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, n) in self.nodes.iter().enumerate() {
            if self.group[i] == group && n.role() == Role::Leader {
                match best {
                    Some(b) if self.nodes[b].term() >= n.term() => {}
                    _ => best = Some(i),
                }
            }
        }
        best
    }

    fn assert_one_leader_per_term(&self) {
        for (term, leaders) in &self.leaders {
            assert!(leaders.len() <= 1, "term {term} had leaders {leaders:?}");
        }
    }
}

fn committed_ids(node: &mut RaftNode<MemoryPersistence>) -> Vec<uuid::Uuid> {
    node.take_committed()
        .into_iter()
        .map(|c| c.record.id)
        .collect()
}

#[test]
fn three_nodes_elect_a_leader_and_commit_on_every_node() {
    let mut c = Cluster::new(3, 7);
    c.run(40);
    let leader = c.leader_in(0).expect("a leader");
    let record = sample(1);
    let index = c.nodes[leader].propose(record.clone()).unwrap();
    c.deliver();
    c.run(5);
    for n in &mut c.nodes {
        assert!(n.commit_index() >= index);
        assert_eq!(committed_ids(n), vec![record.id]);
    }
    c.assert_one_leader_per_term();
}

#[test]
fn a_leader_in_a_minority_cannot_commit_and_its_entries_are_replaced() {
    let mut c = Cluster::new(5, 11);
    c.run(40);
    let old = c.leader_in(0).unwrap();
    // Isolate the leader and one follower.
    let buddy = (old + 1) % 5;
    c.group[old] = 1;
    c.group[buddy] = 1;
    let lost = sample(1);
    c.nodes[old].propose(lost.clone()).unwrap();
    c.run(60);
    assert!(
        c.nodes[old].take_committed().is_empty(),
        "a minority committed"
    );

    let new = c.leader_in(0).expect("the majority elects a leader");
    assert!(c.nodes[new].term() > c.nodes[old].term());
    let kept = sample(2);
    c.nodes[new].propose(kept.clone()).unwrap();
    c.run(5);
    assert_eq!(committed_ids(&mut c.nodes[new]), vec![kept.id]);

    // Heal: the old leader steps down and adopts the majority's log.
    c.group = vec![0; 5];
    c.run(40);
    assert_ne!(c.nodes[old].role(), Role::Leader);
    let reference: Vec<u64> = c.nodes[new].log().iter().map(|e| e.term).collect();
    for n in &mut c.nodes {
        let terms: Vec<u64> = n.log().iter().map(|e| e.term).collect();
        assert_eq!(terms, reference);
        assert!(
            n.log()
                .iter()
                .all(|e| e.record.as_ref().is_none_or(|r| r.id != lost.id))
        );
    }
    assert_eq!(committed_ids(&mut c.nodes[old]), vec![kept.id]);
    c.assert_one_leader_per_term();
}

#[test]
fn the_cluster_survives_a_leader_crash() {
    let mut c = Cluster::new(3, 23);
    c.run(40);
    let first = c.leader_in(0).unwrap();
    let r1 = sample(1);
    c.nodes[first].propose(r1.clone()).unwrap();
    c.run(3);
    c.group[first] = 9; // crashed: hears and says nothing
    c.run(60);
    let second = c.leader_in(0).unwrap();
    assert_ne!(second, first);
    let r2 = sample(2);
    c.nodes[second].propose(r2.clone()).unwrap();
    c.run(3);
    assert_eq!(committed_ids(&mut c.nodes[second]), vec![r1.id, r2.id]);
    c.assert_one_leader_per_term();
}

#[test]
fn followers_refuse_proposals_and_bad_records() {
    let mut c = Cluster::new(3, 5);
    c.run(40);
    let leader = c.leader_in(0).unwrap();
    let follower = (leader + 1) % 3;
    let err = c.nodes[follower].propose(sample(1)).unwrap_err();
    assert!(err.is_not_leader(), "{err}");
    let mut edited = sample(2);
    edited.statute_id = "edited".into();
    assert!(c.nodes[leader].propose(edited).is_err());
}

/// A store shared between a node and the test (and a restarted node).
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<MemoryPersistence>>);

impl RaftPersistence for Shared {
    fn load(&mut self) -> Result<(HardState, Vec<LogEntry>), DistributedError> {
        self.0
            .lock()
            .map_err(|_| DistributedError::StorageError("poisoned".into()))?
            .load()
    }
    fn save_hard_state(&mut self, state: &HardState) -> Result<(), DistributedError> {
        self.0
            .lock()
            .map_err(|_| DistributedError::StorageError("poisoned".into()))?
            .save_hard_state(state)
    }
    fn replace_from(
        &mut self,
        first_index: u64,
        entries: &[LogEntry],
    ) -> Result<(), DistributedError> {
        self.0
            .lock()
            .map_err(|_| DistributedError::StorageError("poisoned".into()))?
            .replace_from(first_index, entries)
    }
}

#[test]
fn a_node_votes_once_per_term_even_after_a_restart() {
    let members = ids(3);
    let store = Shared::default();
    let mut node = RaftNode::new(
        members[0].clone(),
        members.clone(),
        RaftConfig::default(),
        store.clone(),
        SimRng::seed_from_u64(1),
    )
    .unwrap();
    let ask = RaftMessage::RequestVote {
        term: 5,
        last_log_index: 0,
        last_log_term: 0,
    };
    node.step(&members[1], ask.clone()).unwrap();
    node.step(&members[2], ask.clone()).unwrap();
    let granted: Vec<bool> = node
        .take_outbox()
        .iter()
        .map(|(_, m)| matches!(m, RaftMessage::RequestVoteReply { granted: true, .. }))
        .collect();
    assert_eq!(granted, vec![true, false]);

    // The vote reached the store before the reply was produced.
    let (state, _) = store.clone().load().unwrap();
    assert_eq!(state.current_term, 5);
    assert_eq!(state.voted_for, Some(members[1].clone()));

    drop(node);
    let mut restarted = RaftNode::new(
        members[0].clone(),
        members.clone(),
        RaftConfig::default(),
        store,
        SimRng::seed_from_u64(2),
    )
    .unwrap();
    restarted.step(&members[2], ask).unwrap();
    assert!(matches!(
        restarted.take_outbox().as_slice(),
        [(
            _,
            RaftMessage::RequestVoteReply {
                granted: false,
                term: 5
            }
        )]
    ));
}

#[test]
fn stale_and_inconsistent_appends_are_refused_and_conflicts_truncated() {
    let members = ids(2);
    let mut node = RaftNode::new(
        members[0].clone(),
        members.clone(),
        RaftConfig::default(),
        MemoryPersistence::new(),
        SimRng::seed_from_u64(3),
    )
    .unwrap();
    let leader = &members[1];
    let entry = |term| LogEntry { term, record: None };
    node.step(
        leader,
        RaftMessage::AppendEntries {
            term: 2,
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![entry(1), entry(2), entry(2)],
            leader_commit: 1,
        },
    )
    .unwrap();
    assert_eq!(node.last_log_index(), 3);
    assert_eq!(node.commit_index(), 1);
    // A message of an older term is refused.
    node.step(
        leader,
        RaftMessage::AppendEntries {
            term: 1,
            prev_log_index: 3,
            prev_log_term: 2,
            entries: vec![entry(1)],
            leader_commit: 3,
        },
    )
    .unwrap();
    assert_eq!(node.last_log_index(), 3);
    // A missing predecessor is refused.
    node.take_outbox();
    node.step(
        leader,
        RaftMessage::AppendEntries {
            term: 3,
            prev_log_index: 5,
            prev_log_term: 3,
            entries: vec![entry(3)],
            leader_commit: 3,
        },
    )
    .unwrap();
    assert!(matches!(
        node.take_outbox().as_slice(),
        [(_, RaftMessage::AppendEntriesReply { success: false, .. })]
    ));
    // A conflicting entry at index 3 (term 3 replaces term 2) truncates.
    node.step(
        leader,
        RaftMessage::AppendEntries {
            term: 3,
            prev_log_index: 2,
            prev_log_term: 2,
            entries: vec![entry(3)],
            leader_commit: 2,
        },
    )
    .unwrap();
    let terms: Vec<u64> = node.log().iter().map(|e| e.term).collect();
    assert_eq!(terms, vec![1, 2, 3]);
    // A repeated (stale) prefix does not truncate.
    node.step(
        leader,
        RaftMessage::AppendEntries {
            term: 3,
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![entry(1)],
            leader_commit: 2,
        },
    )
    .unwrap();
    assert_eq!(node.last_log_index(), 3);
    // Messages from non-members change nothing.
    node.step(
        &NodeId::new("mallory"),
        RaftMessage::RequestVote {
            term: 99,
            last_log_index: 9,
            last_log_term: 9,
        },
    )
    .unwrap();
    assert_eq!(node.term(), 3);
}

#[test]
fn file_persistence_round_trips_and_drops_a_torn_tail() {
    let dir = tempfile::Builder::new()
        .prefix("legalis-raft-")
        .tempdir_in(std::env::temp_dir())
        .unwrap();
    let mut store = FilePersistence::open(dir.path()).unwrap();
    assert!(store.replace_from(1, &[]).is_err(), "written before load");
    assert_eq!(store.load().unwrap().1.len(), 0);
    let state = HardState {
        current_term: 4,
        voted_for: Some(NodeId::new("n2")),
    };
    store.save_hard_state(&state).unwrap();
    let entries = vec![
        LogEntry {
            term: 1,
            record: None,
        },
        LogEntry {
            term: 1,
            record: Some(sample(1)),
        },
        LogEntry {
            term: 2,
            record: Some(sample(2)),
        },
    ];
    store.replace_from(1, &entries).unwrap();
    store
        .replace_from(
            3,
            &[LogEntry {
                term: 3,
                record: None,
            }],
        )
        .unwrap();
    assert!(store.replace_from(9, &[]).is_err());

    let mut reopened = FilePersistence::open(dir.path()).unwrap();
    let blind = LogEntry {
        term: 9,
        record: None,
    };
    assert!(
        reopened
            .replace_from(1, std::slice::from_ref(&blind))
            .is_err()
    );
    let (loaded, log) = reopened.load().unwrap();
    assert_eq!(loaded, state);
    assert_eq!(
        log.iter().map(|e| e.term).collect::<Vec<_>>(),
        vec![1, 1, 3]
    );

    // A torn last line (crash during an append) is dropped.
    let log_path = dir.path().join("raft_log.jsonl");
    let mut bytes = std::fs::read(&log_path).unwrap();
    bytes.extend_from_slice(b"{\"term\":4,\"rec");
    std::fs::write(&log_path, &bytes).unwrap();
    let (_, log) = FilePersistence::open(dir.path()).unwrap().load().unwrap();
    assert_eq!(log.len(), 3);

    // A damaged line in the middle is an error.
    let text = std::fs::read_to_string(&log_path).unwrap();
    let damaged = text.replacen("\"term\":1", "\"term\":\"x\"", 1);
    std::fs::write(&log_path, damaged).unwrap();
    assert!(FilePersistence::open(dir.path()).unwrap().load().is_err());
}

#[test]
fn wire_messages_round_trip_and_hostile_bytes_never_panic() {
    let msg = RaftMessage::AppendEntries {
        term: 3,
        prev_log_index: 1,
        prev_log_term: 1,
        entries: vec![LogEntry {
            term: 3,
            record: Some(sample(1)),
        }],
        leader_commit: 1,
    };
    let bytes = encode_message(&msg).unwrap();
    assert_eq!(decode_message(&bytes, 1 << 20).unwrap().term(), 3);
    assert!(decode_message(&bytes, 10).is_err());
    let other_version = String::from_utf8(bytes.clone())
        .unwrap()
        .replacen("\"v\":1", "\"v\":2", 1);
    assert!(decode_message(other_version.as_bytes(), 1 << 20).is_err());

    let mut rng = SimRng::seed_from_u64(42);
    for _ in 0..500 {
        let mut mutated = bytes.clone();
        for _ in 0..1 + rng.gen_index(4).unwrap_or(0) {
            if let Some(i) = rng.gen_index(mutated.len()) {
                mutated[i] = rng.next_u32() as u8;
            }
        }
        if let Some(cut) = rng.gen_index(mutated.len() + 1)
            && rng.gen_bool(0.3) == Some(true)
        {
            mutated.truncate(cut);
        }
        let _ = decode_message(&mutated, 1 << 20);
    }
}

fn hub_cluster(hub: &InProcessHub, n: usize, seed: u64) -> Vec<RaftServer<MemoryPersistence>> {
    let members = ids(n);
    members
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let endpoint = hub.join(PeerId::new(id.0.clone()).unwrap()).unwrap();
            let node = RaftNode::new(
                id.clone(),
                members.clone(),
                RaftConfig::default(),
                MemoryPersistence::new(),
                SimRng::seed_from_u64(seed + i as u64),
            )
            .unwrap();
            RaftServer::new(node, Arc::new(endpoint)).unwrap()
        })
        .collect()
}

fn pump(servers: &mut [RaftServer<MemoryPersistence>], ticks: usize) {
    for _ in 0..ticks {
        for s in servers.iter_mut() {
            s.tick().unwrap();
        }
        for _ in 0..4 {
            for s in servers.iter_mut() {
                s.process_incoming().unwrap();
            }
        }
    }
}

#[test]
fn servers_on_the_in_process_hub_commit_a_record() {
    let hub = InProcessHub::new(HubLimits::default());
    let mut servers = hub_cluster(&hub, 3, 100);
    pump(&mut servers, 40);
    let leader = servers
        .iter()
        .position(|s| s.node().role() == Role::Leader)
        .expect("a leader");
    let record = sample(1);
    servers[leader].propose(record.clone()).unwrap();
    pump(&mut servers, 5);
    for s in &mut servers {
        let committed = s.take_committed();
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].record.id, record.id);
        assert!(committed[0].record.try_verify().is_ok());
    }
}

#[test]
fn non_members_are_refused_without_effect() {
    let hub = InProcessHub::new(HubLimits::default());
    let mut servers = hub_cluster(&hub, 3, 200);
    pump(&mut servers, 40);
    let term = servers[0].node().term();
    let mallory = hub.join(PeerId::new("mallory").unwrap()).unwrap();
    let forged = encode_message(&RaftMessage::AppendEntries {
        term: term + 100,
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![],
        leader_commit: 0,
    })
    .unwrap();
    mallory.send(&PeerId::new("n0").unwrap(), &forged).unwrap();
    servers[0].process_incoming().unwrap();
    assert_eq!(servers[0].node().term(), term);
    assert_eq!(servers[0].refused_count(), 1);
    assert!(servers[0].refusals()[0].contains("mallory"));
}

/// A transport whose envelopes carry only claimed sender names.
#[derive(Debug)]
struct ClaimingTransport {
    local: PeerId,
    inbox: Mutex<Vec<Envelope>>,
}

impl Transport for ClaimingTransport {
    fn local_peer(&self) -> &PeerId {
        &self.local
    }
    fn max_payload(&self) -> usize {
        1 << 20
    }
    fn send(&self, _to: &PeerId, _payload: &[u8]) -> Result<(), TransportError> {
        Ok(())
    }
    fn recv_timeout(&self, _timeout: Duration) -> Result<Envelope, TransportError> {
        self.try_recv()?.ok_or(TransportError::Timeout)
    }
    fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
        Ok(self.inbox.lock().map_err(|_| TransportError::Closed)?.pop())
    }
}

#[test]
fn unauthenticated_transports_need_an_explicit_opt_in() {
    let members = ids(3);
    let make = || {
        RaftNode::new(
            members[0].clone(),
            members.clone(),
            RaftConfig::default(),
            MemoryPersistence::new(),
            SimRng::seed_from_u64(9),
        )
        .unwrap()
    };
    let transport = Arc::new(ClaimingTransport {
        local: PeerId::new("n0").unwrap(),
        inbox: Mutex::new(Vec::new()),
    });
    let err = RaftServer::new(make(), transport.clone()).unwrap_err();
    assert!(matches!(err, DistributedError::InvalidState(_)));

    // Opted in: claimed names of members are heard.
    let mut server =
        RaftServer::insecure_trust_claimed_sender_names(make(), transport.clone()).unwrap();
    let vote = encode_message(&RaftMessage::RequestVote {
        term: 1,
        last_log_index: 0,
        last_log_term: 0,
    })
    .unwrap();
    if let Ok(mut inbox) = transport.inbox.lock() {
        inbox.push(Envelope::claimed(PeerId::new("n1").unwrap(), vote));
    }
    server.process_incoming().unwrap();
    assert_eq!(server.node().term(), 1);

    // A transport named differently from the node.
    let wrong = Arc::new(ClaimingTransport {
        local: PeerId::new("other").unwrap(),
        inbox: Mutex::new(Vec::new()),
    });
    assert!(RaftServer::insecure_trust_claimed_sender_names(make(), wrong).is_err());
}

#[test]
fn configurations_and_memberships_are_checked() {
    let members = ids(3);
    let bad = RaftConfig {
        heartbeat_ticks: 10,
        ..RaftConfig::default()
    };
    assert!(
        RaftNode::new(
            members[0].clone(),
            members.clone(),
            bad,
            MemoryPersistence::new(),
            SimRng::seed_from_u64(1)
        )
        .is_err()
    );
    assert!(
        RaftNode::new(
            NodeId::new("outsider"),
            members.clone(),
            RaftConfig::default(),
            MemoryPersistence::new(),
            SimRng::seed_from_u64(1)
        )
        .is_err()
    );
    // A single node is its own majority.
    let solo = vec![NodeId::new("solo")];
    let mut node = RaftNode::new(
        solo[0].clone(),
        solo,
        RaftConfig::default(),
        MemoryPersistence::new(),
        SimRng::seed_from_u64(1),
    )
    .unwrap();
    for _ in 0..25 {
        node.tick().unwrap();
    }
    assert_eq!(node.role(), Role::Leader);
    let r = sample(1);
    node.propose(r.clone()).unwrap();
    assert_eq!(committed_ids(&mut node), vec![r.id]);
}

/// Random partitions and proposals over many seeds: committed sequences of
/// all nodes are prefixes of one another (State Machine Safety) and no term
/// has two leaders (Election Safety).
#[test]
fn random_partitions_never_break_safety() {
    for seed in 0..12u64 {
        let mut c = Cluster::new(5, 1000 + seed * 10);
        let mut rng = SimRng::seed_from_u64(seed);
        let mut applied: Vec<Vec<uuid::Uuid>> = vec![Vec::new(); 5];
        let mut proposed = 0usize;
        for round in 0..30 {
            for g in c.group.iter_mut() {
                *g = if round % 3 == 2 {
                    0
                } else {
                    rng.gen_index(2).unwrap_or(0)
                };
            }
            for _ in 0..12 {
                for n in &mut c.nodes {
                    n.tick().unwrap();
                }
                c.deliver();
                if rng.gen_bool(0.3) == Some(true) {
                    let leaders: Vec<usize> = (0..5)
                        .filter(|&i| c.nodes[i].role() == Role::Leader)
                        .collect();
                    if let Some(&l) = rng.choose(&leaders) {
                        proposed += 1;
                        let _ = c.nodes[l].propose(sample(proposed));
                    }
                }
                for (i, n) in c.nodes.iter_mut().enumerate() {
                    applied[i].extend(n.take_committed().into_iter().map(|e| e.record.id));
                }
            }
        }
        let longest = applied
            .iter()
            .max_by_key(|a| a.len())
            .cloned()
            .unwrap_or_default();
        assert!(!longest.is_empty(), "seed {seed}: nothing committed");
        for a in &applied {
            assert_eq!(
                a.as_slice(),
                &longest[..a.len()],
                "seed {seed}: diverging commits"
            );
        }
        c.assert_one_leader_per_term();
    }
}

/// Fails the next `failures` saves of the hard state.
#[derive(Clone, Default)]
struct Flaky {
    store: Shared,
    failures: Arc<Mutex<usize>>,
}

impl Flaky {
    fn fail_next(&self) {
        *self.failures.lock().unwrap() = 1;
    }
    fn state(&self) -> HardState {
        self.store.clone().load().unwrap().0
    }
}

impl RaftPersistence for Flaky {
    fn load(&mut self) -> Result<(HardState, Vec<LogEntry>), DistributedError> {
        self.store.load()
    }
    fn save_hard_state(&mut self, state: &HardState) -> Result<(), DistributedError> {
        let mut failures = self.failures.lock().unwrap();
        if *failures > 0 {
            *failures -= 1;
            return Err(DistributedError::StorageError("disk full".into()));
        }
        self.store.save_hard_state(state)
    }
    fn replace_from(
        &mut self,
        first_index: u64,
        entries: &[LogEntry],
    ) -> Result<(), DistributedError> {
        self.store.replace_from(first_index, entries)
    }
}

fn flaky_node(members: &[NodeId]) -> (RaftNode<Flaky>, Flaky) {
    let store = Flaky::default();
    let node = RaftNode::new(
        members[0].clone(),
        members.to_vec(),
        RaftConfig::default(),
        store.clone(),
        SimRng::seed_from_u64(9),
    )
    .unwrap();
    (node, store)
}

#[test]
fn a_term_is_acknowledged_only_once_it_is_durable() {
    let members = ids(3);
    let (mut node, store) = flaky_node(&members);
    let append = RaftMessage::AppendEntries {
        term: 4,
        prev_log_index: 0,
        prev_log_term: 0,
        entries: Vec::new(),
        leader_commit: 0,
    };
    store.fail_next();
    assert!(node.step(&members[1], append.clone()).is_err());
    assert!(node.take_outbox().is_empty());
    assert_eq!(
        node.term(),
        0,
        "a term that was not saved is not taken over"
    );

    // The leader sends again: the reply leaves after the term is stored.
    node.step(&members[1], append).unwrap();
    assert!(matches!(
        node.take_outbox().as_slice(),
        [(
            _,
            RaftMessage::AppendEntriesReply {
                term: 4,
                success: true,
                ..
            }
        )]
    ));
    assert_eq!(store.state().current_term, 4);
}

#[test]
fn an_election_whose_term_is_not_saved_leaves_the_old_term() {
    let members = ids(3);
    let (mut node, store) = flaky_node(&members);
    store.fail_next();
    let failed = (0..100).find_map(|_| node.tick().err());
    assert!(failed.is_some());
    assert_eq!((node.term(), node.role()), (0, Role::Follower));
    assert!(node.take_outbox().is_empty());

    // The next tick tries again, durably.
    node.tick().unwrap();
    assert_eq!((node.term(), node.role()), (1, Role::Candidate));
    assert_eq!(store.state().current_term, 1);
    assert_eq!(store.state().voted_for, Some(members[0].clone()));
}

#[test]
fn a_vote_that_is_not_saved_is_not_held_against_another_candidate() {
    let members = ids(3);
    let (mut node, store) = flaky_node(&members);
    let ask = RaftMessage::RequestVote {
        term: 2,
        last_log_index: 0,
        last_log_term: 0,
    };
    // Take the term over first, so that only the vote fails to be saved.
    let heartbeat = RaftMessage::AppendEntries {
        term: 2,
        prev_log_index: 0,
        prev_log_term: 0,
        entries: Vec::new(),
        leader_commit: 0,
    };
    node.step(&members[1], heartbeat).unwrap();
    node.take_outbox();
    store.fail_next();
    assert!(node.step(&members[1], ask.clone()).is_err());
    assert!(node.take_outbox().is_empty());
    node.step(&members[2], ask).unwrap();
    assert!(matches!(
        node.take_outbox().as_slice(),
        [(_, RaftMessage::RequestVoteReply { granted: true, .. })]
    ));
    assert_eq!(store.state().voted_for, Some(members[2].clone()));
}
