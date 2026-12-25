//! A Raft node: the handlers of [`DistributedRegistry`] driven over a
//! legalis-core [`Transport`], with durable state and logical time.
//!
//! # Time
//!
//! The node counts ticks: the caller calls [`RaftNode::tick`] at a fixed
//! interval (e.g. every 10 ms) and [`RaftNode::process`] whenever messages
//! may have arrived. A follower or candidate that hears nothing from a
//! leader for its election timeout - drawn uniformly from
//! [`RaftTiming::election_timeout_ticks`] by an injected [`SimRng`] - starts
//! an election; a leader sends append-entries requests (heartbeats) every
//! [`RaftTiming::heartbeat_ticks`]. Raft's safety does not depend on time;
//! only its liveness does.
//!
//! # Trust
//!
//! The node acts only on messages whose sender the transport authenticated
//! ([`legalis_core::transport::Envelope::authenticated_sender`]) and that
//! come from a cluster member; a vote request must come from the candidate
//! it names and an append-entries request from the leader it names.
//! Everything else is dropped and reported by [`RaftNode::take_rejections`].
//! [`RaftNode::start`] refuses a transport that does not authenticate
//! peers; [`RaftNode::start_insecure_trust_claimed_sender_names`] accepts
//! one for a closed network whose every host is trusted.
//!
//! # Durability
//!
//! Term, vote and log are saved through the [`RaftStorage`] before the
//! node answers a message, before it sends vote requests and before it
//! replicates a proposed command; if saving fails the node answers nothing
//! and the call returns [`RaftError::Storage`]. The node remembers that its
//! state is not saved: until a save succeeds it sends nothing at all, also
//! when a later message changes nothing (a repeated vote request is not
//! answered from a vote that is only in memory).
//!
//! # Wire format
//!
//! `LGRF`, version byte 1, a kind byte (1 vote request, 2 vote response,
//! 3 append-entries request, 4 append-entries response), then the message
//! as JSON. Unknown versions and kinds are refused.
//!
//! # Not implemented
//!
//! Log compaction and snapshots, membership changes, and the no-op entry a
//! new leader may append (Raft section 8): entries of earlier terms are
//! committed when the first entry of the leader's own term is.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::sim_rng::SimRng;
use legalis_core::transport::{Envelope, PeerId, Transport, TransportError};

use super::raft_core::{AppendOutcome, MAX_RAFT_TERM, RaftError, VoteOutcome, VoteTally};
use super::raft_storage::{PersistentRaftState, RaftStorage};
use super::{
    AppendEntriesRequest, AppendEntriesResponse, DistributedRegistry, RaftLogEntry, RaftRole,
    ReplicationCommand, RequestVoteRequest, RequestVoteResponse,
};

/// Magic of a Raft message.
pub const RAFT_WIRE_MAGIC: &[u8; 4] = b"LGRF";
/// Version of the wire format.
pub const RAFT_WIRE_VERSION: u8 = 1;

/// Rejections remembered between two [`RaftNode::take_rejections`] calls.
pub const MAX_REMEMBERED_REJECTIONS: usize = 256;

/// A Raft message.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum RaftMessage {
    /// A candidate asks for a vote.
    RequestVote(RequestVoteRequest),
    /// The answer to a vote request.
    RequestVoteResponse(RequestVoteResponse),
    /// A leader replicates entries (or sends a heartbeat).
    AppendEntries(AppendEntriesRequest),
    /// The answer to an append-entries request.
    AppendEntriesResponse(AppendEntriesResponse),
}

impl RaftMessage {
    /// The term the message carries.
    fn term(&self) -> u64 {
        match self {
            RaftMessage::RequestVote(m) => m.term,
            RaftMessage::RequestVoteResponse(m) => m.term,
            RaftMessage::AppendEntries(m) => m.term,
            RaftMessage::AppendEntriesResponse(m) => m.term,
        }
    }

    fn kind(&self) -> u8 {
        match self {
            RaftMessage::RequestVote(_) => 1,
            RaftMessage::RequestVoteResponse(_) => 2,
            RaftMessage::AppendEntries(_) => 3,
            RaftMessage::AppendEntriesResponse(_) => 4,
        }
    }

