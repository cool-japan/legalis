//! The Raft state machine of one node, driven by [`RaftNode::tick`] and
//! [`RaftNode::step`]; it performs no I/O besides its persistence and
//! leaves outgoing messages in an outbox ([`RaftNode::take_outbox`]).

use super::LogEntry;
use super::message::{MAX_TERM, RaftMessage, encode_message};
use super::persistence::{HardState, RaftPersistence};
use crate::AuditRecord;
use crate::distributed::{DistributedError, NodeId};
use legalis_core::sim_rng::SimRng;
use std::collections::{HashMap, HashSet, VecDeque};

/// Timing and size limits of a [`RaftNode`] (in ticks of
/// [`RaftNode::tick`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaftConfig {
    /// Smallest election timeout, in ticks.
    pub election_timeout_min_ticks: u32,
    /// Largest election timeout, in ticks (each timeout is drawn uniformly
    /// from `[min, max]`, Raft section 5.2).
    pub election_timeout_max_ticks: u32,
    /// Ticks between two heartbeats of a leader (must be below the
    /// smallest election timeout).
    pub heartbeat_ticks: u32,
    /// Most entries in one `AppendEntries` message.
    pub max_entries_per_message: usize,
    /// Largest encoded message sent or accepted (set it to the transport's
    /// [`legalis_core::transport::Transport::max_payload`] or less).
    pub max_message_bytes: usize,
}

impl Default for RaftConfig {
    fn default() -> Self {
        Self {
            election_timeout_min_ticks: 10,
            election_timeout_max_ticks: 20,
            heartbeat_ticks: 3,
            max_entries_per_message: 64,
            max_message_bytes: 1024 * 1024,
        }
    }
}

impl RaftConfig {
    /// Checks the configuration.
    ///
    /// # Errors
    ///
    /// [`DistributedError::InvalidState`] for a heartbeat that is not
    /// shorter than the smallest election timeout, an empty timeout range,
    /// zero entries per message or a message limit below 1 KiB.
    pub fn validate(&self) -> Result<(), DistributedError> {
        if self.heartbeat_ticks == 0
            || self.heartbeat_ticks >= self.election_timeout_min_ticks
            || self.election_timeout_min_ticks > self.election_timeout_max_ticks
        {
            return Err(DistributedError::InvalidState(
                "Raft needs 0 < heartbeat < election timeout min <= max".into(),
            ));
        }
        if self.max_entries_per_message == 0 || self.max_message_bytes < 1024 {
            return Err(DistributedError::InvalidState(
                "Raft needs at least one entry per message and 1 KiB messages".into(),
            ));
        }
        Ok(())
    }
}

/// The role of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Follows a leader (or waits for one).
    Follower,
    /// Asks for votes.
    Candidate,
    /// Replicates its log.
    Leader,
}

/// A committed record, in log order.
#[derive(Debug, Clone)]
pub struct CommittedEntry {
    /// The log index.
    pub index: u64,
    /// The term in which the leader appended it.
    pub term: u64,
    /// The record.
    pub record: AuditRecord,
}

/// One Raft node (Ongaro and Ousterhout 2014, Figure 2) replicating audit
/// records among a fixed set of members.
///
/// Safety properties kept (section 5): at most one leader per term
/// (a node votes once per term, the vote is persisted before it is sent);
/// a leader never overwrites its log; logs that share an entry share all
/// entries before it; an entry is committed only when a majority stores it
/// and it is of the leader's term (earlier entries commit with it, section
/// 5.4.2: a new leader appends a no-op entry to commit them).
///
/// Not provided: membership changes, log compaction / snapshots, and
/// read-only queries through the leader.
pub struct RaftNode<P: RaftPersistence> {
    id: NodeId,
    peers: Vec<NodeId>,
    config: RaftConfig,
    persistence: P,
    rng: SimRng,
    current_term: u64,
    voted_for: Option<NodeId>,
    log: Vec<LogEntry>,
    commit_index: u64,
    last_applied: u64,
    role: Role,
    leader: Option<NodeId>,
    election_elapsed: u32,
    election_timeout: u32,
    heartbeat_elapsed: u32,
    votes: HashSet<NodeId>,
    next_index: HashMap<NodeId, u64>,
    match_index: HashMap<NodeId, u64>,
    outbox: Vec<(NodeId, RaftMessage)>,
    committed: VecDeque<CommittedEntry>,
}

