//! Agreement of several nodes on audit records.
//!
//! Two mechanisms are implemented:
//!
//! * **Majority voting** ([`ConsensusAlgorithm::Majority`], this module's
//!   [`ConsensusManager`]): a node proposes a record; the members vote on
//!   it; a proposal is accepted when `quorum_size` distinct members accept
//!   it, and rejected when acceptance can no longer reach the quorum. Votes
//!   from other nodes count only as [`SignedVote`]s: signatures of the
//!   member's registered legalis-crypto key under
//!   [`crate::contexts::CONSENSUS_VOTE_CONTEXT`] over the proposal id, the
//!   record hash, the vote and the voter. Each member counts once; a second,
//!   different vote of the same member is refused as equivocation. With a
//!   known membership the quorum must be a strict majority, so a proposal
//!   can never be both accepted and rejected.
//! * **Raft** ([`ConsensusAlgorithm::Raft`]): a replicated log of records
//!   with leader election, implemented in [`super::raft`] (Ongaro and
//!   Ousterhout, "In Search of an Understandable Consensus Algorithm",
//!   USENIX ATC 2014). [`ConsensusManager`] does not run Raft; it refuses
//!   votes when configured for it and names [`super::raft::RaftNode`].
//!
//! [`ConsensusAlgorithm::Paxos`] and [`ConsensusAlgorithm::Pbft`] are not
//! implemented in this release: a manager configured for them refuses every
//! vote with an error for which [`DistributedError::is_not_implemented`] is
//! true. (0.1.6 accepted every algorithm and ran the same unsigned tally
//! for all of them, counting a voter as often as it voted.)

use super::{DistributedError, NodeId};
use crate::AuditRecord;
use crate::contexts::CONSENSUS_VOTE_CONTEXT;
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::sign::{PublicKey, Signature, Signer};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Consensus algorithm type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsensusAlgorithm {
    /// Majority voting by signed votes of registered members
    /// ([`ConsensusManager`]).
    Majority,
    /// Raft: a replicated log with leader election ([`super::raft`]).
    Raft,
    /// Paxos. Not implemented in this release: refused with a
    /// not-implemented error.
    Paxos,
    /// Practical Byzantine Fault Tolerance. Not implemented in this
    /// release: refused with a not-implemented error.
    Pbft,
}

/// Consensus configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsensusConfig {
    /// The algorithm (see the [module documentation](self)).
    pub algorithm: ConsensusAlgorithm,
    /// Number of distinct members whose acceptance decides a proposal.
    pub quorum_size: usize,
    /// Time after which an undecided proposal times out
    /// ([`ConsensusManager::check_timeouts`]).
    pub timeout_ms: u64,
    /// Not used by majority voting (votes are not retried); kept for
    /// configuration compatibility.
    pub max_retries: usize,
}

impl Default for ConsensusConfig {
    fn default() -> Self {
        Self {
            algorithm: ConsensusAlgorithm::Majority,
            quorum_size: 3,
            timeout_ms: 5000,
            max_retries: 3,
        }
    }
}

/// Proposal for a new audit record
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordProposal {
    pub proposal_id: uuid::Uuid,
    pub record: AuditRecord,
    pub proposer: NodeId,
    pub timestamp: DateTime<Utc>,
}

impl RecordProposal {
    pub fn new(record: AuditRecord, proposer: NodeId) -> Self {
        Self::new_at(record, proposer, SystemClock.now())
    }

    /// A proposal made at `timestamp`.
    pub fn new_at(record: AuditRecord, proposer: NodeId, timestamp: DateTime<Utc>) -> Self {
        Self {
            proposal_id: uuid::Uuid::new_v4(),
            record,
            proposer,
            timestamp,
        }
    }
}

/// Vote on a proposal
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Vote {
    Accept,
    Reject,
    Abstain,
}

/// Vote cast by a node
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoteCast {
    /// The voter's name. A claim unless the vote arrives as a
    /// [`SignedVote`] that verifies.
    pub voter: NodeId,
    pub proposal_id: uuid::Uuid,
    pub vote: Vote,
    pub timestamp: DateTime<Utc>,
    pub reason: Option<String>,
}

impl VoteCast {
    pub fn new(voter: NodeId, proposal_id: uuid::Uuid, vote: Vote) -> Self {
        Self {
            voter,
            proposal_id,
            vote,
            timestamp: SystemClock.now(),
            reason: None,
        }
    }

