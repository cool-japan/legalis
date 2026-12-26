//! Who may spend, move or approve, and where a diff was computed. The six
//! tests that use the entry points of 0.1.6 failed on its code.
//!
//! `tests/data/v016/{token_transaction,legal_workflow}.json` were written by
//! the 0.1.6 code of `blockchain::token` and `blockchain::contract` (the
//! files were unchanged when the data was made): a transfer of 300 with a fee
//! of 10 by the holder of the secret `alice-secret-key`, and a workflow that
//! requires three approvals after `approve()` was called twice.
#![allow(deprecated)]

use legalis_core::{Effect, EffectType, Statute};
use legalis_crypto::sign::SigningKey;
use legalis_diff::blockchain::authorization::address_of;
use legalis_diff::blockchain::{
    Address, DiffRecord, LegalWorkflow, NftOperation, NftProof, NftRegistry, ReviewWorkflow,
    SignedTransaction, SignedVote, TokenLedger, TokenOperation, VoteChoice, WorkflowState,
};
use legalis_diff::gpu::{GpuConfig, GpuDiffEngine};
use legalis_diff::{DiffError, StatuteDiff, diff};
use proptest::prelude::*;
use std::sync::LazyLock;

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

fn change(id: &str) -> StatuteDiff {
    diff(&statute(id, "Old"), &statute(id, "New")).expect("same id")
}

fn key() -> SigningKey {
    SigningKey::generate(Default::default()).expect("randomness")
}

#[test]
fn a_public_key_does_not_spend() {
    let owner = key();
    let address = address_of(owner.public_key());
    let mut ledger = TokenLedger::new();
    ledger.mint(&address, 100).expect("minted");
    let public = owner.public_key().to_bytes();
    let thief = Address::from_label("thief");
    assert!(ledger.transfer(&public, &thief, 100, 0, 0).is_err());
    assert!(ledger.burn(&public, 100).is_err());
    assert_eq!(ledger.balance(&address), 100);
}

#[test]
fn an_address_alone_does_not_move_an_nft() {
    let (alice, mallory) = (Address::from_key(b"alice"), Address::from_label("mallory"));
    let mut registry = NftRegistry::new();
    let token = registry.mint(&change("law"), &alice).expect("minted");
    // Mallory read the owner from the registry.
    let owner = registry.owner_of(&token).expect("known");
    assert!(registry.transfer(&token, &owner, &mallory).is_err());
    assert!(registry.burn(&token, &owner).is_err());
    assert_eq!(registry.owner_of(&token), Some(alice));
}

#[test]
fn one_party_does_not_approve_twice() {
    let mut workflow = LegalWorkflow::new();
    workflow.set_required(2);
    workflow.submit_for_review().expect("proposed");
    let _ = workflow.approve();
    let _ = workflow.approve();
    assert_ne!(workflow.state, WorkflowState::Approved);
    assert!(workflow.enact().is_err());
}

#[test]
fn no_gpu_is_invented() {
    let mut engine = GpuDiffEngine::new(GpuConfig {
        min_size_for_gpu: 0,
        ..Default::default()
    });
    engine
        .compute_diff(&statute("a", "Old"), &statute("a", "New"))
        .expect("computed");
    assert_eq!(engine.get_stats().gpu_diffs, 0);
    assert_eq!(engine.get_stats().cpu_diffs, 1);
    assert!(engine.list_devices().is_empty());
    assert!(!engine.is_gpu_available());
}

#[test]
fn a_batch_with_a_wrong_pair_is_an_error() {
    let mut engine = GpuDiffEngine::new(GpuConfig::default());
    let pairs = [
        (statute("a", "Old"), statute("a", "New")),
        (statute("b", "Old"), statute("c", "New")),
    ];
    assert!(matches!(
        engine.batch_compute(&pairs),
        Err(DiffError::IdMismatch(old, new)) if old == "b" && new == "c"
    ));
}

