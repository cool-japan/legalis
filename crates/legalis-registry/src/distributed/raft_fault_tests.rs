//! Raft under failing storage and at the ends of the number range: nothing
//! is answered, asked or replicated from a state that is not on stable
//! storage, and a term or clock at its limit neither overflows nor wraps.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use legalis_core::sim_rng::SimRng;
use legalis_core::transport::hub::{HubEndpoint, HubLimits, InProcessHub};
use legalis_core::transport::{PeerId, Transport};

use super::raft::{RaftMessage, RaftNode, RaftTiming};
use super::raft_storage::{MemoryRaftStorage, PersistentRaftState, RaftStorage};
use super::*;
use crate::sync_util::lock;

/// Storage whose next `failures` saves fail.
#[derive(Clone)]
struct Flaky {
    inner: MemoryRaftStorage,
    failures: Arc<Mutex<u32>>,
}

impl Flaky {
    fn new(failures: u32) -> Self {
        Self {
            inner: MemoryRaftStorage::new(),
            failures: Arc::new(Mutex::new(failures)),
        }
    }

    fn saved(&self) -> Option<PersistentRaftState> {
        self.inner.clone().load().expect("load")
    }
}

impl RaftStorage for Flaky {
    fn load(&mut self) -> Result<Option<PersistentRaftState>, RaftError> {
        self.inner.load()
    }

    fn save(&mut self, state: &PersistentRaftState) -> Result<(), RaftError> {
        let mut failures = lock(&self.failures);
        if *failures > 0 {
            *failures -= 1;
            return Err(RaftError::Storage("disk full".into()));
        }
        self.inner.save(state)
    }
}

fn members() -> Vec<String> {
    ["n1", "n2", "n3"].map(String::from).to_vec()
}

fn join(hub: &InProcessHub, name: &str) -> HubEndpoint {
    hub.join(PeerId::new(name).expect("peer")).expect("join")
}

fn node(hub: &InProcessHub, name: &str, storage: Flaky, all: Vec<String>) -> RaftNode {
    RaftNode::start(
        DistributedRegistry::new(name.into(), all, "dc".into()),
        Arc::new(join(hub, name)),
        Box::new(storage),
        SimRng::seed_from_u64(3),
        RaftTiming::default(),
    )
    .expect("start")
    .with_clock(Arc::new(
        legalis_core::clock::FixedClock::from_unix_seconds(1_800_000_000).expect("clock"),
    ))
}

fn send(from: &HubEndpoint, to: &str, message: &RaftMessage) {
    from.send(
        &PeerId::new(to).expect("peer"),
        &message.encode().expect("encode"),
    )
    .expect("send");
}

fn next(at: &HubEndpoint) -> Option<RaftMessage> {
    at.try_recv()
        .expect("recv")
        .map(|e| RaftMessage::decode(e.payload()).expect("decode"))
}

fn vote_request(term: u64) -> RaftMessage {
    RaftMessage::RequestVote(RequestVoteRequest {
        term,
        candidate_id: "n1".into(),
        last_log_index: 0,
        last_log_term: 0,
    })
}

fn append(term: u64, entries: Vec<RaftLogEntry>) -> RaftMessage {
    RaftMessage::AppendEntries(AppendEntriesRequest {
        term,
        leader_id: "n1".into(),
        prev_log_index: 0,
        prev_log_term: 0,
        entries,
        leader_commit: 0,
    })
}

fn delete(id: &str) -> ReplicationCommand {
    ReplicationCommand::DeleteStatute {
        statute_id: id.into(),
    }
}

/// Makes `node` (n2 of three) leader with the vote of n1.
fn elect(node: &mut RaftNode, n1: &HubEndpoint) {
    while !matches!(next(n1), Some(RaftMessage::RequestVote(_))) {
        node.tick().expect("tick");
    }
    send(
        n1,
        "n2",
        &RaftMessage::RequestVoteResponse(RequestVoteResponse {
            term: node.registry().raft_state.current_term,
            vote_granted: true,
        }),
    );
    node.process().expect("process");
    assert!(node.is_leader());
    while next(n1).is_some() {}
}