    pub fn with_reason(mut self, reason: String) -> Self {
        self.reason = Some(reason);
        self
    }
}

/// What a member signs for a vote (canonical JSON, RFC 8785).
#[derive(Serialize)]
struct VoteStatement<'a> {
    proposal_id: uuid::Uuid,
    record_hash: &'a str,
    vote: Vote,
    voter: &'a str,
}

/// A vote signed by the voter's key: the proposal id, the hash of the
/// proposed record, the vote and the voter's name, under
/// [`CONSENSUS_VOTE_CONTEXT`]. The time and reason of the [`VoteCast`] are
/// not signed (they are the voter's remarks, not part of the decision).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedVote {
    vote: VoteCast,
    record_hash: String,
    signature: Signature,
}

fn statement_bytes(vote: &VoteCast, record_hash: &str) -> Result<Vec<u8>, DistributedError> {
    legalis_crypto::canonical::to_canonical_bytes(&VoteStatement {
        proposal_id: vote.proposal_id,
        record_hash,
        vote: vote.vote,
        voter: &vote.voter.0,
    })
    .map_err(|e| DistributedError::ConsensusError(format!("cannot encode the vote: {e}")))
}

impl SignedVote {
    /// Signs `vote` on the proposal of a record whose hash is
    /// `record_hash`.
    ///
    /// # Errors
    ///
    /// [`DistributedError::ConsensusError`] when the signer fails.
    pub fn sign(
        vote: VoteCast,
        record_hash: &str,
        signer: &dyn Signer,
    ) -> Result<Self, DistributedError> {
        let signature = signer
            .sign(
                CONSENSUS_VOTE_CONTEXT,
                &statement_bytes(&vote, record_hash)?,
            )
            .map_err(|e| DistributedError::ConsensusError(format!("cannot sign the vote: {e}")))?;
        Ok(Self {
            vote,
            record_hash: record_hash.to_string(),
            signature,
        })
    }

    /// The vote.
    #[must_use]
    pub fn vote(&self) -> &VoteCast {
        &self.vote
    }

    /// The hash of the record the vote is about.
    #[must_use]
    pub fn record_hash(&self) -> &str {
        &self.record_hash
    }

    /// The signature.
    #[must_use]
    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    /// Checks the signature with `key`.
    ///
    /// # Errors
    ///
    /// [`DistributedError::ConsensusError`] when it does not verify.
    pub fn verify(&self, key: &PublicKey) -> Result<(), DistributedError> {
        key.verify(
            CONSENSUS_VOTE_CONTEXT,
            &statement_bytes(&self.vote, &self.record_hash)?,
            &self.signature,
        )
        .map_err(|e| {
            DistributedError::ConsensusError(format!(
                "vote of {} does not verify: {e}",
                self.vote.voter.0
            ))
        })
    }
}

/// Status of a consensus round
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsensusStatus {
    /// Proposal is pending votes
    Pending,
    /// Consensus reached - proposal accepted
    Accepted,
    /// Consensus reached - proposal rejected
    Rejected,
    /// Timeout occurred before consensus
    Timeout,
    /// Not enough nodes available for consensus
    InsufficientNodes,
}

/// Result of a consensus round
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsensusResult {
    pub proposal_id: uuid::Uuid,
    pub status: ConsensusStatus,
    pub accept_votes: usize,
    pub reject_votes: usize,
    pub abstain_votes: usize,
    /// The counted votes, one per voter.
    pub votes: Vec<VoteCast>,
    pub decided_at: DateTime<Utc>,
}

impl ConsensusResult {
    pub fn new(proposal_id: uuid::Uuid, status: ConsensusStatus) -> Self {
        Self {
            proposal_id,
            status,
            accept_votes: 0,
            reject_votes: 0,
            abstain_votes: 0,
            votes: Vec::new(),
            decided_at: SystemClock.now(),
        }
    }

    /// Counts `vote` once per voter: a vote for another proposal, or a
    /// further vote of a voter already counted, is ignored (0.1.6 counted
    /// every call). Use [`ConsensusResult::try_add_vote`] to learn why a
    /// vote was not counted.
    pub fn add_vote(&mut self, vote: VoteCast) {
        if let Err(e) = self.try_add_vote(vote) {
            tracing::warn!(error = %e, "vote not counted");
        }
    }