#[test]
fn a_batch_size_of_zero_does_not_panic() {
    let mut engine = GpuDiffEngine::new(GpuConfig {
        batch_size: 0,
        ..Default::default()
    });
    let pairs = [(statute("a", "Old"), statute("a", "New"))];
    assert_eq!(engine.batch_compute(&pairs).expect("computed").len(), 1);
}

/// A signed transfer of tokens, the proof of a moved NFT, a review with one of
/// two approvals, and a signed vote.
struct Stored {
    transaction: SignedTransaction,
    proof: NftProof,
    review: ReviewWorkflow,
    vote: SignedVote,
}

static STORED: LazyLock<Stored> = LazyLock::new(|| {
    // Classical keys keep the texts short, so that more changes hit the rest.
    let key = SigningKey::from_ed25519_seed(&[7; 32]).expect("key");
    let owner = address_of(key.public_key());
    let bob = Address::from_label("bob");
    let operation = TokenOperation::Transfer {
        to: bob.clone(),
        amount: 300,
        fee: 10,
    };
    let mut registry = NftRegistry::with_id("registry");
    let token = registry.mint(&change("law"), &owner).expect("minted");
    let request = registry
        .prepare(&token, NftOperation::Transfer { to: bob.clone() })
        .expect("request");
    registry
        .submit(&request.sign(&key).expect("signed"))
        .expect("moved");
    let record = DiffRecord::from_diff(&change("law"), "alice").expect("record");
    let mut review =
        ReviewWorkflow::open("review", &record, [owner, bob], 2).expect("two approvers");
    review.submit_for_review().expect("submitted");
    let approval = review.request().sign(&key).expect("signed");
    review.approve(&approval).expect("approved");
    Stored {
        transaction: SignedTransaction::sign("ledger", 0, operation, &key).expect("signed"),
        proof: registry.proof(&token).expect("proof"),
        review,
        vote: SignedVote::sign("engine", "alice", "hash", VoteChoice::Approve, &key)
            .expect("signed"),
    }
});

fn changed<T: serde::Serialize + serde::de::DeserializeOwned>(
    value: &T,
    at: usize,
    byte: u8,
    cut: bool,
) -> Option<T> {
    let mut bytes = serde_json::to_vec(value).expect("json");
    let at = at % bytes.len();
    if cut {
        bytes.remove(at);
    } else {
        bytes[at] = byte;
    }
    serde_json::from_slice(&bytes).ok()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// Whatever is changed in a stored object, reading and checking it does not
    /// panic, and what is still accepted says what was signed.
    #[test]
    fn a_changed_object_is_refused(at in any::<usize>(), byte in 0x20u8..0x7f, cut: bool) {
        let stored = &*STORED;
        if let Some(read) = changed(&stored.transaction, at, byte, cut)
            && read.verify().is_ok()
        {
            prop_assert_eq!(read.ledger(), stored.transaction.ledger());
            prop_assert_eq!(read.from(), stored.transaction.from());
            prop_assert_eq!(read.nonce(), stored.transaction.nonce());
            prop_assert_eq!(read.operation(), stored.transaction.operation());
        }
        if let Some(read) = changed(&stored.proof, at, byte, cut)
            && read.verify("registry").is_ok()
        {
            prop_assert_eq!(&read.token.owner, &stored.proof.token.owner);
            prop_assert_eq!(&read.token.provenance, &stored.proof.token.provenance);
            prop_assert_eq!(&read.token.metadata.diff_hash, &stored.proof.token.metadata.diff_hash);
        }
        if let Some(read) = changed(&stored.review, at, byte, cut) {
            prop_assert_eq!(read.request(), stored.review.request());
            prop_assert!(read.approved_by().eq(stored.review.approved_by()));
        }
        let voter = stored.transaction.from();
        prop_assert!(stored.vote.verify(voter).is_ok());
        if let Some(read) = changed(&stored.vote, at, byte, cut)
            && read.verify(voter).is_ok()
        {
            prop_assert_eq!(read.engine(), stored.vote.engine());
            prop_assert_eq!(read.vote(), stored.vote.vote());
        }
    }
}
