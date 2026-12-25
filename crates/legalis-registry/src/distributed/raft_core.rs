//! The leader side of Raft and the vote count (Ongaro and Ousterhout 2014,
//! figure 2: "Rules for Servers", sections 5.2 to 5.4).
//!
//! These methods use only the state of [`DistributedRegistry`]; votes are
//! counted in a [`VoteTally`] kept by the caller (one per election), which
//! is what [`super::raft::RaftNode`] does.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use legalis_core::transport::TransportError;

use super::{
    AppendEntriesResponse, DistributedRegistry, RaftLogEntry, RaftRole, RequestVoteResponse,
};

/// Largest number of entries one append-entries request carries.
pub const MAX_ENTRIES_PER_APPEND: usize = 64;

/// The highest term a node enters. Terms only grow, one per election, so no
/// cluster reaches it by itself. The limit keeps term arithmetic from
/// overflowing and makes the end of the range an error
/// ([`RaftError::TermLimit`]). It is no protection against a hostile member:
/// Raft trusts the members of the cluster, and one that announces this very
/// term leaves no further term for an election.
pub const MAX_RAFT_TERM: u64 = u64::MAX - 1;

/// An error of the Raft implementation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RaftError {
    /// Only the leader accepts commands; `leader` is the leader this node
    /// last heard from.
    #[error("not the leader (leader: {leader:?})")]
    NotLeader {
        /// The last known leader.
        leader: Option<String>,
    },
    /// The node is not a candidate of the current term.
    #[error("not a candidate in term {term}")]
    NotCandidate {
        /// The node's current term.
        term: u64,
    },
    /// The node is at the highest term ([`MAX_RAFT_TERM`]): it cannot
    /// start another election.
    #[error("term {term} is the last one: no further election")]
    TermLimit {
        /// The node's current term.
        term: u64,
    },
    /// The votes are not a strict majority of the cluster.
    #[error("{votes} votes of {cluster} nodes: {needed} needed")]
    NoMajority {
        /// Votes counted (the candidate's own included).
        votes: usize,
        /// Votes needed.
        needed: usize,
        /// Cluster size.
        cluster: usize,
    },
    /// The transport does not authenticate peers and the node was not told
    /// to trust claimed names.
    #[error(
        "the transport does not authenticate peers (use an authenticating transport, or \
         start_insecure_trust_claimed_sender_names for a closed network)"
    )]
    InsecureTransport,
    /// The configuration is inconsistent (e.g. the transport's name is not
    /// the node id).
    #[error("invalid configuration: {0}")]
    Configuration(String),
    /// Durable state could not be read or written; the operation that
    /// needed it was not performed.
    #[error("raft storage: {0}")]
    Storage(String),
    /// A message could not be encoded.
    #[error("encoding: {0}")]
    Encoding(String),
    /// A transport operation failed.
    #[error("transport: {0}")]
    Transport(TransportError),
}

impl From<TransportError> for RaftError {
    fn from(err: TransportError) -> Self {
        RaftError::Transport(err)
    }
}

/// The votes of one election.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoteTally {
    term: u64,
    candidate: String,
    granted: BTreeSet<String>,
    refused: BTreeSet<String>,
}

impl VoteTally {
    /// The tally of `candidate` in `term`, holding the candidate's own vote.
    pub fn for_candidate(term: u64, candidate: &str) -> Self {
        Self {
            term,
            candidate: candidate.to_string(),
            granted: BTreeSet::new(),
            refused: BTreeSet::new(),
        }
    }

    /// The election's term.
    #[must_use]
    pub fn term(&self) -> u64 {
        self.term
    }

    /// Votes counted, the candidate's own included.
    #[must_use]
    pub fn votes(&self) -> usize {
        self.granted.len() + 1
    }

    /// The peers that granted their vote.
    pub fn granted(&self) -> impl Iterator<Item = &str> {
        self.granted.iter().map(String::as_str)
    }

    /// The peers that refused.
    pub fn refused(&self) -> impl Iterator<Item = &str> {
        self.refused.iter().map(String::as_str)
    }
}

/// What a vote response did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoteOutcome {
    /// Not counted (why).
    Ignored(String),
    /// Counted; the election goes on.
    Counted {
        /// Votes so far.
        votes: usize,
        /// Votes needed.
        needed: usize,
    },
    /// The candidate won and is now leader.
    Elected {
        /// Votes received.
        votes: usize,
    },
    /// The response carried a newer term: the node is now a follower in it.
    SteppedDown {
        /// The new term.
        term: u64,
    },
}

