//! Signed votes.

use super::{Vote, VoteChoice};
use crate::DiffResult;
use crate::blockchain::Address;
use crate::blockchain::authorization::Authorization;
use crate::crypto_contexts::CONSENSUS_VOTE;
use legalis_crypto::sign::{PublicKeyId, SigningKey};
use serde::{Deserialize, Serialize};

/// A vote signed by its validator for one engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedVote {
    engine: String,
    vote: Vote,
    authorization: Authorization,
}

/// What is signed: the engine, the validator, the proposal and the choice.
fn payload<'a>(engine: &'a str, vote: &'a Vote) -> [&'a str; 4] {
    let choice = match vote.choice {
        VoteChoice::Approve => "approve",
        VoteChoice::Reject => "reject",
    };
    [engine, &vote.validator_id, &vote.proposal_hash, choice]
}

impl SignedVote {
    /// Signs a vote for the engine of that name
    /// ([`ConsensusEngine::id`](super::ConsensusEngine::id)).
    ///
    /// # Errors
    ///
    /// When signing fails.
    pub fn sign(
        engine: &str,
        validator_id: &str,
        proposal_hash: &str,
        choice: VoteChoice,
        key: &SigningKey,
    ) -> DiffResult<Self> {
        let vote = Vote::new(validator_id, proposal_hash, choice);
        let authorization = Authorization::sign(CONSENSUS_VOTE, &payload(engine, &vote), key)?;
        Ok(Self {
            engine: engine.to_string(),
            vote,
            authorization,
        })
    }

    /// Checks that the holder of the key with this address signed exactly this
    /// vote, and returns the key. Which key a validator has is what the caller
    /// has to know.
    ///
    /// # Errors
    ///
    /// As [`Authorization::verify`].
    pub fn verify(&self, key_address: &Address) -> DiffResult<PublicKeyId> {
        self.authorization.verify(
            CONSENSUS_VOTE,
            &payload(&self.engine, &self.vote),
            key_address,
        )
    }

    /// The engine it is for.
    #[must_use]
    pub fn engine(&self) -> &str {
        &self.engine
    }

    /// The vote.
    #[must_use]
    pub fn vote(&self) -> &Vote {
        &self.vote
    }
}

/// Two votes of one validator on one proposal with different choices. Whoever
/// knows the key of the validator can check both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Equivocation {
    first: SignedVote,
    second: SignedVote,
}

impl Equivocation {
    pub(super) fn new(first: SignedVote, second: SignedVote) -> Self {
        Self { first, second }
    }

    /// The vote that was counted.
    #[must_use]
    pub fn first(&self) -> &SignedVote {
        &self.first
    }

    /// The vote that contradicts it.
    #[must_use]
    pub fn second(&self) -> &SignedVote {
        &self.second
    }

    /// Whether this proves that the holder of the key with this address
    /// signed two different choices on one proposal of one engine.
    #[must_use]
    pub fn is_proof_against(&self, key_address: &Address) -> bool {
        let (one, other) = (&self.first, &self.second);
        one.engine == other.engine
            && one.vote.validator_id == other.vote.validator_id
            && one.vote.proposal_hash == other.vote.proposal_hash
            && one.vote.choice != other.vote.choice
            && one.verify(key_address).is_ok()
            && other.verify(key_address).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ConsensusEngine, ConsensusOutcome, ConsensusStatus, Validator};
    use super::*;
    use crate::DiffError;
    use crate::blockchain::authorization::address_of;