    /// Counts `vote`; `Ok(false)` when the same voter already cast the
    /// same vote.
    ///
    /// # Errors
    ///
    /// [`DistributedError::ConsensusError`] for a vote on another proposal,
    /// and for a voter who already voted differently (equivocation; the
    /// first vote stands).
    pub fn try_add_vote(&mut self, vote: VoteCast) -> Result<bool, DistributedError> {
        if vote.proposal_id != self.proposal_id {
            return Err(DistributedError::ConsensusError(format!(
                "vote for proposal {} given to proposal {}",
                vote.proposal_id, self.proposal_id
            )));
        }
        if let Some(previous) = self.votes.iter().find(|v| v.voter == vote.voter) {
            if previous.vote == vote.vote {
                return Ok(false);
            }
            return Err(DistributedError::ConsensusError(format!(
                "{} already voted {:?} and now votes {:?}; the first vote stands",
                vote.voter.0, previous.vote, vote.vote
            )));
        }
        match vote.vote {
            Vote::Accept => self.accept_votes += 1,
            Vote::Reject => self.reject_votes += 1,
            Vote::Abstain => self.abstain_votes += 1,
        }
        self.votes.push(vote);
        Ok(true)
    }

    pub fn total_votes(&self) -> usize {
        self.accept_votes + self.reject_votes + self.abstain_votes
    }

    pub fn has_quorum(&self, quorum_size: usize) -> bool {
        self.total_votes() >= quorum_size
    }

    pub fn is_accepted(&self, quorum_size: usize) -> bool {
        self.accept_votes >= quorum_size
    }

    /// Whether more votes rejected the proposal than the votes beyond the
    /// quorum (the 0.1.6 rule; it panicked on overflow when fewer than
    /// `quorum_size` votes were cast). With a known membership
    /// [`ConsensusManager`] decides with [`ConsensusResult::cannot_reach`].
    pub fn is_rejected(&self, quorum_size: usize) -> bool {
        self.total_votes() >= quorum_size
            && self.reject_votes > self.total_votes().saturating_sub(quorum_size)
    }

    /// Whether acceptance can no longer reach `quorum_size` among
    /// `members` voters: the accepting votes plus the members who have not
    /// voted are fewer than the quorum.
    pub fn cannot_reach(&self, quorum_size: usize, members: usize) -> bool {
        let outstanding = members.saturating_sub(self.total_votes());
        self.accept_votes + outstanding < quorum_size
    }
}

/// How [`ConsensusManager`] learns who voted.
#[derive(Debug, Clone)]
enum Membership {
    /// Only the local node's own votes and signed votes of these members
    /// count.
    Members(HashMap<NodeId, PublicKey>),
    /// No membership: only the local node's own votes count.
    LocalOnly,
    /// 0.1.6 behaviour, by explicit opt-in: voter names are trusted as
    /// claimed.
    TrustClaims,
}

/// Consensus manager for coordinating agreement on records by majority
/// voting (see the [module documentation](self)).
pub struct ConsensusManager {
    node_id: NodeId,
    config: ConsensusConfig,
    active_proposals: HashMap<uuid::Uuid, RecordProposal>,
    consensus_results: HashMap<uuid::Uuid, ConsensusResult>,
    membership: Membership,
    clock: Arc<dyn Clock>,
}

impl ConsensusManager {
    /// A manager without a membership: only votes cast by this node through
    /// [`ConsensusManager::cast_vote`] count; votes of other nodes are
    /// refused because their voter names are unauthenticated (use
    /// [`ConsensusManager::with_members`] and signed votes).
    pub fn new(node_id: NodeId, config: ConsensusConfig) -> Self {
        Self {
            node_id,
            config,
            active_proposals: HashMap::new(),
            consensus_results: HashMap::new(),
            membership: Membership::LocalOnly,
            clock: Arc::new(SystemClock),
        }
    }

