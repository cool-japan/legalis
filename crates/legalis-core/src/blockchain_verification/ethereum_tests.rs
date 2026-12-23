//! Anchoring against legalis-net's in-process mock Ethereum node.

use super::*;
use crate::blockchain_verification::{BatchVerifier, OnChainVerifier};
use crate::{Effect, EffectType};
use legalis_net::test_util::ethereum::{EthFault, MockEthereumNode};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GOERLI: u64 = 5;

fn runtime() -> Result<tokio::runtime::Runtime, std::io::Error> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn key(byte: u8) -> Result<Secp256k1SigningKey, legalis_crypto::CryptoError> {
    Secp256k1SigningKey::from_bytes(&[byte; 32])
}

fn statute(id: &str) -> Statute {
    Statute::new(id, "Title", Effect::new(EffectType::Grant, "benefit"))
}

fn anchor(node: &MockEthereumNode) -> Result<EthereumAnchor, AnchorError> {
    Ok(EthereumAnchor::connect(
        BlockchainNetwork::EthereumGoerli,
        Some(&node.url()),
        &node.client_options(),
    )?
    .with_signer(key(42).map_err(|e| AnchorError::Rejected(e.to_string()))?))
}

fn clock() -> Arc<dyn crate::clock::Clock> {
    match crate::clock::FixedClock::from_unix_seconds(1_750_000_000) {
        Some(c) => Arc::new(c),
        None => Arc::new(crate::clock::SystemClock),
    }
}

fn proof_of(s: &Statute) -> Result<StatuteProof, VerificationError> {
    OnChainVerifier::new(BlockchainNetwork::EthereumGoerli)
        .with_clock(clock())
        .try_generate_proof(s)
}

#[test]
fn anchored_proof_verifies_on_chain() -> TestResult {
    let node = MockEthereumNode::start(GOERLI)?;
    node.auto_mine(true);
    let rt = runtime()?;
    let a = anchor(&node)?;
    let s = statute("s-1");
    let anchored = rt.block_on(a.anchor_proof(&proof_of(&s)?))?;
    assert!(anchored.has_tx_details());
    assert_eq!(node.mined_transactions().len(), 1);
    // The calldata on chain is the anchor of exactly this digest.
    let mined = &node.mined_transactions()[0];
    let digest = anchored.digest().ok_or("no digest")?;
    assert_eq!(
        legalis_net::ethereum::parse_anchor_calldata(mined.transaction().data_value())?,
        digest.as_bytes().to_vec()
    );

    let verified = rt.block_on(a.verify_proof_on_chain(&s, &anchored))?;
    assert_eq!(Some(verified.block_number), anchored.block_number);
    assert_eq!(Some(verified.tx_hash.clone()), anchored.tx_hash);
    assert_eq!(verified.sender, key(42)?.ethereum_address().to_string());
    Ok(())
}

// 0.1.6 believed any tx hash and block number a caller wrote into a proof.
#[test]
fn a_fabricated_transaction_is_rejected() -> TestResult {
    let node = MockEthereumNode::start(GOERLI)?;
    node.auto_mine(true);
    let rt = runtime()?;
    let a = anchor(&node)?;
    let s = statute("s-1");
    let claimed = proof_of(&s)?.with_tx_details(format!("0x{}", "ab".repeat(32)), 1);
    let err = rt.block_on(a.verify_proof_on_chain(&s, &claimed));
    assert!(matches!(err, Err(AnchorError::Rejected(_))), "{err:?}");
    let garbage = proof_of(&s)?.with_tx_details("0xabc123".into(), 1);
    assert!(matches!(
        rt.block_on(a.verify_proof_on_chain(&s, &garbage)),
        Err(AnchorError::Rejected(_))
    ));
    Ok(())
}

