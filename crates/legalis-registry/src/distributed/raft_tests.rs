//! Raft cluster tests: deterministic in-process clusters over legalis-core's
//! hub transport with injected partitions, checked against the safety
//! properties of Raft (Ongaro and Ousterhout 2014, figure 3) and the
//! real-time order of acknowledged writes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use legalis_core::sim_rng::SimRng;
use legalis_core::transport::hub::{HubEndpoint, HubLimits, InProcessHub};
use legalis_core::transport::{Envelope, PeerId, Transport, TransportError};
use proptest::prelude::*;

use super::raft::{RaftMessage, RaftNode, RaftTiming};
use super::raft_storage::{FileRaftStorage, MemoryRaftStorage, RaftStorage};
use super::*;
use crate::sync_util::lock;

fn fixed_clock() -> Arc<dyn legalis_core::clock::Clock> {
    Arc::new(legalis_core::clock::FixedClock::from_unix_seconds(1_800_000_000).expect("clock"))
}

type Links = Arc<Mutex<BTreeSet<(String, String)>>>;

/// A hub endpoint whose links can be cut (a cut link refuses sends).
struct Partitionable {
    inner: HubEndpoint,
    cut: Links,
}

impl Transport for Partitionable {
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
        let link = (self.local_peer().to_string(), to.to_string());
        if lock(&self.cut).contains(&link) {
            return Err(TransportError::Unreachable {
                peer: to.to_string(),
                reason: "partitioned".into(),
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

/// A transport whose envelopes say nothing about the sender.
struct Unauthenticated(HubEndpoint);

impl Transport for Unauthenticated {
    fn local_peer(&self) -> &PeerId {
        self.0.local_peer()
    }
    fn max_payload(&self) -> usize {
        self.0.max_payload()
    }
    fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError> {
        self.0.send(to, payload)
    }
    fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError> {
        self.0
            .recv_timeout(timeout)
            .map(|e| Envelope::claimed(e.claimed_sender().clone(), e.into_payload()))
    }
    fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
        self.0
            .try_recv()
            .map(|e| e.map(|e| Envelope::claimed(e.claimed_sender().clone(), e.into_payload())))
    }
}

fn names(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("n{i}")).collect()
}

struct Cluster {
    nodes: Vec<RaftNode>,
    storages: Vec<MemoryRaftStorage>,
    cut: Links,
    hub: InProcessHub,
    applied: Vec<Vec<RaftLogEntry>>,
    leaders_by_term: BTreeMap<u64, String>,
    round: u64,
}

fn label(entry: &RaftLogEntry) -> String {
    match &entry.command {
        ReplicationCommand::DeleteStatute { statute_id } => statute_id.clone(),
        other => format!("{other:?}"),
    }
}

impl Cluster {
    fn new(size: usize, seed: u64) -> Self {
        let hub = InProcessHub::new(HubLimits::default());
        let cut: Links = Arc::new(Mutex::new(BTreeSet::new()));
        let all = names(size);
        let mut nodes = Vec::new();
        let mut storages = Vec::new();
        let mut rng = SimRng::seed_from_u64(seed);
        for name in &all {
            let storage = MemoryRaftStorage::new();
            storages.push(storage.clone());
            nodes.push(Self::node(&hub, &cut, name, &all, storage, rng.fork()));
        }
        Self {
            nodes,
            storages,
            cut,
            hub,
            applied: vec![Vec::new(); size],
            leaders_by_term: BTreeMap::new(),
            round: 0,
        }
    }

    fn node(
        hub: &InProcessHub,
        cut: &Links,
        name: &str,
        all: &[String],
        storage: MemoryRaftStorage,
        rng: SimRng,
    ) -> RaftNode {
        let endpoint = hub.join(PeerId::new(name).expect("peer")).expect("join");
        let transport = Arc::new(Partitionable {
            inner: endpoint,
            cut: Arc::clone(cut),
        });
        let registry = DistributedRegistry::new(name.to_string(), all.to_vec(), "dc".into());
        RaftNode::start(
            registry,
            transport,
            Box::new(storage),
            rng,
            RaftTiming::default(),
        )
        .expect("start")
        .with_clock(fixed_clock())
    }

    /// Restarts node `i` from its saved state (volatile state is lost).
    fn restart(&mut self, i: usize, seed: u64) {
        let name = self.nodes[i].id().to_string();
        let all = names(self.nodes.len());
        // Drop the old node (and its endpoint) so the name can be joined
        // again.
        drop(self.nodes.remove(i));
        let node = Self::node(
            &self.hub,
            &self.cut,
            &name,
            &all,
            self.storages[i].clone(),
            SimRng::seed_from_u64(seed),
        );
        self.nodes.insert(i, node);
        self.applied[i].clear();
    }

    fn isolate(&self, i: usize) {
        let name = self.nodes[i].id().to_string();
        let mut cut = lock(&self.cut);
        for other in names(self.nodes.len()) {
            if other != name {
                cut.insert((name.clone(), other.clone()));
                cut.insert((other, name.clone()));
            }
        }
    }

    fn heal(&self) {
        lock(&self.cut).clear();
    }

    fn leader(&self) -> Option<usize> {
        // The leader of the highest term among nodes that think they lead.
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.is_leader())
            .max_by_key(|(_, n)| n.registry().raft_state.current_term)
            .map(|(i, _)| i)
    }

    fn step(&mut self) {
        self.round += 1;
        for i in 0..self.nodes.len() {
            self.nodes[i].tick().expect("tick");
            self.nodes[i].process().expect("process");
            let committed = self.nodes[i].take_committed();
            self.applied[i].extend(committed);
            assert!(self.nodes[i].take_rejections().is_empty());
        }
        self.check_safety();
    }

    fn check_safety(&mut self) {
        // Election safety: at most one leader per term.
        for node in &self.nodes {
            if node.is_leader() {
                let term = node.registry().raft_state.current_term;
                let leader = self
                    .leaders_by_term
                    .entry(term)
                    .or_insert_with(|| node.id().to_string());
                assert_eq!(leader, node.id(), "two leaders in term {term}");
            }
        }
        // Log matching: equal (index, term) implies equal prefixes.
        for a in &self.nodes {
            for b in &self.nodes {
                let (la, lb) = (&a.registry().raft_state.log, &b.registry().raft_state.log);
                for i in (0..la.len().min(lb.len())).rev() {
                    if la[i].term == lb[i].term {
                        for j in 0..=i {
                            assert_eq!(la[j].term, lb[j].term, "log matching at {j}");
                            assert_eq!(label(&la[j]), label(&lb[j]), "log matching at {j}");
                        }
                        break;
                    }
                }
            }
        }
        // State machine safety: applied sequences are prefixes of one
        // another.
        for a in &self.applied {
            for b in &self.applied {
                for (x, y) in a.iter().zip(b) {
                    assert_eq!((x.index, x.term, label(x)), (y.index, y.term, label(y)));
                }
            }
        }
        // Leader completeness: every applied entry is in the log of every
        // leader of a later term.
        for node in self.nodes.iter().filter(|n| n.is_leader()) {
            let state = &node.registry().raft_state;
            for applied in self.applied.iter().flatten() {
                if applied.term < state.current_term {
                    let held = state
                        .log
                        .get(usize::try_from(applied.index - 1).unwrap_or(usize::MAX))
                        .map(|e| (e.term, label(e)));
                    assert_eq!(
                        held,
                        Some((applied.term, label(applied))),
                        "leader completeness"
                    );
                }
            }
        }
    }
}

struct Write {
    label: String,
    proposed_round: u64,
    acknowledged_round: Option<u64>,
    node: usize,
    index: u64,
    term: u64,
}

fn run_scenario(seed: u64, size: usize) {
    let mut cluster = Cluster::new(size, seed);
    let mut rng = SimRng::seed_from_u64(seed ^ 0xabcd);
    let mut writes: Vec<Write> = Vec::new();
    let mut next = 0u32;
    for round in 0..900u64 {
        match round {
            150 | 450 => {
                if let Some(leader) = cluster.leader() {
                    cluster.isolate(leader);
                }
            }
            300 | 600 => cluster.heal(),
            700 => {
                let victim = rng.gen_index(size).unwrap_or(0);
                cluster.restart(victim, seed.wrapping_add(round));
            }
            _ => {}
        }
        if round < 760 && rng.gen_bool(0.3) == Some(true) {
            // Propose to whoever believes it leads (possibly a stale leader
            // in a minority partition: such writes must never be
            // acknowledged unless they really commit).
            let candidates: Vec<usize> = (0..size)
                .filter(|&i| cluster.nodes[i].is_leader())
                .collect();
            if let Some(&i) = rng.choose(&candidates) {
                let label = format!("w{next}");
                next += 1;
                let command = ReplicationCommand::DeleteStatute {
                    statute_id: label.clone(),
                };
                if let Ok(index) = cluster.nodes[i].propose(command) {
                    writes.push(Write {
                        label,
                        proposed_round: cluster.round,
                        acknowledged_round: None,
                        node: i,
                        index,
                        term: cluster.nodes[i].registry().raft_state.current_term,
                    });
                }
            }
        }
        cluster.step();
        // A write is acknowledged when the node it was proposed to applied it.
        for write in writes.iter_mut().filter(|w| w.acknowledged_round.is_none()) {
            if cluster.applied[write.node]
                .iter()
                .any(|e| e.index == write.index && e.term == write.term && label(e) == write.label)
            {
                write.acknowledged_round = Some(cluster.round);
            }
        }
    }
    for _ in 0..200 {
        cluster.step();
    }
    let distinct_leaders: BTreeSet<&String> = cluster.leaders_by_term.values().collect();
    assert!(
        distinct_leaders.len() >= 2,
        "seed {seed}: isolating the leader must move leadership"
    );
    let stale = writes
        .iter()
        .filter(|w| w.acknowledged_round.is_none())
        .count();
    assert!(
        stale > 0,
        "seed {seed}: writes to isolated leaders cannot all commit"
    );

    // Everyone converged on one applied sequence (restarted nodes re-apply
    // from the start, so compare the full logs' committed parts).
    let reference: Vec<String> = cluster.nodes[0].registry().raft_state.log
        [..usize::try_from(cluster.nodes[0].registry().raft_state.commit_index).unwrap_or(0)]
        .iter()
        .map(label)
        .collect();
    for node in &cluster.nodes {
        let state = &node.registry().raft_state;
        let committed: Vec<String> = state.log[..usize::try_from(state.commit_index).unwrap_or(0)]
            .iter()
            .map(label)
            .collect();
        assert_eq!(committed, reference, "seed {seed}: replicas disagree");
    }
    let position: HashMap<&str, usize> = reference
        .iter()
        .enumerate()
        .map(|(i, l)| (l.as_str(), i))
        .collect();
    let acknowledged: Vec<&Write> = writes
        .iter()
        .filter(|w| w.acknowledged_round.is_some())
        .collect();
    assert!(
        acknowledged.len() >= 20,
        "seed {seed}: only {} writes acknowledged",
        acknowledged.len()
    );
    // Every acknowledged write is in the agreed sequence, once.
    for write in &acknowledged {
        assert!(
            position.contains_key(write.label.as_str()),
            "seed {seed}: lost {}",
            write.label
        );
    }
    assert_eq!(
        reference.iter().collect::<BTreeSet<_>>().len(),
        reference.len(),
        "seed {seed}: a write applied twice"
    );
    // Real-time order: a write acknowledged before another was proposed
    // precedes it.
    for a in &acknowledged {
        for b in &acknowledged {
            if a.acknowledged_round
                .is_some_and(|ack| ack < b.proposed_round)
            {
                assert!(
                    position[a.label.as_str()] < position[b.label.as_str()],
                    "seed {seed}: {} acknowledged before {} was proposed but ordered after",
                    a.label,
                    b.label
                );
            }
        }
    }
}

#[test]
fn clusters_stay_safe_and_ordered_through_partitions_and_restarts() {
    for seed in 0..6 {
        run_scenario(seed, 3);
        run_scenario(seed + 100, 5);
    }
}

#[test]
fn a_candidate_with_a_minority_of_votes_stays_candidate() {
    let all = names(5);
    let mut node = DistributedRegistry::new("n1".into(), all, "dc".into());
    let request = node.start_election();
    let mut tally = VoteTally::for_candidate(request.term, "n1");
    let grant = RequestVoteResponse {
        term: request.term,
        vote_granted: true,
    };
    let refuse = RequestVoteResponse {
        term: request.term,
        vote_granted: false,
    };
    assert_eq!(
        node.handle_vote_response("n2", &grant, &mut tally),
        VoteOutcome::Counted {
            votes: 2,
            needed: 3
        }
    );
    // The same voter twice, a non-member, and refusals do not count.
    assert!(matches!(
        node.handle_vote_response("n2", &grant, &mut tally),
        VoteOutcome::Ignored(_)
    ));
    assert!(matches!(
        node.handle_vote_response("mallory", &grant, &mut tally),
        VoteOutcome::Ignored(_)
    ));
    node.handle_vote_response("n3", &refuse, &mut tally);
    node.handle_vote_response("n4", &refuse, &mut tally);
    assert_eq!(node.raft_state.role, RaftRole::Candidate);
    assert_eq!(
        node.try_become_leader(&tally),
        Err(RaftError::NoMajority {
            votes: 2,
            needed: 3,
            cluster: 5
        })
    );
    #[allow(deprecated)]
    node.become_leader();
    assert_eq!(node.raft_state.role, RaftRole::Candidate);
    // A stale answer is ignored; a newer term makes it a follower.
    let stale = RequestVoteResponse {
        term: request.term - 1,
        vote_granted: true,
    };
    assert!(matches!(
        node.handle_vote_response("n5", &stale, &mut tally),
        VoteOutcome::Ignored(_)
    ));
    let newer = RequestVoteResponse {
        term: request.term + 3,
        vote_granted: false,
    };
    assert_eq!(
        node.handle_vote_response("n5", &newer, &mut tally),
        VoteOutcome::SteppedDown {
            term: request.term + 3
        }
    );
    assert_eq!(node.raft_state.role, RaftRole::Follower);

    // The third vote elects, and the record holds the real count.
    let mut other = DistributedRegistry::new("n1".into(), names(5), "dc".into());
    let request = other.start_election();
    let mut tally = VoteTally::for_candidate(request.term, "n1");
    let grant = RequestVoteResponse {
        term: request.term,
        vote_granted: true,
    };
    other.handle_vote_response("n2", &grant, &mut tally);
    assert_eq!(
        other.handle_vote_response("n3", &grant, &mut tally),
        VoteOutcome::Elected { votes: 3 }
    );
    let record = other.leader_election.history.back().expect("record");
    assert_eq!((record.votes, record.total_nodes), (3, 5));

    // A single-node cluster elects itself (also through the deprecated call).
    let mut single = DistributedRegistry::new("solo".into(), vec!["solo".into()], "dc".into());
    single.start_election();
    #[allow(deprecated)]
    single.become_leader();
    assert!(single.is_leader());
}

fn leader_with_log(entries: u64) -> DistributedRegistry {
    let mut node = DistributedRegistry::new("n1".into(), names(3), "dc".into());
    let request = node.start_election();
    let mut tally = VoteTally::for_candidate(request.term, "n1");
    node.handle_vote_response(
        "n2",
        &RequestVoteResponse {
            term: request.term,
            vote_granted: true,
        },
        &mut tally,
    );
    for i in 0..entries {
        node.raft_state
            .append_log_entry(ReplicationCommand::DeleteStatute {
                statute_id: format!("s{i}"),
            });
    }
    node
}

#[test]
fn replication_commits_on_a_majority_of_the_current_term() {
    let mut leader = leader_with_log(3);
    let mut follower = DistributedRegistry::new("n2".into(), names(3), "dc".into());
    let request = leader.create_append_entries("n2").expect("request");
    assert_eq!(request.prev_log_index, 0);
    assert_eq!(
        request.entries.iter().map(|e| e.index).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let response = follower.handle_append_entries(request);
    assert!(response.success);
    assert_eq!(response.match_index, 3);
    assert_eq!(
        leader.handle_append_entries_response("n2", &response),
        AppendOutcome::Replicated {
            match_index: 3,
            commit_index: 3
        }
    );
    // The follower learns the commit index from the next heartbeat.
    let heartbeat = leader.create_append_entries("n2").expect("heartbeat");
    assert!(heartbeat.entries.is_empty());
    assert_eq!((heartbeat.prev_log_index, heartbeat.prev_log_term), (3, 1));
    follower.handle_append_entries(heartbeat);
    assert_eq!(follower.raft_state.commit_index, 3);
    assert_eq!(follower.take_entries_to_apply().len(), 3);
    assert!(follower.take_entries_to_apply().is_empty());

    // An entry of an earlier term is not committed by counting replicas
    // (figure 8 of the paper): a leader of term 3 holding a term-1 entry
    // replicated on a majority does not commit it.
    let mut later = DistributedRegistry::new("n1".into(), names(3), "dc".into());
    later.raft_state.log.push(RaftLogEntry {
        index: 1,
        term: 1,
        command: ReplicationCommand::DeleteStatute {
            statute_id: "old".into(),
        },
    });
    later.raft_state.current_term = 2;
    let request = later.start_election();
    let mut tally = VoteTally::for_candidate(request.term, "n1");
    later.handle_vote_response(
        "n2",
        &RequestVoteResponse {
            term: request.term,
            vote_granted: true,
        },
        &mut tally,
    );
    let outcome = later.handle_append_entries_response(
        "n2",
        &AppendEntriesResponse {
            term: request.term,
            success: true,
            match_index: 1,
        },
    );
    assert_eq!(
        outcome,
        AppendOutcome::Replicated {
            match_index: 1,
            commit_index: 0
        }
    );
}

#[test]
fn followers_refuse_malformed_and_conflicting_appends() {
    let mut leader = leader_with_log(2);
    let mut follower = DistributedRegistry::new("n2".into(), names(3), "dc".into());
    let mut request = leader.create_append_entries("n2").expect("request");
    // Indexes that do not run from prev_log_index + 1 (index 0 underflowed
    // in 0.1.6).
    request.entries[0].index = 0;
    assert!(!follower.handle_append_entries(request.clone()).success);
    request.entries[0].index = 5;
    assert!(!follower.handle_append_entries(request).success);
    assert!(follower.raft_state.log.is_empty());

    // A gap: prev_log_index beyond the follower's log; the leader backs off.
    if let Some(state) = leader.raft_state.leader_state.as_mut() {
        state.next_index.insert("n2".into(), 3);
    }
    let request = leader.create_append_entries("n2").expect("request");
    assert_eq!(request.prev_log_index, 2);
    let response = follower.handle_append_entries(request);
    assert!(!response.success);
    assert_eq!(
        leader.handle_append_entries_response("n2", &response),
        AppendOutcome::Retry { next_index: 2 }
    );

    // A stale leader is refused and does not reset the follower's timer.
    follower.raft_state.current_term = 9;
    follower.leader_election.last_heartbeat = None;
    let request = leader.create_append_entries("n2").expect("request");
    let response = follower.handle_append_entries(request);
    assert!(!response.success);
    assert!(follower.leader_election.last_heartbeat.is_none());
    assert!(matches!(
        leader.handle_append_entries_response("n2", &response),
        AppendOutcome::SteppedDown { term: 9 }
    ));

    // A candidate hearing from the leader of its term keeps its vote.
    let mut candidate = DistributedRegistry::new("n3".into(), names(3), "dc".into());
    candidate.start_election();
    let heartbeat = AppendEntriesRequest {
        term: 1,
        leader_id: "n1".into(),
        prev_log_index: 0,
        prev_log_term: 0,
        entries: Vec::new(),
        leader_commit: 0,
    };
    assert!(candidate.handle_append_entries(heartbeat).success);
    assert_eq!(candidate.raft_state.role, RaftRole::Follower);
    assert_eq!(candidate.raft_state.voted_for.as_deref(), Some("n3"));
}

#[test]
fn a_restarted_node_does_not_vote_twice_in_a_term() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("n3.raft");
    let hub = InProcessHub::new(HubLimits::default());
    let all = names(3);
    let start = |hub: &InProcessHub, path: &std::path::Path| {
        let endpoint = hub.join(PeerId::new("n3").expect("peer")).expect("join");
        RaftNode::start(
            DistributedRegistry::new("n3".into(), all.clone(), "dc".into()),
            Arc::new(endpoint),
            Box::new(FileRaftStorage::new(path)),
            SimRng::seed_from_u64(1),
            RaftTiming::default(),
        )
        .expect("start")
        .with_clock(fixed_clock())
    };
    let n1 = hub.join(PeerId::new("n1").expect("peer")).expect("join");
    let n2 = hub.join(PeerId::new("n2").expect("peer")).expect("join");
    let ask = |from: &HubEndpoint, candidate: &str| {
        let message = RaftMessage::RequestVote(RequestVoteRequest {
            term: 5,
            candidate_id: candidate.into(),
            last_log_index: 0,
            last_log_term: 0,
        });
        from.send(
            &PeerId::new("n3").expect("peer"),
            &message.encode().expect("encode"),
        )
        .expect("send");
    };
    let answer = |at: &HubEndpoint| match at
        .recv_timeout(Duration::from_secs(5))
        .map(|e| RaftMessage::decode(e.payload()))
    {
        Ok(Ok(RaftMessage::RequestVoteResponse(r))) => r.vote_granted,
        other => panic!("no vote response: {other:?}"),
    };
    {
        let mut node = start(&hub, &path);
        ask(&n1, "n1");
        node.process().expect("process");
        assert!(answer(&n1), "first vote of term 5");
    }
    let mut restarted = start(&hub, &path);
    assert_eq!(restarted.registry().raft_state.current_term, 5);
    assert_eq!(
        restarted.registry().raft_state.voted_for.as_deref(),
        Some("n1")
    );
    ask(&n2, "n2");
    restarted.process().expect("process");
    assert!(!answer(&n2), "a second vote in term 5 after a restart");

    let mut storage = FileRaftStorage::new(&path);
    assert_eq!(
        storage.load().expect("load").map(|s| s.current_term),
        Some(5)
    );
}

#[test]
fn untrusted_senders_and_transports_are_refused() {
    let hub = InProcessHub::new(HubLimits::default());
    let all = names(3);
    let insecure = Unauthenticated(hub.join(PeerId::new("n1").expect("peer")).expect("join"));
    let result = RaftNode::start(
        DistributedRegistry::new("n1".into(), all.clone(), "dc".into()),
        Arc::new(insecure),
        Box::new(MemoryRaftStorage::new()),
        SimRng::seed_from_u64(0),
        RaftTiming::default(),
    );
    assert!(matches!(result, Err(RaftError::InsecureTransport)));

    let wrong_name = hub.join(PeerId::new("other").expect("peer")).expect("join");
    let result = RaftNode::start(
        DistributedRegistry::new("n2".into(), all.clone(), "dc".into()),
        Arc::new(wrong_name),
        Box::new(MemoryRaftStorage::new()),
        SimRng::seed_from_u64(0),
        RaftTiming::default(),
    );
    assert!(matches!(result, Err(RaftError::Configuration(_))));

    let endpoint = hub.join(PeerId::new("n2").expect("peer")).expect("join");
    let mut node = RaftNode::start(
        DistributedRegistry::new("n2".into(), all, "dc".into()),
        Arc::new(endpoint),
        Box::new(MemoryRaftStorage::new()),
        SimRng::seed_from_u64(0),
        RaftTiming::default(),
    )
    .expect("start")
    .with_clock(fixed_clock());
    let outsider = hub
        .join(PeerId::new("mallory").expect("peer"))
        .expect("join");
    let n3 = hub.join(PeerId::new("n3").expect("peer")).expect("join");
    let to = PeerId::new("n2").expect("peer");
    let vote = |candidate: &str| {
        RaftMessage::RequestVote(RequestVoteRequest {
            term: 1,
            candidate_id: candidate.into(),
            last_log_index: 0,
            last_log_term: 0,
        })
        .encode()
        .expect("encode")
    };
    outsider.send(&to, &vote("mallory")).expect("send");
    n3.send(&to, &vote("n1")).expect("send");
    n3.send(&to, b"LGRF\x01\x09{}").expect("send");
    n3.send(&to, b"garbage").expect("send");
    assert_eq!(node.process().expect("process"), 4);
    let rejections = node.take_rejections();
    assert_eq!(rejections.len(), 4, "{rejections:?}");
    assert_eq!(node.registry().raft_state.voted_for, None, "no vote given");
    assert!(n3.try_recv().expect("recv").is_none(), "nothing answered");
}

#[test]
fn proposals_need_the_leader() {
    let mut cluster = Cluster::new(3, 7);
    let follower = cluster
        .nodes
        .iter_mut()
        .find(|n| !n.is_leader())
        .expect("node");
    assert!(matches!(
        follower.propose(ReplicationCommand::DeleteStatute {
            statute_id: "x".into()
        }),
        Err(RaftError::NotLeader { .. })
    ));
    for _ in 0..200 {
        cluster.step();
    }
    let leader = cluster.leader().expect("a leader is elected");
    let index = cluster.nodes[leader]
        .propose(ReplicationCommand::ApplyCrdtOperation {
            statute_id: "s".into(),
            operation: CrdtOperation::AddTag {
                tag: "tax".into(),
                timestamp: 3,
            },
        })
        .expect("propose");
    for _ in 0..50 {
        cluster.step();
    }
    for node in &cluster.nodes {
        assert!(node.registry().raft_state.commit_index >= index);
        let tags = node
            .registry()
            .crdt_entries
            .get("s")
            .map(CrdtStatuteEntry::active_tags);
        assert!(
            tags.is_some_and(|t| t.contains("tax")),
            "applied on {}",
            node.id()
        );
    }
    // Storage was written by every node.
    assert!(cluster.storages.iter().all(|s| s.saves() > 0));
}

fn valid_messages() -> Vec<Vec<u8>> {
    let entry = RaftLogEntry {
        index: 1,
        term: 1,
        command: ReplicationCommand::ApplyCrdtOperation {
            statute_id: "s".into(),
            operation: CrdtOperation::AddTag {
                tag: "t".into(),
                timestamp: 2,
            },
        },
    };
    [
        RaftMessage::RequestVote(RequestVoteRequest {
            term: 2,
            candidate_id: "n1".into(),
            last_log_index: 1,
            last_log_term: 1,
        }),
        RaftMessage::RequestVoteResponse(RequestVoteResponse {
            term: 2,
            vote_granted: true,
        }),
        RaftMessage::AppendEntries(AppendEntriesRequest {
            term: 2,
            leader_id: "n1".into(),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![entry],
            leader_commit: 1,
        }),
        RaftMessage::AppendEntriesResponse(AppendEntriesResponse {
            term: 2,
            success: true,
            match_index: 1,
        }),
    ]
    .iter()
    .map(|m| m.encode().expect("encode"))
    .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]
    #[test]
    fn mutated_messages_never_panic(
        which in 0usize..4,
        edits in proptest::collection::vec((any::<usize>(), any::<u8>(), 0u8..3), 1..6),
    ) {
        let mut bytes = valid_messages()[which].clone();
        for (position, byte, kind) in edits {
            if bytes.is_empty() {
                break;
            }
            let at = position % bytes.len();
            match kind {
                0 => bytes[at] = byte,
                1 => { bytes.remove(at); }
                _ => bytes.insert(at, byte),
            }
        }
        // Decoding and handling never panic, whatever the bytes.
        if let Ok(RaftMessage::AppendEntries(request)) = RaftMessage::decode(&bytes) {
            let mut follower = DistributedRegistry::new("n2".into(), names(3), "dc".into());
            let _ = follower.handle_append_entries(request);
        }
    }
}

#[test]
fn valid_messages_round_trip() {
    for bytes in valid_messages() {
        let decoded = RaftMessage::decode(&bytes).expect("decode");
        assert_eq!(decoded.encode().expect("encode"), bytes);
    }
    assert!(RaftMessage::decode(b"LGRF\x02\x01{}").is_err());
}