    /// Uses `clock` for proposal times, vote times of this node and decision
    /// times (default: the system clock).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// A manager whose voters are `members` (the local node among them),
    /// each with its legalis-crypto public key. Votes of other members
    /// count only as [`SignedVote`]s.
    ///
    /// # Errors
    ///
    /// [`DistributedError::InvalidState`] when the local node is not a
    /// member, a member is listed twice, or `quorum_size` is not a strict
    /// majority of the members (at most their number).
    pub fn with_members(
        node_id: NodeId,
        config: ConsensusConfig,
        members: impl IntoIterator<Item = (NodeId, PublicKey)>,
    ) -> Result<Self, DistributedError> {
        let mut map = HashMap::new();
        for (id, key) in members {
            if map.insert(id.clone(), key).is_some() {
                return Err(DistributedError::InvalidState(format!(
                    "member {} is listed twice",
                    id.0
                )));
            }
        }
        if !map.contains_key(&node_id) {
            return Err(DistributedError::InvalidState(format!(
                "the local node {} is not a member",
                node_id.0
            )));
        }
        let n = map.len();
        if config.quorum_size <= n / 2 || config.quorum_size > n {
            return Err(DistributedError::InvalidState(format!(
                "quorum {} must be more than half of the {n} members and at most {n}",
                config.quorum_size
            )));
        }
        let mut manager = Self::new(node_id, config);
        manager.membership = Membership::Members(map);
        Ok(manager)
    }

    /// A manager that trusts the voter name in every [`VoteCast`] given to
    /// [`ConsensusManager::record_vote`], as 0.1.6 did. Anyone who can hand
    /// this manager a vote can vote under any name (each name still counts
    /// once). For closed test setups only.
    pub fn insecure_trust_claimed_voter_names(node_id: NodeId, config: ConsensusConfig) -> Self {
        let mut manager = Self::new(node_id, config);
        manager.membership = Membership::TrustClaims;
        manager
    }

    fn check_algorithm(&self) -> Result<(), DistributedError> {
        match self.config.algorithm {
            ConsensusAlgorithm::Majority => Ok(()),
            ConsensusAlgorithm::Raft => Err(DistributedError::ConsensusError(
                "ConsensusManager implements majority voting; Raft runs in distributed::raft::RaftNode"
                    .into(),
            )),
            ConsensusAlgorithm::Paxos => Err(DistributedError::not_implemented(
                "Paxos consensus is not implemented",
            )),
            ConsensusAlgorithm::Pbft => Err(DistributedError::not_implemented(
                "PBFT consensus is not implemented",
            )),
        }
    }

    /// Propose a new audit record for consensus
    pub fn propose_record(&mut self, record: AuditRecord) -> RecordProposal {
        let now = self.clock.now();
        self.propose_record_at(record, now)
    }

    /// [`ConsensusManager::propose_record`] at time `now`.
    pub fn propose_record_at(&mut self, record: AuditRecord, now: DateTime<Utc>) -> RecordProposal {
        let proposal = RecordProposal::new_at(record, self.node_id.clone(), now);
        self.active_proposals
            .insert(proposal.proposal_id, proposal.clone());
        proposal
    }

    /// Registers a proposal made by another node, so that votes on it can
    /// be checked against its record.
    ///
    /// # Errors
    ///
    /// [`DistributedError::InvalidState`] when the record's hash does not
    /// match its content, or another record is already registered under
    /// the proposal id.
    pub fn register_proposal(&mut self, proposal: RecordProposal) -> Result<(), DistributedError> {
        proposal
            .record
            .try_verify()
            .map_err(|e| DistributedError::InvalidState(format!("proposed record: {e}")))?;
        if let Some(existing) = self.active_proposals.get(&proposal.proposal_id) {
            if existing.record.record_hash != proposal.record.record_hash {
                return Err(DistributedError::InvalidState(format!(
                    "proposal {} is already registered with another record",
                    proposal.proposal_id
                )));
            }
            return Ok(());
        }
        self.active_proposals.insert(proposal.proposal_id, proposal);
        Ok(())
    }

    /// Cast a vote on a proposal
    ///
    /// # Errors
    ///
    /// [`DistributedError::ConsensusError`] for an unknown proposal, a
    /// manager configured for another algorithm than majority voting, or a
    /// changed vote.
    pub fn cast_vote(
        &mut self,
        proposal_id: uuid::Uuid,
        vote: Vote,
    ) -> Result<VoteCast, DistributedError> {
        self.check_algorithm()?;
        if !self.active_proposals.contains_key(&proposal_id) {
            return Err(DistributedError::ConsensusError(
                "Proposal not found".to_string(),
            ));
        }
        let mut vote_cast = VoteCast::new(self.node_id.clone(), proposal_id, vote);
        vote_cast.timestamp = self.clock.now();
        self.count(vote_cast.clone())?;
        Ok(vote_cast)
    }

