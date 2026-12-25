use super::*;
use crate::chain::tests::sample;
use chrono::TimeZone;
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
use std::sync::Arc;

fn create_test_record() -> AuditRecord {
    sample(1)
}

fn key(seed: u8) -> SigningKey {
    SigningKey::generate_with(
        SignatureAlgorithm::default(),
        &mut DeterministicRng::from_seed([seed; 32]),
    )
    .unwrap()
}

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0).unwrap()
}

/// Three members n1..n3 with keys; the manager of n1 with quorum 2.
fn members() -> (Vec<(NodeId, SigningKey)>, ConsensusManager) {
    let nodes: Vec<(NodeId, SigningKey)> = (1..=3)
        .map(|i| (NodeId::new(format!("n{i}")), key(i)))
        .collect();
    let config = ConsensusConfig {
        quorum_size: 2,
        ..Default::default()
    };
    let manager = ConsensusManager::with_members(
        nodes[0].0.clone(),
        config,
        nodes
            .iter()
            .map(|(id, k)| (id.clone(), k.public_key().clone())),
    )
    .unwrap()
    .with_clock(Arc::new(legalis_core::clock::FixedClock::new(t0())));
    (nodes, manager)
}

#[test]
fn test_consensus_config_default() {
    let config = ConsensusConfig::default();
    assert_eq!(config.algorithm, ConsensusAlgorithm::Majority);
    assert_eq!(config.quorum_size, 3);
    assert_eq!(config.timeout_ms, 5000);
    assert_eq!(config.max_retries, 3);
}

#[test]
fn test_record_proposal() {
    let record = create_test_record();
    let proposer = NodeId::new("node-1");
    let proposal = RecordProposal::new_at(record.clone(), proposer.clone(), t0());
    assert_eq!(proposal.record.id, record.id);
    assert_eq!(proposal.proposer, proposer);
    assert_eq!(proposal.timestamp, t0());
}

#[test]
fn test_vote_with_reason() {
    let vote = VoteCast::new(NodeId::new("node-1"), uuid::Uuid::new_v4(), Vote::Reject)
        .with_reason("Invalid record".to_string());
    assert_eq!(vote.reason, Some("Invalid record".to_string()));
}

#[test]
fn a_voter_counts_once_and_cannot_change_its_vote() {
    let proposal_id = uuid::Uuid::new_v4();
    let mut result = ConsensusResult::new(proposal_id, ConsensusStatus::Pending);
    let n1 = NodeId::new("node-1");
    result.add_vote(VoteCast::new(n1.clone(), proposal_id, Vote::Accept));
    result.add_vote(VoteCast::new(n1.clone(), proposal_id, Vote::Accept));
    result.add_vote(VoteCast::new(n1.clone(), proposal_id, Vote::Accept));
    // 0.1.6 counted three accept votes here.
    assert_eq!(result.accept_votes, 1);
    assert!(!result.has_quorum(2));
    assert!(
        result
            .try_add_vote(VoteCast::new(n1, proposal_id, Vote::Reject))
            .is_err()
    );
    assert!(
        result
            .try_add_vote(VoteCast::new(
                NodeId::new("node-2"),
                uuid::Uuid::new_v4(),
                Vote::Accept
            ))
            .is_err()
    );
    result.add_vote(VoteCast::new(
        NodeId::new("node-2"),
        proposal_id,
        Vote::Reject,
    ));
    assert_eq!(result.total_votes(), 2);
    // 0.1.6 panicked here (2 - 3 underflow).
    assert!(!result.is_rejected(3));
}

#[test]
fn signed_votes_of_members_decide() {
    let (nodes, mut manager) = members();
    let proposal = manager.propose_record_at(create_test_record(), t0());
    let id = proposal.proposal_id;
    manager.cast_vote(id, Vote::Accept).unwrap();
    assert!(!manager.has_consensus(&id));

    let vote = VoteCast::new(nodes[1].0.clone(), id, Vote::Accept);
    let signed = SignedVote::sign(vote, &proposal.record.record_hash, &nodes[1].1).unwrap();
    manager.record_signed_vote(&signed).unwrap();
    let result = manager.get_consensus_result(&id).unwrap();
    assert_eq!(result.status, ConsensusStatus::Accepted);
    assert_eq!(result.accept_votes, 2);
    // The decision time is the manager's clock, not a voter's claim.
    assert_eq!(result.decided_at, t0());

    // The same signed vote again changes nothing.
    manager.record_signed_vote(&signed).unwrap();
    assert_eq!(manager.get_consensus_result(&id).unwrap().accept_votes, 2);
}