#[test]
fn another_statutes_anchor_does_not_count() -> TestResult {
    let node = MockEthereumNode::start(GOERLI)?;
    node.auto_mine(true);
    let rt = runtime()?;
    let a = anchor(&node)?;
    let anchored = rt.block_on(a.anchor_proof(&proof_of(&statute("s-1"))?))?;
    // Proof of s-2 claiming s-1's transaction.
    let s2 = statute("s-2");
    let tx = anchored.tx_hash.clone().ok_or("no tx")?;
    let block = anchored.block_number.ok_or("no block")?;
    let claim = proof_of(&s2)?.with_tx_details(tx, block);
    assert!(matches!(
        rt.block_on(a.verify_proof_on_chain(&s2, &claim)),
        Err(AnchorError::Rejected(_))
    ));
    // A tampered statute fails before the node is asked.
    let mut tampered = statute("s-1");
    tampered.effect.effect_type = EffectType::Revoke;
    assert!(matches!(
        rt.block_on(a.verify_proof_on_chain(&tampered, &anchored)),
        Err(AnchorError::Verification(_))
    ));
    Ok(())
}

#[test]
fn wrong_sender_and_wrong_block_are_rejected() -> TestResult {
    let node = MockEthereumNode::start(GOERLI)?;
    node.auto_mine(true);
    let rt = runtime()?;
    let s = statute("s-1");
    let anchored = rt.block_on(anchor(&node)?.anchor_proof(&proof_of(&s)?))?;

    let other = anchor(&node)?.expect_sender(key(7)?.ethereum_address());
    assert!(matches!(
        rt.block_on(other.verify_proof_on_chain(&s, &anchored)),
        Err(AnchorError::Rejected(_))
    ));

    let mut moved = anchored.clone();
    moved.block_number = moved.block_number.map(|b| b + 1);
    assert!(matches!(
        rt.block_on(anchor(&node)?.verify_proof_on_chain(&s, &moved)),
        Err(AnchorError::Rejected(_))
    ));

    // Too few confirmations: the anchor is in the head block.
    let strict = anchor(&node)?.min_confirmations(3);
    assert!(matches!(
        rt.block_on(strict.verify_proof_on_chain(&s, &anchored)),
        Err(AnchorError::Rejected(_))
    ));
    node.advance_blocks(2);
    assert!(
        rt.block_on(strict.verify_proof_on_chain(&s, &anchored))
            .is_ok()
    );
    Ok(())
}

#[test]
fn a_reverted_transaction_is_not_an_anchor() -> TestResult {
    let node = MockEthereumNode::start(GOERLI)?;
    node.auto_mine(true);
    node.set_fault(EthFault::RevertTransactions);
    let rt = runtime()?;
    let err = rt.block_on(anchor(&node)?.anchor_proof(&proof_of(&statute("s-1"))?));
    assert!(matches!(err, Err(AnchorError::Net(_))), "{err:?}");
    // The reverted transaction cannot be claimed either.
    node.clear_fault();
    let mined = node.mined_transactions();
    let tx = mined.first().ok_or("nothing mined")?;
    let s = statute("s-1");
    let claim = proof_of(&s)?.with_tx_details(tx.hash().to_string(), 1);
    assert!(matches!(
        rt.block_on(anchor(&node)?.verify_proof_on_chain(&s, &claim)),
        Err(AnchorError::Rejected(_))
    ));
    Ok(())
}

#[test]
fn a_node_on_another_chain_is_refused() -> TestResult {
    let node = MockEthereumNode::start(1)?;
    node.auto_mine(true);
    let rt = runtime()?;
    let err = rt.block_on(anchor(&node)?.anchor_proof(&proof_of(&statute("s-1"))?));
    assert!(
        matches!(
            err,
            Err(AnchorError::Verification(
                VerificationError::NetworkMismatch { .. }
            ))
        ),
        "{err:?}"
    );
    assert!(node.mined_transactions().is_empty());
    // A proof for another network is refused locally.
    let polygon = OnChainVerifier::new(BlockchainNetwork::Polygon)
        .with_clock(clock())
        .try_generate_proof(&statute("s"))?;
    let node5 = MockEthereumNode::start(GOERLI)?;
    assert!(matches!(
        rt.block_on(anchor(&node5)?.anchor_proof(&polygon)),
        Err(AnchorError::Verification(
            VerificationError::NetworkMismatch { .. }
        ))
    ));
    Ok(())
}