/// What an append-entries response did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AppendOutcome {
    /// Not used (why).
    Ignored(String),
    /// The peer stores the log up to `match_index`; `commit_index` is the
    /// leader's commit index afterwards.
    Replicated {
        /// The peer's match index.
        match_index: u64,
        /// The commit index.
        commit_index: u64,
    },
    /// The peer's log did not match; the next request starts at
    /// `next_index`.
    Retry {
        /// The peer's next index.
        next_index: u64,
    },
    /// The response carried a newer term: the node is now a follower in it.
    SteppedDown {
        /// The new term.
        term: u64,
    },
}

impl DistributedRegistry {
    /// The cluster's members: the configured nodes and this node.
    #[must_use]
    pub fn cluster_members(&self) -> BTreeSet<String> {
        let mut members: BTreeSet<String> = self.cluster_config.nodes.iter().cloned().collect();
        members.insert(self.raft_state.node_id.clone());
        members
    }

    /// Votes needed to win an election or commit an entry: a strict
    /// majority of [`Self::cluster_members`].
    #[must_use]
    pub fn majority(&self) -> usize {
        self.cluster_members().len() / 2 + 1
    }

    fn is_peer(&self, node: &str) -> bool {
        node != self.raft_state.node_id && self.cluster_config.nodes.iter().any(|n| n == node)
    }

    /// Counts the answer of `voter` to this node's vote request and makes it
    /// leader once a strict majority voted for it in the current term.
    /// `voter` must be the authenticated sender of the response.
    ///
    /// Ignored: answers while not a candidate, of another term, from
    /// non-members, a second answer from the same voter. A newer term makes
    /// this node a follower.
    pub fn handle_vote_response(
        &mut self,
        voter: &str,
        response: &RequestVoteResponse,
        tally: &mut VoteTally,
    ) -> VoteOutcome {
        self.handle_vote_response_at(voter, response, tally, Utc::now())
    }

    /// [`Self::handle_vote_response`] with the time recorded for an
    /// election that is won.
    pub fn handle_vote_response_at(
        &mut self,
        voter: &str,
        response: &RequestVoteResponse,
        tally: &mut VoteTally,
        now: DateTime<Utc>,
    ) -> VoteOutcome {
        if response.term > MAX_RAFT_TERM {
            return VoteOutcome::Ignored(format!("impossible term {}", response.term));
        }
        if response.term > self.raft_state.current_term {
            self.raft_state.become_follower(response.term);
            return VoteOutcome::SteppedDown {
                term: response.term,
            };
        }
        if self.raft_state.role != RaftRole::Candidate {
            return VoteOutcome::Ignored("not a candidate".into());
        }
        if response.term != self.raft_state.current_term || tally.term != response.term {
            return VoteOutcome::Ignored(format!(
                "answer for term {}, election of term {}",
                response.term, self.raft_state.current_term
            ));
        }
        if tally.candidate != self.raft_state.node_id {
            return VoteOutcome::Ignored("tally of another candidate".into());
        }
        if !self.is_peer(voter) {
            return VoteOutcome::Ignored(format!("{voter} is not a member of the cluster"));
        }
        if tally.granted.contains(voter) || tally.refused.contains(voter) {
            return VoteOutcome::Ignored(format!("{voter} already answered"));
        }
        if response.vote_granted {
            tally.granted.insert(voter.to_string());
        } else {
            tally.refused.insert(voter.to_string());
        }
        match self.try_become_leader_at(tally, now) {
            Ok(votes) => VoteOutcome::Elected { votes },
            Err(_) => VoteOutcome::Counted {
                votes: tally.votes(),
                needed: self.majority(),
            },
        }
    }

    /// Becomes leader if `tally` holds a strict majority of the cluster for
    /// this candidate's current term; returns the votes received.
    ///
    /// # Errors
    ///
    /// [`RaftError::NotCandidate`] when this node is not a candidate of the
    /// tally's term (or did not vote for itself); [`RaftError::NoMajority`]
    /// when the votes are too few.
    pub fn try_become_leader(&mut self, tally: &VoteTally) -> Result<usize, RaftError> {
        self.try_become_leader_at(tally, Utc::now())
    }