#[test]
fn a_repeated_vote_request_is_not_answered_from_an_unsaved_vote() {
    let hub = InProcessHub::new(HubLimits::default());
    let storage = Flaky::new(2);
    let mut node = node(&hub, "n2", storage.clone(), members());
    let n1 = join(&hub, "n1");
    for attempt in 0..2 {
        send(&n1, "n2", &vote_request(5));
        assert!(
            matches!(node.process(), Err(RaftError::Storage(_))),
            "attempt {attempt}"
        );
        assert!(next(&n1).is_none(), "answered from memory only");
    }
    send(&n1, "n2", &vote_request(5));
    node.process().expect("storage works again");
    assert!(matches!(
        next(&n1),
        Some(RaftMessage::RequestVoteResponse(r)) if r.vote_granted
    ));
    let saved = storage.saved().expect("saved");
    assert_eq!(
        (saved.current_term, saved.voted_for.as_deref()),
        (5, Some("n1"))
    );
}

#[test]
fn a_repeated_append_is_not_acknowledged_from_an_unsaved_log() {
    let hub = InProcessHub::new(HubLimits::default());
    let storage = Flaky::new(1);
    let mut node = node(&hub, "n2", storage.clone(), members());
    let n1 = join(&hub, "n1");
    let entry = RaftLogEntry {
        index: 1,
        term: 4,
        command: delete("s"),
    };
    send(&n1, "n2", &append(4, vec![entry]));
    assert!(node.process().is_err());
    assert!(next(&n1).is_none());
    // The heartbeat that follows changes nothing, but the entry is still
    // unsaved: it has to be saved before the answer.
    send(&n1, "n2", &append(4, Vec::new()));
    node.process().expect("process");
    assert!(matches!(
        next(&n1),
        Some(RaftMessage::AppendEntriesResponse(r)) if r.success
    ));
    let saved = storage
        .saved()
        .expect("the log was saved before the answer");
    assert_eq!((saved.current_term, saved.log.len()), (4, 1));
}

#[test]
fn an_election_whose_vote_is_not_saved_asks_nobody_and_wins_nothing() {
    let hub = InProcessHub::new(HubLimits::default());
    let storage = Flaky::new(1);
    let mut node = node(&hub, "n2", storage.clone(), members());
    let n1 = join(&hub, "n1");
    let failed = (0..100).any(|_| node.tick().is_err());
    assert!(failed, "the election could not be saved");
    assert!(next(&n1).is_none(), "no vote was requested");
    let term = node.registry().raft_state.current_term;
    // A vote for the unsaved term arrives all the same: the node may lead
    // only once its own vote is on stable storage.
    send(
        &n1,
        "n2",
        &RaftMessage::RequestVoteResponse(RequestVoteResponse {
            term,
            vote_granted: true,
        }),
    );
    node.process().expect("process");
    let saved = storage.saved().expect("saved before acting as leader");
    assert_eq!(
        (saved.current_term, saved.voted_for.as_deref()),
        (term, Some("n2"))
    );
}

#[test]
fn a_proposal_that_is_not_saved_leaves_no_entry_behind() {
    let hub = InProcessHub::new(HubLimits::default());
    let storage = Flaky::new(0);
    let mut node = node(&hub, "n2", storage.clone(), members());
    let n1 = join(&hub, "n1");
    elect(&mut node, &n1);
    *lock(&storage.failures) = 1;
    assert!(matches!(
        node.propose(delete("lost")),
        Err(RaftError::Storage(_))
    ));
    let saves = storage.inner.saves();
    // A failed save may still have written the entry: before the node sends
    // anything, the state without it is saved again.
    while next(&n1).is_none() {
        node.tick().expect("tick");
    }
    assert!(storage.inner.saves() > saves, "saved before the heartbeat");
    assert!(storage.saved().expect("saved").log.is_empty());
    assert_eq!(node.propose(delete("kept")).expect("propose"), 1);
}