#[test]
fn forged_and_misdirected_votes_are_refused() {
    let (nodes, mut manager) = members();
    let proposal = manager.propose_record_at(create_test_record(), t0());
    let id = proposal.proposal_id;
    let hash = proposal.record.record_hash.clone();

    // 0.1.6 counted an unsigned vote of any claimed name.
    assert!(
        manager
            .record_vote(VoteCast::new(nodes[1].0.clone(), id, Vote::Accept))
            .is_err()
    );
    // n3 signs a vote claiming to be n2.
    let forged = SignedVote::sign(
        VoteCast::new(nodes[1].0.clone(), id, Vote::Accept),
        &hash,
        &nodes[2].1,
    )
    .unwrap();
    assert!(manager.record_signed_vote(&forged).is_err());
    // A vote about another record under the same proposal id.
    let other = SignedVote::sign(
        VoteCast::new(nodes[1].0.clone(), id, Vote::Accept),
        &sample(2).record_hash,
        &nodes[1].1,
    )
    .unwrap();
    assert!(manager.record_signed_vote(&other).is_err());
    // A non-member.
    let outsider = key(9);
    let stranger = SignedVote::sign(
        VoteCast::new(NodeId::new("n9"), id, Vote::Accept),
        &hash,
        &outsider,
    )
    .unwrap();
    assert!(manager.record_signed_vote(&stranger).is_err());
    // Equivocation: n2 accepts, then rejects.
    let accept = SignedVote::sign(
        VoteCast::new(nodes[1].0.clone(), id, Vote::Reject),
        &hash,
        &nodes[1].1,
    )
    .unwrap();
    manager.record_signed_vote(&accept).unwrap();
    let flip = SignedVote::sign(
        VoteCast::new(nodes[1].0.clone(), id, Vote::Accept),
        &hash,
        &nodes[1].1,
    )
    .unwrap();
    assert!(manager.record_signed_vote(&flip).is_err());
    let result = manager.get_consensus_result(&id).unwrap();
    assert_eq!(result.accept_votes, 0);
    assert_eq!(result.reject_votes, 1);
}

#[test]
fn rejection_is_decided_when_acceptance_cannot_reach_the_quorum() {
    let (nodes, mut manager) = members();
    let proposal = manager.propose_record_at(create_test_record(), t0());
    let id = proposal.proposal_id;
    let hash = proposal.record.record_hash.clone();
    manager.cast_vote(id, Vote::Reject).unwrap();
    assert_eq!(
        manager.get_consensus_result(&id).unwrap().status,
        ConsensusStatus::Pending
    );
    let v = SignedVote::sign(
        VoteCast::new(nodes[1].0.clone(), id, Vote::Abstain),
        &hash,
        &nodes[1].1,
    )
    .unwrap();
    manager.record_signed_vote(&v).unwrap();
    // One member left: at most one accept, below the quorum of 2.
    assert_eq!(
        manager.get_consensus_result(&id).unwrap().status,
        ConsensusStatus::Rejected
    );
    // A late accept does not flip the decision.
    let late = SignedVote::sign(
        VoteCast::new(nodes[2].0.clone(), id, Vote::Accept),
        &hash,
        &nodes[2].1,
    )
    .unwrap();
    manager.record_signed_vote(&late).unwrap();
    assert_eq!(
        manager.get_consensus_result(&id).unwrap().status,
        ConsensusStatus::Rejected
    );
}

#[test]
fn memberships_need_a_strict_majority_quorum() {
    let nodes: Vec<(NodeId, PublicKey)> = (1..=4)
        .map(|i| (NodeId::new(format!("n{i}")), key(i).public_key().clone()))
        .collect();
    let config = |q| ConsensusConfig {
        quorum_size: q,
        ..Default::default()
    };
    assert!(ConsensusManager::with_members(nodes[0].0.clone(), config(2), nodes.clone()).is_err());
    assert!(ConsensusManager::with_members(nodes[0].0.clone(), config(5), nodes.clone()).is_err());
    assert!(ConsensusManager::with_members(nodes[0].0.clone(), config(3), nodes.clone()).is_ok());
    assert!(ConsensusManager::with_members(NodeId::new("x"), config(3), nodes.clone()).is_err());
    let mut twice = nodes.clone();
    twice.push(nodes[0].clone());
    assert!(ConsensusManager::with_members(nodes[0].0.clone(), config(3), twice).is_err());
}