#[test]
fn missing_configuration_is_not_configured() -> TestResult {
    let node = MockEthereumNode::start(GOERLI)?;
    let err = EthereumAnchor::connect(
        BlockchainNetwork::EthereumGoerli,
        None,
        &node.client_options(),
    );
    assert!(matches!(
        err,
        Err(AnchorError::Backend(BackendError::NotConfigured { .. }))
    ));
    let rt = runtime()?;
    let unsigned = EthereumAnchor::connect(
        BlockchainNetwork::EthereumGoerli,
        Some(&node.url()),
        &node.client_options(),
    )?;
    let s = statute("s-1");
    assert!(matches!(
        rt.block_on(unsigned.anchor_proof(&proof_of(&s)?)),
        Err(AnchorError::Backend(BackendError::NotConfigured { .. }))
    ));
    // Verifying without a signer needs an expected sender.
    let claim = proof_of(&s)?.with_tx_details(format!("0x{}", "ab".repeat(32)), 1);
    assert!(matches!(
        rt.block_on(unsigned.verify_proof_on_chain(&s, &claim)),
        Err(AnchorError::Backend(BackendError::NotConfigured { .. }))
    ));
    assert!(node.mined_transactions().is_empty());
    Ok(())
}

#[test]
fn a_lost_send_reply_is_outcome_unknown() -> TestResult {
    let node = MockEthereumNode::start(GOERLI)?;
    node.auto_mine(true);
    let rt = runtime()?;
    let a = anchor(&node)?;
    // Every reply from here on is broken; the first call (eth_chainId)
    // fails as a plain node error, before anything is signed.
    node.set_fault(EthFault::MalformedReply);
    let err = rt.block_on(a.anchor_proof(&proof_of(&statute("s-1"))?));
    assert!(matches!(err, Err(AnchorError::Net(_))), "{err:?}");
    // The node takes the transaction but answers with another hash.
    node.set_fault(EthFault::WrongTransactionHash);
    let err = rt.block_on(a.anchor_proof(&proof_of(&statute("s-1"))?));
    match err {
        Err(AnchorError::OutcomeUnknown { tx_hash, .. }) => {
            node.clear_fault();
            // The caller can follow the hash: here it was mined.
            let hash: TxHash = tx_hash.parse()?;
            let receipt = rt.block_on(a.wait_for(hash))?;
            assert!(receipt.is_success());
        }
        other => return Err(format!("expected OutcomeUnknown, got {other:?}").into()),
    }
    Ok(())
}

#[test]
fn batch_root_anchors_and_verifies() -> TestResult {
    let node = MockEthereumNode::start(GOERLI)?;
    node.auto_mine(true);
    let rt = runtime()?;
    let a = anchor(&node)?;
    let mut b = BatchVerifier::new(BlockchainNetwork::EthereumGoerli).with_clock(clock());
    for i in 0..5 {
        b.add_statute(statute(&format!("b-{i}")));
    }
    let batch = b.try_generate_batch_proof()?;
    let receipt = rt.block_on(a.anchor_batch(&batch))?;
    let verified =
        rt.block_on(a.verify_batch_on_chain(&batch, &receipt.tx_hash, receipt.block_number))?;
    assert_eq!(verified.block_number, receipt.block_number);

    let mut forged = batch.clone();
    forged.merkle_root = format!("sha256:{}", "00".repeat(32));
    assert!(matches!(
        rt.block_on(a.verify_batch_on_chain(&forged, &receipt.tx_hash, receipt.block_number)),
        Err(AnchorError::Rejected(_))
    ));
    Ok(())
}