    /// The wire form.
    ///
    /// # Errors
    ///
    /// [`RaftError::Encoding`] when the message cannot be serialised.
    pub fn encode(&self) -> Result<Vec<u8>, RaftError> {
        let body = match self {
            RaftMessage::RequestVote(m) => serde_json::to_vec(m),
            RaftMessage::RequestVoteResponse(m) => serde_json::to_vec(m),
            RaftMessage::AppendEntries(m) => serde_json::to_vec(m),
            RaftMessage::AppendEntriesResponse(m) => serde_json::to_vec(m),
        }
        .map_err(|e| RaftError::Encoding(e.to_string()))?;
        let mut bytes = Vec::with_capacity(body.len() + 6);
        bytes.extend_from_slice(RAFT_WIRE_MAGIC);
        bytes.push(RAFT_WIRE_VERSION);
        bytes.push(self.kind());
        bytes.extend_from_slice(&body);
        Ok(bytes)
    }

    /// Reads the wire form.
    ///
    /// # Errors
    ///
    /// A description of what is wrong with the bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let rest = bytes
            .strip_prefix(RAFT_WIRE_MAGIC.as_slice())
            .ok_or("not a Raft message")?;
        let (&version, rest) = rest.split_first().ok_or("truncated header")?;
        if version != RAFT_WIRE_VERSION {
            return Err(format!("unsupported Raft wire version {version}"));
        }
        let (&kind, body) = rest.split_first().ok_or("truncated header")?;
        let parse_error = |e: serde_json::Error| format!("malformed message: {e}");
        Ok(match kind {
            1 => RaftMessage::RequestVote(serde_json::from_slice(body).map_err(parse_error)?),
            2 => {
                RaftMessage::RequestVoteResponse(serde_json::from_slice(body).map_err(parse_error)?)
            }
            3 => RaftMessage::AppendEntries(serde_json::from_slice(body).map_err(parse_error)?),
            4 => RaftMessage::AppendEntriesResponse(
                serde_json::from_slice(body).map_err(parse_error)?,
            ),
            other => return Err(format!("unknown Raft message kind {other}")),
        })
    }
}

/// Timing of a node, in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaftTiming {
    /// Election timeouts are drawn uniformly from this range (both ends
    /// included).
    pub election_timeout_ticks: (u64, u64),
    /// A leader sends heartbeats this often.
    pub heartbeat_ticks: u64,
}

impl Default for RaftTiming {
    /// 15 to 30 ticks for elections, 5 for heartbeats (150-300 ms and
    /// 50 ms at 10 ms per tick, the paper's suggestion).
    fn default() -> Self {
        Self {
            election_timeout_ticks: (15, 30),
            heartbeat_ticks: 5,
        }
    }
}

/// A message the node dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaftRejection {
    /// The sender name as announced (not authenticated).
    pub claimed_sender: String,
    /// Why it was dropped.
    pub reason: String,
}

/// A Raft node (see the module documentation).
pub struct RaftNode {
    registry: DistributedRegistry,
    transport: Arc<dyn Transport>,
    members: BTreeSet<String>,
    trust_claims: bool,
    storage: Box<dyn RaftStorage>,
    tally: VoteTally,
    rng: SimRng,
    clock: Arc<dyn Clock>,
    timing: RaftTiming,
    now: u64,
    election_deadline: u64,
    next_heartbeat: u64,
    rejections: VecDeque<RaftRejection>,
    send_failures: u64,
    /// The term, vote or log may differ from what the storage holds.
    unsaved: bool,
}

impl std::fmt::Debug for RaftNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RaftNode")
            .field("node_id", &self.registry.raft_state.node_id)
            .field("role", &self.registry.raft_state.role)
            .field("term", &self.registry.raft_state.current_term)
            .field("commit_index", &self.registry.raft_state.commit_index)
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

fn snapshot(registry: &DistributedRegistry) -> (u64, Option<String>, u64, u64) {
    let state = &registry.raft_state;
    (
        state.current_term,
        state.voted_for.clone(),
        state.last_log_index(),
        state.last_log_term(),
    )
}

impl RaftNode {
    /// Starts a node for `registry` over `transport`, restoring the state
    /// saved in `storage`. The transport's name must be the node id; the
    /// cluster is `registry.cluster_config.nodes`.
    ///
    /// # Errors
    ///
    /// [`RaftError::InsecureTransport`] for a transport that does not
    /// authenticate peers, [`RaftError::Configuration`] when the transport
    /// name differs from the node id or the timing is unusable,
    /// [`RaftError::Storage`] when the saved state cannot be read.
    pub fn start(
        registry: DistributedRegistry,
        transport: Arc<dyn Transport>,
        storage: Box<dyn RaftStorage>,
        rng: SimRng,
        timing: RaftTiming,
    ) -> Result<Self, RaftError> {
        if !transport.authenticates_peers() {
            return Err(RaftError::InsecureTransport);
        }
        Self::start_with(registry, transport, storage, rng, timing, false)
    }