    /// Casts this node's vote and signs it with `signer` (the node's
    /// registered key), for sending to the other members.
    ///
    /// # Errors
    ///
    /// As [`ConsensusManager::cast_vote`]; signing errors.
    pub fn cast_signed_vote(
        &mut self,
        proposal_id: uuid::Uuid,
        vote: Vote,
        signer: &dyn Signer,
    ) -> Result<SignedVote, DistributedError> {
        self.check_algorithm()?;
        let record_hash = self
            .active_proposals
            .get(&proposal_id)
            .map(|p| p.record.record_hash.clone())
            .ok_or_else(|| DistributedError::ConsensusError("Proposal not found".to_string()))?;
        let mut vote_cast = VoteCast::new(self.node_id.clone(), proposal_id, vote);
        vote_cast.timestamp = self.clock.now();
        let signed = SignedVote::sign(vote_cast.clone(), &record_hash, signer)?;
        self.count(vote_cast)?;
        Ok(signed)
    }

    /// Record a vote. Only this node's own votes are accepted here unless
    /// the manager trusts claimed names
    /// ([`ConsensusManager::insecure_trust_claimed_voter_names`]): the
    /// voter name of a [`VoteCast`] is not authenticated. Votes of other
    /// members go through [`ConsensusManager::record_signed_vote`].
    ///
    /// # Errors
    ///
    /// [`DistributedError::ConsensusError`] for a vote of another node
    /// (unauthenticated), a manager configured for another algorithm, a
    /// vote on another proposal or a changed vote.
    pub fn record_vote(&mut self, vote: VoteCast) -> Result<(), DistributedError> {
        self.check_algorithm()?;
        if vote.voter != self.node_id && !matches!(self.membership, Membership::TrustClaims) {
            return Err(DistributedError::ConsensusError(format!(
                "unauthenticated vote claimed by {}: use record_signed_vote with a member's signature",
                vote.voter.0
            )));
        }
        self.count(vote)
    }

    /// Records a vote of a member, after checking its signature with the
    /// member's registered key and its record hash against the proposal.
    ///
    /// # Errors
    ///
    /// [`DistributedError::ConsensusError`] for a manager without a
    /// membership or configured for another algorithm, a voter who is not
    /// a member, an unknown proposal, a vote about another record, a
    /// signature that does not verify, or a changed vote.
    pub fn record_signed_vote(&mut self, vote: &SignedVote) -> Result<(), DistributedError> {
        self.check_algorithm()?;
        let Membership::Members(members) = &self.membership else {
            return Err(DistributedError::ConsensusError(
                "this manager has no membership: build it with ConsensusManager::with_members"
                    .into(),
            ));
        };
        let key = members.get(&vote.vote.voter).ok_or_else(|| {
            DistributedError::ConsensusError(format!("{} is not a member", vote.vote.voter.0))
        })?;
        let proposal = self
            .active_proposals
            .get(&vote.vote.proposal_id)
            .ok_or_else(|| DistributedError::ConsensusError("Proposal not found".to_string()))?;
        if proposal.record.record_hash != vote.record_hash {
            return Err(DistributedError::ConsensusError(format!(
                "vote of {} is about another record",
                vote.vote.voter.0
            )));
        }
        vote.verify(key)?;
        self.count(vote.vote.clone())
    }

    /// Counts a vote whose voter has been established, and decides.
    fn count(&mut self, vote: VoteCast) -> Result<(), DistributedError> {
        let members = match &self.membership {
            Membership::Members(m) => Some(m.len()),
            Membership::LocalOnly | Membership::TrustClaims => None,
        };
        let quorum = self.config.quorum_size;
        // The decision time is this node's clock, never the vote's own
        // (unsigned) timestamp.
        let decided_at = self.clock.now();
        let result = self
            .consensus_results
            .entry(vote.proposal_id)
            .or_insert_with(|| ConsensusResult::new(vote.proposal_id, ConsensusStatus::Pending));
        let counted = result.try_add_vote(vote)?;
        if !counted || result.status != ConsensusStatus::Pending {
            return Ok(());
        }
        let rejected = match members {
            Some(n) => result.cannot_reach(quorum, n),
            None => result.is_rejected(quorum),
        };
        if result.is_accepted(quorum) {
            result.status = ConsensusStatus::Accepted;
            result.decided_at = decided_at;
        } else if rejected {
            result.status = ConsensusStatus::Rejected;
            result.decided_at = decided_at;
        }
        Ok(())
    }