impl<P: RaftPersistence> std::fmt::Debug for RaftNode<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RaftNode")
            .field("id", &self.id)
            .field("role", &self.role)
            .field("term", &self.current_term)
            .field("leader", &self.leader)
            .field("log_len", &self.log.len())
            .field("commit_index", &self.commit_index)
            .finish_non_exhaustive()
    }
}

fn index_of(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

impl<P: RaftPersistence> RaftNode<P> {
    /// A node `id` of the cluster `members` (which includes `id`), with its
    /// state loaded from `persistence`. `rng` draws the election timeouts
    /// (seed it for reproducible tests; use
    /// [`SimRng::from_system_entropy`] in deployments).
    ///
    /// # Errors
    ///
    /// [`DistributedError::InvalidState`] for an invalid configuration, a
    /// membership without `id` or with a repeated member;
    /// the persistence's load errors.
    pub fn new(
        id: NodeId,
        members: impl IntoIterator<Item = NodeId>,
        config: RaftConfig,
        mut persistence: P,
        rng: SimRng,
    ) -> Result<Self, DistributedError> {
        config.validate()?;
        let mut all: Vec<NodeId> = Vec::new();
        for m in members {
            if all.contains(&m) {
                return Err(DistributedError::InvalidState(format!(
                    "member {} is listed twice",
                    m.0
                )));
            }
            all.push(m);
        }
        let Some(own) = all.iter().position(|m| *m == id) else {
            return Err(DistributedError::InvalidState(format!(
                "{} is not a member of its own cluster",
                id.0
            )));
        };
        all.remove(own);
        all.sort_by(|a, b| a.0.cmp(&b.0));
        let (state, log) = persistence.load()?;
        let mut node = Self {
            id,
            peers: all,
            config,
            persistence,
            rng,
            current_term: state.current_term,
            voted_for: state.voted_for,
            log,
            commit_index: 0,
            last_applied: 0,
            role: Role::Follower,
            leader: None,
            election_elapsed: 0,
            election_timeout: 0,
            heartbeat_elapsed: 0,
            votes: HashSet::new(),
            next_index: HashMap::new(),
            match_index: HashMap::new(),
            outbox: Vec::new(),
            committed: VecDeque::new(),
        };
        node.reset_election_timer();
        Ok(node)
    }

    /// This node's id.
    #[must_use]
    pub fn id(&self) -> &NodeId {
        &self.id
    }

    /// The other members.
    #[must_use]
    pub fn peers(&self) -> &[NodeId] {
        &self.peers
    }

    /// Whether `node` is a member (this node included).
    #[must_use]
    pub fn is_member(&self, node: &NodeId) -> bool {
        *node == self.id || self.peers.contains(node)
    }

    /// The current role.
    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }

    /// The current term.
    #[must_use]
    pub fn term(&self) -> u64 {
        self.current_term
    }

    /// The leader of the current term, if known.
    #[must_use]
    pub fn leader(&self) -> Option<&NodeId> {
        self.leader.as_ref()
    }

    /// The highest committed log index.
    #[must_use]
    pub fn commit_index(&self) -> u64 {
        self.commit_index
    }

    /// The index of the last log entry (0 for an empty log).
    #[must_use]
    pub fn last_log_index(&self) -> u64 {
        index_of(self.log.len())
    }

    /// The log (index 1 is the first element).
    #[must_use]
    pub fn log(&self) -> &[LogEntry] {
        &self.log
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &RaftConfig {
        &self.config
    }

    /// Messages to send, in order, with their recipients.
    pub fn take_outbox(&mut self) -> Vec<(NodeId, RaftMessage)> {
        std::mem::take(&mut self.outbox)
    }

    /// Records committed since the last call, in log order (no-op entries
    /// are left out).
    pub fn take_committed(&mut self) -> Vec<CommittedEntry> {
        self.committed.drain(..).collect()
    }

    fn majority(&self) -> usize {
        let total = self.peers.len() + 1;
        total / 2 + 1
    }

    fn term_at(&self, index: u64) -> Option<u64> {
        if index == 0 {
            return Some(0);
        }
        let i = usize::try_from(index - 1).ok()?;
        self.log.get(i).map(|e| e.term)
    }

    fn last_log_term(&self) -> u64 {
        self.log.last().map_or(0, |e| e.term)
    }

    fn reset_election_timer(&mut self) {
        let min = u64::from(self.config.election_timeout_min_ticks);
        let max = u64::from(self.config.election_timeout_max_ticks);
        let drawn = self.rng.gen_range_u64(min, max + 1).unwrap_or(min);
        self.election_timeout =
            u32::try_from(drawn).unwrap_or(self.config.election_timeout_max_ticks);
        self.election_elapsed = 0;
    }

    /// Stores `term` and `voted_for` and takes them over once they are
    /// stored. When the save fails the node keeps its old term and vote, so
    /// it never answers in a term that is not durable.
    fn set_hard_state(
        &mut self,
        term: u64,
        voted_for: Option<NodeId>,
    ) -> Result<(), DistributedError> {
        let state = HardState {
            current_term: term,
            voted_for,
        };
        self.persistence.save_hard_state(&state)?;
        self.current_term = state.current_term;
        self.voted_for = state.voted_for;
        Ok(())
    }

    fn become_follower(
        &mut self,
        term: u64,
        leader: Option<NodeId>,
    ) -> Result<(), DistributedError> {
        if term > self.current_term {
            self.set_hard_state(term, None)?;
        }
        self.role = Role::Follower;
        self.leader = leader;
        self.votes.clear();
        Ok(())
    }

    /// Advances time by one tick: a follower or candidate whose election
    /// timeout passed starts an election; a leader sends heartbeats.
    ///
    /// # Errors
    ///
    /// Persistence errors (no message depending on the change is sent);
    /// [`DistributedError::InvalidState`] when an election would exceed
    /// [`MAX_TERM`].
    pub fn tick(&mut self) -> Result<(), DistributedError> {
        match self.role {
            Role::Leader => {
                self.heartbeat_elapsed += 1;
                if self.heartbeat_elapsed >= self.config.heartbeat_ticks {
                    self.heartbeat_elapsed = 0;
                    self.broadcast_append();
                }
                Ok(())
            }
            Role::Follower | Role::Candidate => {
                self.election_elapsed += 1;
                if self.election_elapsed >= self.election_timeout {
                    self.start_election()
                } else {
                    Ok(())
                }
            }
        }
    }

    fn start_election(&mut self) -> Result<(), DistributedError> {
        let term = self
            .current_term
            .checked_add(1)
            .filter(|t| *t <= MAX_TERM)
            .ok_or_else(|| {
                DistributedError::InvalidState(format!(
                    "no Raft term after {} is left",
                    self.current_term
                ))
            })?;
        self.set_hard_state(term, Some(self.id.clone()))?;
        self.role = Role::Candidate;
        self.leader = None;
        self.votes.clear();
        self.votes.insert(self.id.clone());
        self.reset_election_timer();
        tracing::debug!(node = %self.id.0, term = self.current_term, "starting a Raft election");
        if self.votes.len() >= self.majority() {
            return self.become_leader();
        }
        let request = RaftMessage::RequestVote {
            term: self.current_term,
            last_log_index: self.last_log_index(),
            last_log_term: self.last_log_term(),
        };
        for peer in self.peers.clone() {
            self.outbox.push((peer, request.clone()));
        }
        Ok(())
    }

    fn become_leader(&mut self) -> Result<(), DistributedError> {
        self.role = Role::Leader;
        self.leader = Some(self.id.clone());
        self.heartbeat_elapsed = 0;
        let next = self.last_log_index() + 1;
        self.next_index = self.peers.iter().map(|p| (p.clone(), next)).collect();
        self.match_index = self.peers.iter().map(|p| (p.clone(), 0)).collect();
        tracing::info!(node = %self.id.0, term = self.current_term, "became Raft leader");
        // Section 5.4.2 / 8: an entry of the new term lets entries of
        // earlier terms commit.
        self.append_local(LogEntry {
            term: self.current_term,
            record: None,
        })?;
        self.broadcast_append();
        self.advance_commit();
        Ok(())
    }

    fn append_local(&mut self, entry: LogEntry) -> Result<u64, DistributedError> {
        let index = self.last_log_index() + 1;
        self.persistence
            .replace_from(index, std::slice::from_ref(&entry))?;
        self.log.push(entry);
        Ok(index)
    }

    /// Appends `record` to the log (leader only) and starts replicating
    /// it; returns its log index. The record is committed when it appears
    /// in [`RaftNode::take_committed`].
    ///
    /// # Errors
    ///
    /// An error for which [`DistributedError::is_not_leader`] is true on a
    /// node that is not the leader (see [`RaftNode::leader`]);
    /// [`DistributedError::InvalidState`] for a record whose hash does not
    /// match its content or whose encoding exceeds the message limit;
    /// persistence errors.
    pub fn propose(&mut self, record: AuditRecord) -> Result<u64, DistributedError> {
        if self.role != Role::Leader {
            return Err(DistributedError::not_leader(match &self.leader {
                Some(l) => format!("the leader is {}", l.0),
                None => "no leader is known".to_string(),
            }));
        }
        record
            .try_verify()
            .map_err(|e| DistributedError::InvalidState(format!("proposed record: {e}")))?;
        let entry = LogEntry {
            term: self.current_term,
            record: Some(record),
        };
        let probe = encode_message(&RaftMessage::AppendEntries {
            term: u64::MAX,
            prev_log_index: u64::MAX,
            prev_log_term: u64::MAX,
            entries: vec![entry.clone()],
            leader_commit: u64::MAX,
        })?;
        if probe.len() > self.config.max_message_bytes {
            return Err(DistributedError::InvalidState(format!(
                "the record's encoding of {} bytes exceeds the Raft message limit of {}",
                probe.len(),
                self.config.max_message_bytes
            )));
        }
        let index = self.append_local(entry)?;
        self.broadcast_append();
        self.advance_commit();
        Ok(index)
    }

    fn broadcast_append(&mut self) {
        for peer in self.peers.clone() {
            self.send_append(&peer);
        }
    }

    fn send_append(&mut self, peer: &NodeId) {
        let next = self
            .next_index
            .get(peer)
            .copied()
            .unwrap_or(self.last_log_index() + 1)
            .max(1);
        let prev_log_index = next - 1;
        let prev_log_term = self.term_at(prev_log_index).unwrap_or(0);
        let start = usize::try_from(prev_log_index)
            .unwrap_or(usize::MAX)
            .min(self.log.len());
        let mut count = (self.log.len() - start).min(self.config.max_entries_per_message);
        loop {
            let message = RaftMessage::AppendEntries {
                term: self.current_term,
                prev_log_index,
                prev_log_term,
                entries: self.log[start..start + count].to_vec(),
                leader_commit: self.commit_index,
            };
            let fits = encode_message(&message)
                .map(|b| b.len() <= self.config.max_message_bytes)
                .unwrap_or(false);
            if fits || count == 0 {
                self.outbox.push((peer.clone(), message));
                return;
            }
            count /= 2;
        }
    }

    fn advance_commit(&mut self) {
        let last = self.last_log_index();
        let mut n = last;
        while n > self.commit_index {
            if self.term_at(n) == Some(self.current_term) {
                let replicas = 1 + self.match_index.values().filter(|&&m| m >= n).count();
                if replicas >= self.majority() {
                    self.commit_index = n;
                    break;
                }
            }
            n -= 1;
        }
        self.apply();
    }

    fn apply(&mut self) {
        while self.last_applied < self.commit_index {
            self.last_applied += 1;
            let Some(entry) = usize::try_from(self.last_applied - 1)
                .ok()
                .and_then(|i| self.log.get(i))
            else {
                break;
            };
            if let Some(record) = &entry.record {
                self.committed.push_back(CommittedEntry {
                    index: self.last_applied,
                    term: entry.term,
                    record: record.clone(),
                });
            }
        }
    }

    /// Handles a message from member `from`. Messages from non-members are
    /// dropped (the caller should not pass them; [`super::RaftServer`]
    /// refuses them before).
    ///
    /// # Errors
    ///
    /// [`DistributedError::InvalidState`] for a message that no correct
    /// member sends (a term or index beyond [`MAX_TERM`], entries out of
    /// order, a conflict with a committed entry); it changes nothing except
    /// that a higher term in the last case is taken over. Persistence errors
    /// (no reply depending on the change is sent).
    pub fn step(&mut self, from: &NodeId, message: RaftMessage) -> Result<(), DistributedError> {
        if !self.peers.contains(from) {
            tracing::warn!(node = %self.id.0, from = %from.0, "dropping a Raft message from a non-member");
            return Ok(());
        }
        message
            .check()
            .map_err(|e| DistributedError::InvalidState(format!("message of {}: {e}", from.0)))?;
        if message.term() > self.current_term {
            self.become_follower(message.term(), None)?;
        }
        match message {
            RaftMessage::RequestVote {
                term,
                last_log_index,
                last_log_term,
            } => self.on_request_vote(from, term, last_log_index, last_log_term),
            RaftMessage::RequestVoteReply { term, granted } => {
                if self.role == Role::Candidate && term == self.current_term && granted {
                    self.votes.insert(from.clone());
                    if self.votes.len() >= self.majority() {
                        self.become_leader()?;
                    }
                }
                Ok(())
            }
            RaftMessage::AppendEntries {
                term,
                prev_log_index,
                prev_log_term,
                entries,
                leader_commit,
            } => self.on_append_entries(
                from,
                term,
                prev_log_index,
                prev_log_term,
                entries,
                leader_commit,
            ),
            RaftMessage::AppendEntriesReply {
                term,
                success,
                match_index,
            } => {
                self.on_append_reply(from, term, success, match_index);
                Ok(())
            }
        }
    }

    fn on_request_vote(
        &mut self,
        from: &NodeId,
        term: u64,
        last_log_index: u64,
        last_log_term: u64,
    ) -> Result<(), DistributedError> {
        let up_to_date = last_log_term > self.last_log_term()
            || (last_log_term == self.last_log_term() && last_log_index >= self.last_log_index());
        let free = self.voted_for.as_ref().is_none_or(|v| v == from);
        let granted = term == self.current_term && free && up_to_date;
        if granted {
            self.set_hard_state(self.current_term, Some(from.clone()))?;
            self.reset_election_timer();
        }
        self.outbox.push((
            from.clone(),
            RaftMessage::RequestVoteReply {
                term: self.current_term,
                granted,
            },
        ));
        Ok(())
    }

    fn on_append_entries(
        &mut self,
        from: &NodeId,
        term: u64,
        prev_log_index: u64,
        prev_log_term: u64,
        entries: Vec<LogEntry>,
        leader_commit: u64,
    ) -> Result<(), DistributedError> {
        if term < self.current_term {
            self.outbox.push((
                from.clone(),
                RaftMessage::AppendEntriesReply {
                    term: self.current_term,
                    success: false,
                    match_index: self.last_log_index(),
                },
            ));
            return Ok(());
        }
        // term == current_term: `from` is this term's leader.
        if self.role != Role::Follower || self.leader.as_ref() != Some(from) {
            self.become_follower(term, Some(from.clone()))?;
        }
        self.reset_election_timer();
        if self.term_at(prev_log_index) != Some(prev_log_term) {
            self.outbox.push((
                from.clone(),
                RaftMessage::AppendEntriesReply {
                    term: self.current_term,
                    success: false,
                    match_index: self.last_log_index().min(prev_log_index.saturating_sub(1)),
                },
            ));
            return Ok(());
        }
        // Find the first entry that is new or conflicts.
        let mut first_new = None;
        for (k, entry) in entries.iter().enumerate() {
            let index = prev_log_index.saturating_add(1).saturating_add(index_of(k));
            match self.term_at(index) {
                Some(t) if t == entry.term => continue,
                _ => {
                    first_new = Some((k, index));
                    break;
                }
            }
        }
        if let Some((k, index)) = first_new {
            if index <= self.commit_index {
                // A leader of this term can never contradict a committed
                // entry (Leader Completeness); refuse rather than lose it.
                return Err(DistributedError::InvalidState(format!(
                    "leader {} sent an entry that conflicts with committed index {index}",
                    from.0
                )));
            }
            self.persistence.replace_from(index, &entries[k..])?;
            let keep = usize::try_from(index - 1)
                .unwrap_or(usize::MAX)
                .min(self.log.len());
            self.log.truncate(keep);
            self.log.extend_from_slice(&entries[k..]);
        }
        let last_new = prev_log_index.saturating_add(index_of(entries.len()));
        if leader_commit > self.commit_index {
            self.commit_index = leader_commit.min(last_new).max(self.commit_index);
            self.apply();
        }
        self.outbox.push((
            from.clone(),
            RaftMessage::AppendEntriesReply {
                term: self.current_term,
                success: true,
                match_index: last_new,
            },
        ));
        Ok(())
    }

    fn on_append_reply(&mut self, from: &NodeId, term: u64, success: bool, match_index: u64) {
        if self.role != Role::Leader || term != self.current_term {
            return;
        }
        if success {
            let matched = match_index.min(self.last_log_index());
            let entry = self.match_index.entry(from.clone()).or_insert(0);
            if matched > *entry {
                *entry = matched;
            }
            let m = *entry;
            self.next_index.insert(from.clone(), m + 1);
            self.advance_commit();
            if m < self.last_log_index() {
                self.send_append(from);
            }
        } else {
            let next = self.next_index.get(from).copied().unwrap_or(1);
            let lowered = next
                .saturating_sub(1)
                .min(match_index.saturating_add(1))
                .max(1);
            self.next_index.insert(from.clone(), lowered);
            self.send_append(from);
        }
    }
}