#[test]
fn terms_at_the_limit_are_refused_and_never_overflow() {
    // The state machine.
    let mut state = RaftState::new("n1".into());
    state.current_term = u64::MAX;
    state.voted_for = Some("n2".into());
    state.become_candidate();
    assert_eq!(state.current_term, u64::MAX);
    assert_eq!(
        state.role,
        RaftRole::Follower,
        "no candidacy without a term"
    );
    assert_eq!(
        state.voted_for.as_deref(),
        Some("n2"),
        "no second vote in the same term"
    );

    // The handlers do not adopt it.
    let mut registry = DistributedRegistry::new("n2".into(), members(), "dc".into());
    let RaftMessage::RequestVote(request) = vote_request(u64::MAX) else {
        panic!("vote request");
    };
    assert!(!registry.handle_vote_request(request).vote_granted);
    let RaftMessage::AppendEntries(request) = append(u64::MAX, Vec::new()) else {
        panic!("append");
    };
    assert!(!registry.handle_append_entries(request).success);
    let mut tally = VoteTally::for_candidate(0, "n2");
    let vote = RequestVoteResponse {
        term: u64::MAX,
        vote_granted: false,
    };
    assert!(matches!(
        registry.handle_vote_response("n1", &vote, &mut tally),
        VoteOutcome::Ignored(_)
    ));
    let answer = AppendEntriesResponse {
        term: u64::MAX,
        success: false,
        match_index: 0,
    };
    assert!(matches!(
        registry.handle_append_entries_response("n1", &answer),
        AppendOutcome::Ignored(_)
    ));
    assert_eq!(registry.raft_state.current_term, 0);

    // A node drops such messages, and one that finds itself at the limit
    // reports it instead of panicking.
    let hub = InProcessHub::new(HubLimits::default());
    let n1 = join(&hub, "n1");
    let mut honest = node(&hub, "n2", Flaky::new(0), members());
    send(&n1, "n2", &vote_request(u64::MAX));
    honest.process().expect("process");
    assert_eq!(honest.take_rejections().len(), 1);
    let storage = Flaky::new(0);
    storage
        .inner
        .clone()
        .save(&PersistentRaftState {
            current_term: u64::MAX,
            voted_for: None,
            log: Vec::new(),
        })
        .expect("save");
    let mut stuck = node(&hub, "n3", storage, members());
    assert!((0..100).any(|_| stuck.tick().is_err()));
    assert!(n1.recv_timeout(Duration::from_millis(1)).is_err());
}

#[test]
fn a_vector_clock_at_its_limit_stays_there() {
    let mut clock = VectorClock::new();
    clock.set("n", u64::MAX);
    clock.increment("n");
    assert_eq!(clock.get("n"), u64::MAX);
}

#[test]
fn committed_operations_advance_the_clocks_and_reach_other_datacenters() {
    let hub = InProcessHub::new(HubLimits::default());
    let mut node = node(&hub, "n2", Flaky::new(0), vec!["n2".into()]);
    while !node.is_leader() {
        node.tick().expect("tick");
    }
    let before = node.registry().local_clock.clone();
    node.propose(ReplicationCommand::ApplyCrdtOperation {
        statute_id: "s".into(),
        operation: CrdtOperation::AddTag {
            tag: "tax".into(),
            timestamp: 3,
        },
    })
    .expect("propose");
    assert_eq!(node.take_committed().len(), 1);
    let registry = node.registry();
    assert!(before.happened_before(&registry.local_clock));
    assert_eq!(
        registry.crdt_entries["s"].vector_clock,
        registry.local_clock
    );
}