    /// Get the consensus result for a proposal
    pub fn get_consensus_result(&self, proposal_id: &uuid::Uuid) -> Option<&ConsensusResult> {
        self.consensus_results.get(proposal_id)
    }

    /// Check if consensus has been reached for a proposal
    pub fn has_consensus(&self, proposal_id: &uuid::Uuid) -> bool {
        self.consensus_results
            .get(proposal_id)
            .map(|r| {
                matches!(
                    r.status,
                    ConsensusStatus::Accepted | ConsensusStatus::Rejected
                )
            })
            .unwrap_or(false)
    }

    /// Get all active proposals
    pub fn get_active_proposals(&self) -> Vec<&RecordProposal> {
        self.active_proposals.values().collect()
    }

    /// Get a specific proposal
    pub fn get_proposal(&self, proposal_id: &uuid::Uuid) -> Option<&RecordProposal> {
        self.active_proposals.get(proposal_id)
    }

    /// Remove a proposal after consensus is reached
    pub fn complete_proposal(&mut self, proposal_id: &uuid::Uuid) -> Option<RecordProposal> {
        self.active_proposals.remove(proposal_id)
    }

    /// Mark proposals as timed out
    pub fn check_timeouts(&mut self) -> Vec<uuid::Uuid> {
        let now = self.clock.now();
        self.check_timeouts_at(now)
    }

    /// Marks undecided proposals older than the timeout at `now` as timed
    /// out (also those that have no vote yet).
    pub fn check_timeouts_at(&mut self, now: DateTime<Utc>) -> Vec<uuid::Uuid> {
        let timeout_ms = i64::try_from(self.config.timeout_ms).unwrap_or(i64::MAX);
        let timeout_duration = crate::timespan::milliseconds(timeout_ms);
        let mut timed_out = Vec::new();

        for (proposal_id, proposal) in &self.active_proposals {
            if now.signed_duration_since(proposal.timestamp) > timeout_duration {
                let result = self
                    .consensus_results
                    .entry(*proposal_id)
                    .or_insert_with(|| {
                        ConsensusResult::new(*proposal_id, ConsensusStatus::Pending)
                    });
                if result.status == ConsensusStatus::Pending {
                    result.status = ConsensusStatus::Timeout;
                    result.decided_at = now;
                    timed_out.push(*proposal_id);
                }
            }
        }

        timed_out
    }

    /// Calculate the minimum quorum size based on node count
    pub fn calculate_quorum(total_nodes: usize) -> usize {
        (total_nodes / 2) + 1
    }

    /// Check if we have enough nodes for consensus
    pub fn has_sufficient_nodes(&self, available_nodes: usize) -> bool {
        available_nodes >= self.config.quorum_size
    }

    /// Get consensus statistics
    pub fn get_stats(&self) -> ConsensusStats {
        // Each proposal once, whether it is still active, has a result, or
        // both (0.1.6 added the two counts).
        let total_proposals = self
            .active_proposals
            .keys()
            .chain(self.consensus_results.keys())
            .collect::<std::collections::HashSet<_>>()
            .len();
        let accepted = self
            .consensus_results
            .values()
            .filter(|r| r.status == ConsensusStatus::Accepted)
            .count();
        let rejected = self
            .consensus_results
            .values()
            .filter(|r| r.status == ConsensusStatus::Rejected)
            .count();
        let pending = self
            .consensus_results
            .values()
            .filter(|r| r.status == ConsensusStatus::Pending)
            .count();
        let timed_out = self
            .consensus_results
            .values()
            .filter(|r| r.status == ConsensusStatus::Timeout)
            .count();

        ConsensusStats {
            total_proposals,
            accepted,
            rejected,
            pending,
            timed_out,
        }
    }
}

/// Statistics about consensus operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsensusStats {
    pub total_proposals: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub pending: usize,
    pub timed_out: usize,
}

#[cfg(test)]
#[path = "consensus_tests.rs"]
mod tests;