    /// [`Self::try_become_leader`] with the time recorded for the election.
    ///
    /// # Errors
    ///
    /// As for [`Self::try_become_leader`].
    pub fn try_become_leader_at(
        &mut self,
        tally: &VoteTally,
        now: DateTime<Utc>,
    ) -> Result<usize, RaftError> {
        let state = &self.raft_state;
        if state.role != RaftRole::Candidate
            || tally.term != state.current_term
            || tally.candidate != state.node_id
            || state.voted_for.as_deref() != Some(state.node_id.as_str())
        {
            return Err(RaftError::NotCandidate {
                term: state.current_term,
            });
        }
        let votes = tally
            .granted
            .iter()
            .filter(|voter| self.is_peer(voter))
            .count()
            + 1;
        let needed = self.majority();
        if votes < needed {
            return Err(RaftError::NoMajority {
                votes,
                needed,
                cluster: self.cluster_members().len(),
            });
        }
        let peers = self.cluster_config.peer_ids();
        self.raft_state.become_leader(&peers);
        self.leader_election.record_election_at(
            self.raft_state.current_term,
            self.raft_state.node_id.clone(),
            votes,
            self.cluster_members().len(),
            now,
        );
        Ok(votes)
    }

    /// Uses the answer of `peer` (its authenticated sender name) to an
    /// append-entries request: on success the peer's match and next index
    /// advance and the commit index follows ([`Self::advance_commit_index`]);
    /// on failure the next request starts one entry earlier.
    pub fn handle_append_entries_response(
        &mut self,
        peer: &str,
        response: &AppendEntriesResponse,
    ) -> AppendOutcome {
        if response.term > MAX_RAFT_TERM {
            return AppendOutcome::Ignored(format!("impossible term {}", response.term));
        }
        if response.term > self.raft_state.current_term {
            self.raft_state.become_follower(response.term);
            return AppendOutcome::SteppedDown {
                term: response.term,
            };
        }
        if self.raft_state.role != RaftRole::Leader {
            return AppendOutcome::Ignored("not the leader".into());
        }
        if response.term < self.raft_state.current_term {
            return AppendOutcome::Ignored(format!("stale answer of term {}", response.term));
        }
        let last = self.raft_state.last_log_index();
        let Some(leader) = self.raft_state.leader_state.as_mut() else {
            return AppendOutcome::Ignored("no leader state".into());
        };
        if !leader.next_index.contains_key(peer) {
            return AppendOutcome::Ignored(format!("{peer} is not a peer"));
        }
        if response.success {
            let reported = response.match_index.min(last);
            let matched = leader.match_index.entry(peer.to_string()).or_insert(0);
            *matched = (*matched).max(reported);
            let match_index = *matched;
            leader.next_index.insert(peer.to_string(), match_index + 1);
            let commit_index = self.advance_commit_index();
            AppendOutcome::Replicated {
                match_index,
                commit_index,
            }
        } else {
            let next = leader.next_index.entry(peer.to_string()).or_insert(1);
            *next = next.saturating_sub(1).max(1);
            AppendOutcome::Retry { next_index: *next }
        }
    }

    /// Advances the leader's commit index to the greatest `N` that a strict
    /// majority stores and whose entry is of the current term (Raft
    /// sections 5.3 and 5.4.2: entries of earlier terms are committed only
    /// through a later entry of the current term). Returns the commit index.
    pub fn advance_commit_index(&mut self) -> u64 {
        if let Some(n) = self.committable_index() {
            self.raft_state.commit_index = n;
        }
        self.raft_state.commit_index
    }

    fn committable_index(&self) -> Option<u64> {
        let state = &self.raft_state;
        if state.role != RaftRole::Leader {
            return None;
        }
        let leader = state.leader_state.as_ref()?;
        let needed = self.majority();
        let mut n = state.last_log_index();
        while n > state.commit_index {
            if state.term_at(n) == Some(state.current_term) {
                let replicas = 1 + leader
                    .match_index
                    .iter()
                    .filter(|(peer, matched)| self.is_peer(peer) && **matched >= n)
                    .count();
                if replicas >= needed {
                    return Some(n);
                }
            }
            n -= 1;
        }
        None
    }

    /// The committed entries not yet applied, in log order; marks them
    /// applied.
    pub fn take_entries_to_apply(&mut self) -> Vec<RaftLogEntry> {
        let mut entries = Vec::new();
        let commit = self
            .raft_state
            .commit_index
            .min(self.raft_state.last_log_index());
        while self.raft_state.last_applied < commit {
            let index = self.raft_state.last_applied + 1;
            let Some(entry) = usize::try_from(index - 1)
                .ok()
                .and_then(|i| self.raft_state.log.get(i))
            else {
                break;
            };
            entries.push(entry.clone());
            self.raft_state.last_applied = index;
        }
        entries
    }
}