#[test]
fn other_algorithms_are_not_run_by_the_manager() {
    for (algorithm, not_implemented) in [
        (ConsensusAlgorithm::Raft, false),
        (ConsensusAlgorithm::Paxos, true),
        (ConsensusAlgorithm::Pbft, true),
    ] {
        let config = ConsensusConfig {
            algorithm,
            quorum_size: 1,
            ..Default::default()
        };
        let mut manager = ConsensusManager::new(NodeId::new("n1"), config);
        let proposal = manager.propose_record(create_test_record());
        let err = manager
            .cast_vote(proposal.proposal_id, Vote::Accept)
            .unwrap_err();
        assert_eq!(
            err.is_not_implemented(),
            not_implemented,
            "{algorithm:?}: {err}"
        );
        assert!(
            manager
                .get_consensus_result(&proposal.proposal_id)
                .is_none()
        );
    }
}

#[test]
fn local_votes_and_opted_in_claims() {
    let config = ConsensusConfig {
        quorum_size: 2,
        ..Default::default()
    };
    let mut manager =
        ConsensusManager::insecure_trust_claimed_voter_names(NodeId::new("node-1"), config);
    let proposal = manager.propose_record(create_test_record());
    manager
        .cast_vote(proposal.proposal_id, Vote::Accept)
        .unwrap();
    manager
        .record_vote(VoteCast::new(
            NodeId::new("node-2"),
            proposal.proposal_id,
            Vote::Accept,
        ))
        .unwrap();
    assert!(manager.has_consensus(&proposal.proposal_id));
    let stats = manager.get_stats();
    // One proposal (0.1.6 counted it twice: active and with a result).
    assert_eq!(stats.total_proposals, 1);
    assert_eq!(stats.accepted, 1);

    let mut local = ConsensusManager::new(NodeId::new("node-1"), ConsensusConfig::default());
    let p = local.propose_record(create_test_record());
    local.cast_vote(p.proposal_id, Vote::Accept).unwrap();
    assert!(
        local
            .record_signed_vote(
                &SignedVote::sign(
                    VoteCast::new(NodeId::new("node-2"), p.proposal_id, Vote::Accept),
                    &p.record.record_hash,
                    &key(2)
                )
                .unwrap()
            )
            .is_err()
    );
}

#[test]
fn proposals_of_other_nodes_are_checked_and_time_out() {
    let (nodes, mut manager) = members();
    let mut record = create_test_record();
    let remote = RecordProposal::new_at(record.clone(), nodes[1].0.clone(), t0());
    manager.register_proposal(remote.clone()).unwrap();
    let mut swapped = remote.clone();
    swapped.record = sample(2);
    assert!(manager.register_proposal(swapped).is_err());
    record.statute_id = "edited".into();
    let edited = RecordProposal::new_at(record, nodes[1].0.clone(), t0());
    assert!(manager.register_proposal(edited).is_err());

    assert!(
        manager
            .check_timeouts_at(t0() + chrono::Duration::seconds(1))
            .is_empty()
    );
    let timed_out = manager.check_timeouts_at(t0() + chrono::Duration::seconds(6));
    assert_eq!(timed_out, vec![remote.proposal_id]);
    assert_eq!(
        manager
            .get_consensus_result(&remote.proposal_id)
            .unwrap()
            .status,
        ConsensusStatus::Timeout
    );
}

#[test]
fn test_calculate_quorum() {
    assert_eq!(ConsensusManager::calculate_quorum(3), 2);
    assert_eq!(ConsensusManager::calculate_quorum(5), 3);
    assert_eq!(ConsensusManager::calculate_quorum(7), 4);
}

#[test]
fn test_complete_proposal() {
    let mut manager = ConsensusManager::new(NodeId::new("node-1"), ConsensusConfig::default());
    let proposal = manager.propose_record(create_test_record());
    let proposal_id = proposal.proposal_id;
    assert!(manager.get_proposal(&proposal_id).is_some());
    assert!(manager.complete_proposal(&proposal_id).is_some());
    assert!(manager.get_proposal(&proposal_id).is_none());
}