    const ENGINE: &str = "engine";

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_ed25519_seed(&[seed; 32]).expect("key")
    }

    /// Validators v1 to v4 with the stakes 30, 30, 30 and 10; the key of vN is
    /// `key(N)`.
    fn engine() -> ConsensusEngine {
        let stakes = [30, 30, 30, 10];
        let validators = (1..)
            .zip(stakes)
            .map(|(n, stake)| Validator::voter(format!("v{n}"), stake))
            .collect();
        let mut engine = ConsensusEngine::with_id(ENGINE, validators).expect("ids");
        for n in 1..=4 {
            engine
                .register_key(&format!("v{n}"), key(n).public_key())
                .expect("registered");
        }
        engine
    }

    fn vote(n: u8, proposal: &str, choice: VoteChoice) -> SignedVote {
        SignedVote::sign(ENGINE, &format!("v{n}"), proposal, choice, &key(n)).expect("signed")
    }

    #[test]
    fn signed_votes_commit_and_reject() {
        let mut engine = engine();
        for n in 1..=2 {
            engine
                .submit_vote(vote(n, "a", VoteChoice::Approve))
                .expect("counted");
            engine
                .submit_vote(vote(n, "b", VoteChoice::Reject))
                .expect("counted");
        }
        // 60 of 100 with a quorum of 67.
        assert_eq!(engine.tally("a").status, ConsensusStatus::Pending);
        // At most 40 can still approve.
        assert_eq!(engine.tally("b").status, ConsensusStatus::Rejected);
        engine
            .submit_vote(vote(3, "a", VoteChoice::Approve))
            .expect("counted");
        let outcome = engine.outcome("a");
        assert_eq!(outcome.status, ConsensusStatus::Committed);
        assert_eq!((outcome.approve_weight, outcome.voters), (90, 3));
        let json = serde_json::to_string(&outcome).expect("json");
        assert_eq!(
            serde_json::from_str::<ConsensusOutcome>(&json).expect("read"),
            outcome
        );
    }

    #[test]
    fn a_forged_vote_does_not_count() {
        let mut engine = engine();
        // v4 has a key, but not the one of v1.
        let forged =
            SignedVote::sign(ENGINE, "v1", "a", VoteChoice::Approve, &key(4)).expect("signed");
        assert!(matches!(
            engine.submit_vote(forged),
            Err(DiffError::AccessDenied(_))
        ));
        // A real vote with something exchanged.
        let real = vote(1, "a", VoteChoice::Reject);
        let changes: [fn(&mut SignedVote); 3] = [
            |vote| vote.vote.choice = VoteChoice::Approve,
            |vote| vote.vote.proposal_hash = "b".to_string(),
            |vote| vote.vote.validator_id = "v2".to_string(),
        ];
        for change in changes {
            let mut vote = real.clone();
            change(&mut vote);
            assert!(engine.submit_vote(vote).is_err());
        }
        let elsewhere =
            SignedVote::sign("other", "v1", "a", VoteChoice::Approve, &key(1)).expect("signed");
        assert!(engine.submit_vote(elsewhere.clone()).is_err());
        let mut renamed = elsewhere;
        renamed.engine = ENGINE.to_string();
        assert!(engine.submit_vote(renamed).is_err());
        for proposal in ["a", "b"] {
            assert_eq!(engine.outcome(proposal).voters, 0);
        }
        engine.submit_vote(real).expect("counted");
    }

    #[test]
    fn who_may_vote() {
        let owner = key(9);
        let address = address_of(owner.public_key()).to_string();
        let validators = vec![
            Validator::voter(&address, 1),
            Validator::voter("poor", 0),
            Validator::voter("no key", 1),
        ];
        let mut engine = ConsensusEngine::with_id(ENGINE, validators).expect("ids");
        engine
            .register_key("poor", key(8).public_key())
            .expect("registered");
        let vote = |id: &str, key: &SigningKey| {
            SignedVote::sign(ENGINE, id, "a", VoteChoice::Approve, key).expect("signed")
        };
        engine
            .submit_vote(vote(&address, &owner))
            .expect("its id is its address");
        assert!(engine.submit_vote(vote("poor", &key(8))).is_err());
        assert!(engine.submit_vote(vote("no key", &key(7))).is_err());
        assert!(engine.submit_vote(vote("mallory", &key(7))).is_err());
        // One key is one validator, and a validator has one key.
        assert!(engine.register_key("no key", owner.public_key()).is_err());
        assert!(engine.register_key("poor", key(7).public_key()).is_err());
        assert!(engine.register_key("mallory", key(7).public_key()).is_err());
        let twice = vec![Validator::voter("v", 1), Validator::voter("v", 2)];
        assert!(ConsensusEngine::with_id(ENGINE, twice).is_err());
    }

    #[test]
    fn both_choices_are_a_proof() {
        let mut engine = engine();
        for _ in 0..2 {
            engine
                .submit_vote(vote(1, "a", VoteChoice::Approve))
                .expect("counted once");
        }
        for _ in 0..2 {
            assert!(
                engine
                    .submit_vote(vote(1, "a", VoteChoice::Reject))
                    .is_err()
            );
        }
        assert_eq!(engine.tally("a").approve_weight, 30);
        let [proof] = engine.equivocations() else {
            panic!("one proof expected");
        };
        let address = address_of(key(1).public_key());
        assert!(proof.is_proof_against(&address));
        assert!(!proof.is_proof_against(&address_of(key(2).public_key())));
        let no_proof = Equivocation::new(proof.first.clone(), proof.first.clone());
        assert!(!no_proof.is_proof_against(&address));
    }

    #[test]
    fn the_signed_bytes_are_frozen() {
        let vote = Vote::new("v1", "hash", VoteChoice::Approve);
        assert_eq!(
            legalis_crypto::canonical::to_canonical_bytes(&payload("e", &vote)).expect("json"),
            br#"["e","v1","hash","approve"]"#
        );
    }
}