    /// [`RaftNode::start`] over a transport that does not authenticate
    /// peers, trusting the sender names it announces. Insecure: anyone who
    /// can reach the transport can then vote or lead in a member's name.
    /// Only for a closed network whose every host is trusted.
    ///
    /// # Errors
    ///
    /// As for [`RaftNode::start`], without [`RaftError::InsecureTransport`].
    pub fn start_insecure_trust_claimed_sender_names(
        registry: DistributedRegistry,
        transport: Arc<dyn Transport>,
        storage: Box<dyn RaftStorage>,
        rng: SimRng,
        timing: RaftTiming,
    ) -> Result<Self, RaftError> {
        Self::start_with(registry, transport, storage, rng, timing, true)
    }

    fn start_with(
        mut registry: DistributedRegistry,
        transport: Arc<dyn Transport>,
        mut storage: Box<dyn RaftStorage>,
        rng: SimRng,
        timing: RaftTiming,
        trust_claims: bool,
    ) -> Result<Self, RaftError> {
        let node_id = registry.raft_state.node_id.clone();
        if transport.local_peer().as_str() != node_id {
            return Err(RaftError::Configuration(format!(
                "transport name {} is not the node id {node_id}",
                transport.local_peer()
            )));
        }
        let (low, high) = timing.election_timeout_ticks;
        if low == 0 || low > high || timing.heartbeat_ticks == 0 || timing.heartbeat_ticks >= low {
            return Err(RaftError::Configuration(
                "election timeouts must be positive, ordered and longer than the heartbeat".into(),
            ));
        }
        if let Some(saved) = storage.load()? {
            let state = &mut registry.raft_state;
            state.current_term = saved.current_term;
            state.voted_for = saved.voted_for;
            state.log = saved.log;
            state.role = RaftRole::Follower;
            state.leader_state = None;
            state.commit_index = 0;
            state.last_applied = 0;
        }
        let members = registry
            .cluster_members()
            .into_iter()
            .filter(|m| *m != node_id)
            .collect();
        let mut node = Self {
            tally: VoteTally::for_candidate(registry.raft_state.current_term, &node_id),
            registry,
            transport,
            members,
            trust_claims,
            storage,
            rng,
            clock: Arc::new(SystemClock),
            timing,
            now: 0,
            election_deadline: 0,
            next_heartbeat: 0,
            rejections: VecDeque::new(),
            send_failures: 0,
            unsaved: false,
        };
        node.reset_election_timer();
        Ok(node)
    }

    /// Takes election timestamps from `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The registry state (read-only: changes go through the protocol).
    #[must_use]
    pub fn registry(&self) -> &DistributedRegistry {
        &self.registry
    }

    /// The node id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.registry.raft_state.node_id
    }

    /// Whether this node is the leader of its current term.
    #[must_use]
    pub fn is_leader(&self) -> bool {
        self.registry.raft_state.role == RaftRole::Leader
    }

    /// Ticks so far.
    #[must_use]
    pub fn ticks(&self) -> u64 {
        self.now
    }

    /// Sends that failed so far (Raft retries them by itself).
    #[must_use]
    pub fn send_failures(&self) -> u64 {
        self.send_failures
    }

    /// The messages dropped since the last call.
    pub fn take_rejections(&mut self) -> Vec<RaftRejection> {
        self.rejections.drain(..).collect()
    }

    fn reset_election_timer(&mut self) {
        let (low, high) = self.timing.election_timeout_ticks;
        let timeout = self
            .rng
            .gen_range_u64(low, high.saturating_add(1))
            .unwrap_or(low);
        self.election_deadline = self.now.saturating_add(timeout);
    }

    fn now_utc(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Saves the state unless the storage already holds it. Called before
    /// everything that is sent.
    fn persist(&mut self) -> Result<(), RaftError> {
        if !self.unsaved {
            return Ok(());
        }
        let state = &self.registry.raft_state;
        self.storage.save(&PersistentRaftState {
            current_term: state.current_term,
            voted_for: state.voted_for.clone(),
            log: state.log.clone(),
        })?;
        self.unsaved = false;
        Ok(())
    }

    fn send(&mut self, to: &str, message: &RaftMessage) {
        let delivered = message.encode().and_then(|payload| {
            let peer = PeerId::new(to)?;
            self.transport.send(&peer, &payload)?;
            Ok(())
        });
        // Raft tolerates lost and duplicated messages: a failed send (also
        // one whose outcome is unknown) is retried by the protocol itself
        // at the next heartbeat or election.
        if delivered.is_err() {
            self.send_failures += 1;
        }
    }

    fn reject(&mut self, claimed_sender: &str, reason: impl Into<String>) {
        if self.rejections.len() >= MAX_REMEMBERED_REJECTIONS {
            self.rejections.pop_front();
        }
        self.rejections.push_back(RaftRejection {
            claimed_sender: claimed_sender.to_string(),
            reason: reason.into(),
        });
    }

    /// Advances logical time by one tick: starts an election when the
    /// election timeout passed, sends heartbeats when due.
    ///
    /// # Errors
    ///
    /// [`RaftError::Storage`] when the state (an earlier unsaved change, or
    /// the new term and vote of an election) cannot be saved: nothing is
    /// then sent. [`RaftError::TermLimit`] when an election is due and there
    /// is no further term.
    pub fn tick(&mut self) -> Result<(), RaftError> {
        self.now = self.now.saturating_add(1);
        self.persist()?;
        if self.is_leader() {
            if self.now >= self.next_heartbeat {
                self.broadcast_append_entries();
            }
            return Ok(());
        }
        if self.now >= self.election_deadline {
            self.start_election()?;
        }
        Ok(())
    }

    fn start_election(&mut self) -> Result<(), RaftError> {
        self.reset_election_timer();
        let request = self.registry.try_start_election()?;
        self.unsaved = true;
        self.tally = VoteTally::for_candidate(request.term, self.id());
        self.persist()?;
        if self.members.is_empty() {
            let now = self.now_utc();
            self.registry.try_become_leader_at(&self.tally, now)?;
            self.registry.advance_commit_index();
            return Ok(());
        }
        let message = RaftMessage::RequestVote(request);
        let members: Vec<String> = self.members.iter().cloned().collect();
        for member in members {
            self.send(&member, &message);
        }
        Ok(())
    }

    fn broadcast_append_entries(&mut self) {
        self.next_heartbeat = self.now.saturating_add(self.timing.heartbeat_ticks);
        let members: Vec<String> = self.members.iter().cloned().collect();
        for member in members {
            self.send_append_entries(&member);
        }
    }

    fn send_append_entries(&mut self, peer: &str) {
        let Some(mut request) = self.registry.create_append_entries(peer) else {
            return;
        };
        let limit = self.transport.max_payload();
        loop {
            let message = RaftMessage::AppendEntries(request);
            match message.encode() {
                Ok(bytes) if bytes.len() <= limit => {
                    self.send(peer, &message);
                    return;
                }
                Ok(_) => {
                    let RaftMessage::AppendEntries(mut smaller) = message else {
                        return;
                    };
                    if smaller.entries.len() <= 1 {
                        // One entry does not fit the transport: it can never
                        // be replicated over it.
                        self.send_failures += 1;
                        return;
                    }
                    let keep = smaller.entries.len() / 2;
                    smaller.entries.truncate(keep);
                    request = smaller;
                }
                Err(_) => {
                    self.send_failures += 1;
                    return;
                }
            }
        }
    }

    /// Proposes `command` for replication; returns its log index. The
    /// command is applied when it is committed ([`RaftNode::take_committed`]).
    ///
    /// # Errors
    ///
    /// [`RaftError::NotLeader`] on a node that is not the leader (nothing is
    /// appended); [`RaftError::Storage`] when the entry cannot be saved: it
    /// is then not proposed, and the log without it is saved before the node
    /// sends anything (a storage that failed after writing may hold it until
    /// then; an entry read back after a crash in between was never
    /// acknowledged and is replicated or overwritten as Raft decides).
    pub fn propose(&mut self, command: ReplicationCommand) -> Result<u64, RaftError> {
        if !self.is_leader() {
            return Err(RaftError::NotLeader {
                leader: self.registry.current_leader().cloned(),
            });
        }
        let index = self.registry.raft_state.append_log_entry(command);
        self.unsaved = true;
        if let Err(err) = self.persist() {
            self.registry.raft_state.log.pop();
            return Err(err);
        }
        self.registry.advance_commit_index();
        self.broadcast_append_entries();
        Ok(index)
    }

    /// The newly committed entries, in log order. CRDT operations among
    /// them are also applied to the registry's CRDT entries (applying one
    /// twice changes nothing) and advance this node's component of the
    /// registry's vector clock and the entry's clock, as
    /// [`DistributedRegistry::apply_crdt_operation`] does, so that a
    /// cross-datacenter exchange ([`super::dc_sync`]) sends them on.
    pub fn take_committed(&mut self) -> Vec<RaftLogEntry> {
        let entries = self.registry.take_entries_to_apply();
        for entry in &entries {
            if let ReplicationCommand::ApplyCrdtOperation {
                statute_id,
                operation,
            } = &entry.command
            {
                let registry = &mut self.registry;
                registry
                    .local_clock
                    .increment(&registry.cluster_config.node_id);
                let applied = registry
                    .crdt_entries
                    .entry(statute_id.clone())
                    .or_insert_with(|| super::CrdtStatuteEntry::new(statute_id.clone()));
                applied.apply_operation(operation.clone());
                applied.vector_clock.merge(&registry.local_clock);
            }
        }
        entries
    }

    /// Handles every message waiting in the transport; returns how many
    /// were taken.
    ///
    /// # Errors
    ///
    /// [`RaftError::Storage`] when state changed by a message cannot be
    /// saved (the message is then not answered);
    /// [`RaftError::Transport`] when the transport is closed.
    pub fn process(&mut self) -> Result<usize, RaftError> {
        let mut handled = 0;
        loop {
            let envelope = match self.transport.try_recv() {
                Ok(Some(envelope)) => envelope,
                Ok(None) => return Ok(handled),
                Err(TransportError::Timeout) => return Ok(handled),
                Err(err) => return Err(err.into()),
            };
            handled += 1;
            self.handle_envelope(&envelope)?;
        }
    }

    fn sender_of(&mut self, envelope: &Envelope) -> Option<String> {
        let claimed = envelope.claimed_sender().as_str().to_string();
        let sender = match envelope.authenticated_sender() {
            Some(sender) => sender.as_str().to_string(),
            None if self.trust_claims => claimed.clone(),
            None => {
                self.reject(&claimed, "sender not authenticated by the transport");
                return None;
            }
        };
        if !self.members.contains(&sender) {
            self.reject(&claimed, "not a member of the cluster");
            return None;
        }
        Some(sender)
    }

    fn handle_envelope(&mut self, envelope: &Envelope) -> Result<(), RaftError> {
        let Some(sender) = self.sender_of(envelope) else {
            return Ok(());
        };
        let message = match RaftMessage::decode(envelope.payload()) {
            Ok(message) => message,
            Err(reason) => {
                self.reject(&sender, reason);
                return Ok(());
            }
        };
        if message.term() > MAX_RAFT_TERM {
            self.reject(&sender, "a term beyond the last one");
            return Ok(());
        }
        let before = snapshot(&self.registry);
        match message {
            RaftMessage::RequestVote(request) => {
                if request.candidate_id != sender {
                    self.reject(&sender, "vote request for another candidate");
                    return Ok(());
                }
                let response = self.registry.handle_vote_request(request);
                self.unsaved |= snapshot(&self.registry) != before;
                self.persist()?;
                if response.vote_granted {
                    self.reset_election_timer();
                }
                self.send(&sender, &RaftMessage::RequestVoteResponse(response));
            }
            RaftMessage::RequestVoteResponse(response) => {
                let now = self.now_utc();
                let mut tally = std::mem::take(&mut self.tally);
                let outcome = self
                    .registry
                    .handle_vote_response_at(&sender, &response, &mut tally, now);
                self.tally = tally;
                self.unsaved |= snapshot(&self.registry) != before;
                self.persist()?;
                match outcome {
                    VoteOutcome::Elected { .. } => {
                        self.registry.advance_commit_index();
                        self.broadcast_append_entries();
                    }
                    VoteOutcome::SteppedDown { .. } => self.reset_election_timer(),
                    _ => {}
                }
            }
            RaftMessage::AppendEntries(request) => {
                if request.leader_id != sender {
                    self.reject(&sender, "append-entries request for another leader");
                    return Ok(());
                }
                let from_current_leader = request.term >= self.registry.raft_state.current_term;
                let carries_entries = !request.entries.is_empty();
                let response = self.registry.handle_append_entries(request);
                self.unsaved |= carries_entries || snapshot(&self.registry) != before;
                self.persist()?;
                if from_current_leader && !self.is_leader() {
                    self.reset_election_timer();
                }
                self.send(&sender, &RaftMessage::AppendEntriesResponse(response));
            }
            RaftMessage::AppendEntriesResponse(response) => {
                let outcome = self
                    .registry
                    .handle_append_entries_response(&sender, &response);
                self.unsaved |= snapshot(&self.registry) != before;
                self.persist()?;
                match outcome {
                    AppendOutcome::Retry { .. } => self.send_append_entries(&sender),
                    AppendOutcome::Replicated { match_index, .. }
                        if match_index < self.registry.raft_state.last_log_index() =>
                    {
                        self.send_append_entries(&sender);
                    }
                    AppendOutcome::SteppedDown { .. } => self.reset_election_timer(),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}
