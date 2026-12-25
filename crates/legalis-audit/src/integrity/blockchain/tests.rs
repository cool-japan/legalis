use super::batch::{
    ANCHOR_METHOD_KEY, ANCHOR_METHOD_NONE, INCLUSION_PROOF_KEY, anchor_leaf_hash, root_text,
};
use super::*;
use crate::AuditError;
use crate::chain::tests::sample;
use chrono::TimeZone;
use legalis_crypto::hash::Digest;
use legalis_crypto::merkle::MerkleTree;
use proptest::prelude::*;

fn records(n: usize) -> Vec<AuditRecord> {
    (0..n).map(sample).collect()
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0)
        .single()
        .unwrap_or_default()
}

fn prepared(n: usize) -> Vec<BlockchainAnchor> {
    SimpleBlockchainAnchorer::new(AnchorConfig::new(BlockchainNetwork::Bitcoin))
        .try_prepare_batch_at(&records(n), now())
        .expect("prepare")
}

fn hex(bytes: &[u8]) -> String {
    legalis_crypto::encoding::hex_encode(bytes)
}

// ---------------------------------------------------------------------------
// Structure (kept from 0.1.6)
// ---------------------------------------------------------------------------

#[test]
fn test_blockchain_anchor_creation() {
    let record = sample(1);
    let anchor = BlockchainAnchor::new(
        record.id,
        BlockchainNetwork::Bitcoin,
        "abc123".to_string(),
        record.record_hash.clone(),
    );
    assert_eq!(anchor.record_id, record.id);
    assert_eq!(anchor.network, BlockchainNetwork::Bitcoin);
    assert_eq!(anchor.transaction_hash, "abc123");
    assert_eq!(anchor.confirmations, 0);
}

#[test]
fn test_anchor_registry_and_network_anchors() {
    let record = sample(1);
    let mut registry = AnchorRegistry::new();
    for (network, tx) in [
        (BlockchainNetwork::Bitcoin, "tx1"),
        (BlockchainNetwork::Ethereum, "tx2"),
    ] {
        registry.add_anchor(BlockchainAnchor::new(
            record.id,
            network,
            tx.to_string(),
            record.record_hash.clone(),
        ));
    }
    assert_eq!(registry.anchor_count(), 2);
    assert_eq!(registry.get_anchors(record.id).len(), 2);
    assert_eq!(
        registry
            .get_network_anchors(BlockchainNetwork::Bitcoin)
            .len(),
        1
    );
}

#[test]
fn test_anchor_confirmations() {
    let record = sample(1);
    let anchor = BlockchainAnchor::new(
        record.id,
        BlockchainNetwork::Bitcoin,
        "tx1".to_string(),
        record.record_hash.clone(),
    )
    .with_confirmations(10);
    let mut registry = AnchorRegistry::new();
    registry.add_anchor(anchor.clone());
    #[allow(deprecated)]
    {
        assert!(!anchor.is_confirmed(6), "it names no block");
        let stated = anchor.with_block(1, "00".into());
        assert!(stated.is_confirmed(6));
        assert!(!stated.is_confirmed(11));
        registry.add_anchor(stated);
    }
    // What an anchor states is not what a verifier found.
    assert_eq!(registry.confirmed_anchor_count(6), 0);
}

#[test]
fn test_explorer_url_and_names() {
    let anchor = BlockchainAnchor::new(
        Uuid::from_u128(1),
        BlockchainNetwork::Bitcoin,
        "abc123".to_string(),
        "sha256:00".to_string(),
    );
    let url = anchor.explorer_url();
    assert!(url.contains("blockchain.info") && url.contains("abc123"));
    assert_eq!(BlockchainNetwork::Bitcoin.as_str(), "bitcoin");
    assert_eq!(BlockchainNetwork::Ethereum.as_str(), "ethereum");
    assert_eq!(BlockchainNetwork::Custom.as_str(), "custom");
}

// ---------------------------------------------------------------------------
// Merkle tree against independently computed values
// ---------------------------------------------------------------------------

/// Roots computed with python3 hashlib from RFC 6962 §2.1 over the leaf
/// data `domain || 0x00 || uuid(i) || "sha256:%064x" % i`, i = 1..=n.
#[test]
fn merkle_roots_match_rfc6962_computed_independently() {
    let expected = [
        (
            1,
            "55d612772f6cd34c860e95241548fcc5cee228e1614e37fcfc91dc32f635bb45",
        ),
        (
            2,
            "7fad771c2fe09772b521a5f465fcd9918374872926b13ee651806bb6ee21afe7",
        ),
        (
            3,
            "429be14db7ae28a723fce03eac8dafd10a89bf4756567f59957880cbe1f2720b",
        ),
        (
            5,
            "8ee47ce23058fa1d39b02dd678ee6276799a8fc5682f87f5fbecf52c65ea4683",
        ),
    ];
    for (n, root) in expected {
        let mut tree = MerkleTree::new();
        for i in 1..=n {
            tree.push_leaf_hash(Digest::from(anchor_leaf_hash(
                Uuid::from_u128(i),
                &format!("sha256:{i:064x}"),
            )));
        }
        assert_eq!(hex(tree.root().as_bytes()), root, "n = {n}");
    }
}

#[test]
fn batch_root_is_the_tree_over_the_records_and_every_proof_verifies() {
    for n in [1usize, 2, 3, 5, 8] {
        let recs = records(n);
        let batch = AnchorBatch::build(&recs).expect("build");
        let mut tree = MerkleTree::new();
        for r in &recs {
            tree.push_leaf_hash(Digest::from(anchor_leaf_hash(r.id, &r.record_hash)));
        }
        assert_eq!(batch.root(), *tree.root().as_bytes());
        let anchors = batch
            .unsubmitted_anchors(BlockchainNetwork::Bitcoin, now())
            .expect("anchors");
        for (anchor, record) in anchors.iter().zip(&recs) {
            assert_eq!(anchor.check_binding(record).expect("binding"), batch.root());
            assert_eq!(
                anchor.merkle_root.as_deref(),
                Some(root_text(&batch.root()).as_str())
            );
            assert_eq!(anchor.timestamp, now());
        }
    }
}

#[test]
fn batch_refuses_empty_duplicate_and_tampered_input() {
    assert!(AnchorBatch::build(&[]).is_err());
    let r = sample(1);
    assert!(AnchorBatch::build(&[r.clone(), r.clone()]).is_err());
    let mut tampered = sample(2);
    tampered.statute_id.push('x');
    assert!(matches!(
        AnchorBatch::build(&[tampered]),
        Err(AuditError::TamperDetected(_))
    ));
    let anchorer = SimpleBlockchainAnchorer::new(
        AnchorConfig::new(BlockchainNetwork::Bitcoin).with_batch_size(2),
    );
    assert!(anchorer.try_prepare_batch_at(&records(3), now()).is_err());
}

// ---------------------------------------------------------------------------
// The binding check refuses what 0.1.6 accepted
// ---------------------------------------------------------------------------

#[test]
#[allow(deprecated)]
fn simple_anchorer_no_longer_fabricates_a_confirmed_transaction() {
    let record = sample(1);
    let anchorer = SimpleBlockchainAnchorer::new(AnchorConfig::new(BlockchainNetwork::Bitcoin));
    let anchor = anchorer.anchor(&record);
    // 0.1.6: a polynomial "transaction hash" and min_confirmations (6).
    assert!(anchor.transaction_hash.is_empty());
    assert_eq!(anchor.confirmations, 0);
    assert!(!anchor.is_confirmed(1));
    assert_eq!(anchor.anchor_method(), Some(ANCHOR_METHOD_NONE));
    // The binding is real; the chain was never involved.
    assert!(anchor.verify(&record));
    let batch = anchorer.anchor_batch(&records(3));
    assert!(
        batch
            .iter()
            .all(|a| a.transaction_hash.is_empty() && a.confirmations == 0)
    );
    assert_eq!(batch[0].merkle_root, batch[2].merkle_root);
}

#[test]
#[allow(deprecated)]
fn v016_anchors_and_tampering_are_rejected() {
    let record = sample(1);
    // What 0.1.6 produced and accepted: record hash plus a made-up tx hash.
    let fake = BlockchainAnchor::new(
        record.id,
        BlockchainNetwork::Bitcoin,
        "1d0f5ea3c4f0a2b1".to_string(),
        record.record_hash.clone(),
    )
    .with_confirmations(6);
    assert!(!fake.verify(&record));
    assert!(fake.check_binding(&record).is_err());

    let anchors = prepared(4);
    let recs = records(4);
    // Another record.
    assert!(matches!(
        anchors[0].check_binding(&recs[1]),
        Err(AuditError::TamperDetected(_))
    ));
    // A changed record (hash no longer verifies).
    let mut changed = recs[0].clone();
    changed.statute_id = "other".into();
    assert!(anchors[0].check_binding(&changed).is_err());
    // A record re-hashed after the change: its hash differs from the anchor's.
    changed.relink(None);
    assert!(matches!(
        anchors[0].check_binding(&changed),
        Err(AuditError::TamperDetected(_))
    ));
    // Another root.
    let mut other_root = anchors[0].clone();
    other_root.merkle_root = Some(root_text(&[7; 32]));
    assert!(matches!(
        other_root.check_binding(&recs[0]),
        Err(AuditError::TamperDetected(_))
    ));
    // Another record's proof.
    let mut swapped = anchors[0].clone();
    swapped.metadata.insert(
        INCLUSION_PROOF_KEY.into(),
        anchors[1].metadata[INCLUSION_PROOF_KEY].clone(),
    );
    assert!(swapped.check_binding(&recs[0]).is_err());
    // No proof at all.
    let mut bare = anchors[0].clone();
    bare.metadata.remove(INCLUSION_PROOF_KEY);
    assert!(bare.check_binding(&recs[0]).is_err());

    let mut registry = AnchorRegistry::new();
    registry.add_anchor(anchors[0].clone());
    assert_eq!(registry.try_verify_record(&recs[0]).expect("bound"), 1);
    registry.add_anchor(fake);
    assert!(!registry.verify_record(&record));
    assert_eq!(registry.try_verify_record(&recs[3]).expect("none"), 0);
}

#[test]
fn verifier_refuses_unsubmitted_anchors() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let anchors = prepared(1);
    let result = rt.block_on(AnchorVerifier::new().verify(&anchors[0], &sample(0)));
    assert!(matches!(result, Err(AuditError::InvalidRecord(_))));
    let mut unknown = anchors[0].clone();
    unknown
        .metadata
        .insert(ANCHOR_METHOD_KEY.into(), "carrier-pigeon".into());
    assert!(
        rt.block_on(AnchorVerifier::new().verify(&unknown, &sample(0)))
            .is_err()
    );
}

/// Mutations of valid metadata text: replace, insert or delete one byte.
fn mutate(text: &str, position: usize, byte: u8, kind: u8) -> String {
    let mut bytes = text.as_bytes().to_vec();
    if bytes.is_empty() {
        return String::from_utf8_lossy(&[byte]).into_owned();
    }
    let at = position % bytes.len();
    match kind % 3 {
        0 => bytes[at] = byte,
        1 => bytes.insert(at, byte),
        _ => {
            bytes.remove(at);
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// The binding check never panics on mutated proofs and roots, and
    /// accepts only a proof and root that mean the same as the originals.
    #[test]
    fn mutated_anchor_metadata_never_panics_or_passes_falsely(
        position in 0usize..4096,
        byte in any::<u8>(),
        kind in any::<u8>(),
        target in 0u8..3,
    ) {
        let recs = records(5);
        let anchors = SimpleBlockchainAnchorer::new(AnchorConfig::new(BlockchainNetwork::Bitcoin))
            .try_prepare_batch_at(&recs, now())
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        let original = &anchors[2];
        let mut anchor = original.clone();
        match target {
            0 => {
                let text = mutate(&original.metadata[INCLUSION_PROOF_KEY], position, byte, kind);
                anchor.metadata.insert(INCLUSION_PROOF_KEY.into(), text);
            }
            1 => {
                let text = mutate(original.merkle_root.as_deref().unwrap_or_default(), position, byte, kind);
                anchor.merkle_root = Some(text);
            }
            _ => {
                let text = mutate(&original.metadata[super::batch::ANCHOR_FORMAT_KEY], position, byte, kind);
                anchor.metadata.insert(super::batch::ANCHOR_FORMAT_KEY.into(), text);
            }
        }
        if let Ok(root) = anchor.check_binding(&recs[2]) {
            prop_assert_eq!(Some(root), original.anchored_digest().ok());
            prop_assert_eq!(anchor.inclusion_proof().ok(), original.inclusion_proof().ok());
        }
    }
}

// ---------------------------------------------------------------------------
// OpenTimestamps against the mock calendar and Esplora (regtest)
// ---------------------------------------------------------------------------

#[cfg(feature = "opentimestamps")]
mod opentimestamps {
    use super::*;
    use legalis_core::clock::FixedClock;
    use legalis_net::http::{HttpClient, RetryPolicy};
    use legalis_net::opentimestamps::{
        BitcoinNetwork, CalendarAllowList, CalendarClient, HeaderSource, Verifier,
    };
    use legalis_net::test_util::opentimestamps::{MockCalendar, MockEsplora};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn anchorer(calendar: &MockCalendar) -> Result<OtsAnchorer, Box<dyn std::error::Error>> {
        let http = HttpClient::builder(calendar.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .attempt_timeout(std::time::Duration::from_secs(5))
            .build()?;
        let calendars = CalendarClient::new(http)?
            .calendars([calendar.url()])?
            .min_accepted(1)
            .allow_list(CalendarAllowList::empty().allow(&calendar.url())?);
        Ok(OtsAnchorer::new(calendars)
            .with_clock(Arc::new(FixedClock::new(now())))
            .with_config(AnchorConfig::new(BlockchainNetwork::Bitcoin).with_batch_size(10))?)
    }

    fn verifier(esplora: &MockEsplora) -> Result<AnchorVerifier, Box<dyn std::error::Error>> {
        let http = HttpClient::new(&esplora.client_options())?;
        Ok(AnchorVerifier::new().with_opentimestamps(
            Verifier::new()
                .network(BitcoinNetwork::Regtest)
                .source(HeaderSource::esplora(http, &esplora.base_url())?),
        ))
    }

    #[tokio::test]
    async fn anchors_start_pending_and_confirm_after_the_block() -> TestResult {
        let calendar = MockCalendar::start()?;
        let ots = anchorer(&calendar)?;
        let recs = records(3);
        let mut anchors = ots.anchor_batch(&recs).await?;
        assert_eq!(calendar.submissions().len(), 1, "one submission per batch");
        assert!(
            anchors
                .iter()
                .all(|a| a.confirmations == 0 && a.block_number.is_none())
        );
        assert!(anchors.iter().all(|a| a.timestamp == now()));

        let esplora = MockEsplora::start()?;
        let verify = verifier(&esplora)?;
        let status = verify.verify(&anchors[0], &recs[0]).await?;
        assert!(matches!(status, AnchorStatus::Pending { .. }), "{status:?}");

        let header = calendar
            .mine_block(321, 1_700_000_000)?
            .ok_or("nothing mined")?;
        esplora.add_header(321, header);
        let upgrade = ots.upgrade(&mut anchors).await?;
        assert_eq!(upgrade.with_bitcoin_attestation, 3);
        for (anchor, record) in anchors.iter_mut().zip(&recs) {
            let status = verify.confirm(anchor, record).await?;
            let AnchorStatus::Confirmed(c) = status else {
                return Err(format!("not confirmed: {status:?}").into());
            };
            assert_eq!(c.block_number, 321);
            assert_eq!(c.block_time.map(|t| t.timestamp()), Some(1_700_000_000));
            assert_eq!(anchor.block_number, Some(321));
            assert_eq!(anchor.block_hash.as_deref(), Some(c.block_hash.as_str()));
        }

        // The anchor of record 0 is no anchor of record 1.
        assert!(verify.verify(&anchors[0], &recs[1]).await.is_err());
        // A proof of another batch is refused even with the right binding.
        let other = ots.anchor_batch(&[sample(9)]).await?;
        let mut swapped = anchors[0].clone();
        swapped.metadata.insert(
            batch::OTS_PROOF_KEY.into(),
            other[0].metadata[batch::OTS_PROOF_KEY].clone(),
        );
        assert!(matches!(
            verify.verify(&swapped, &recs[0]).await,
            Err(AuditError::TamperDetected(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn a_lying_header_source_is_rejected() -> TestResult {
        let calendar = MockCalendar::start()?;
        let ots = anchorer(&calendar)?;
        let recs = records(2);
        let mut anchors = ots.anchor_batch(&recs).await?;
        let header = calendar
            .mine_block(50, 1_700_000_100)?
            .ok_or("nothing mined")?;
        ots.upgrade(&mut anchors).await?;
        // A header for another root at the attested height.
        let liar =
            legalis_net::test_util::opentimestamps::mine_regtest_header([9; 32], 1_700_000_100)?;
        let esplora = MockEsplora::start()?;
        esplora.add_header(50, liar);
        let result = verifier(&esplora)?.verify(&anchors[0], &recs[0]).await;
        assert!(
            matches!(result, Err(AuditError::TamperDetected(_))),
            "{result:?}"
        );
        // The honest header confirms.
        let honest = MockEsplora::start()?;
        honest.add_header(50, header);
        assert!(
            verifier(&honest)?
                .verify(&anchors[0], &recs[0])
                .await?
                .is_confirmed()
        );
        Ok(())
    }

    #[tokio::test]
    async fn missing_backends_and_networks_are_typed() -> TestResult {
        let calendar = MockCalendar::start()?;
        let ots = anchorer(&calendar)?;
        let recs = records(1);
        let anchors = ots.anchor_batch(&recs).await?;
        let err = AnchorVerifier::new()
            .verify(&anchors[0], &recs[0])
            .await
            .err()
            .ok_or("must fail")?;
        assert!(err.is_not_configured(), "{err}");
        assert!(
            anchorer(&calendar)?
                .with_config(AnchorConfig::new(BlockchainNetwork::Ethereum))
                .err()
                .is_some_and(|e| e.is_unsupported())
        );
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Ethereum against the mock node
// ---------------------------------------------------------------------------

#[cfg(feature = "net")]
mod ethereum {
    use super::*;
    use legalis_crypto::secp256k1::Secp256k1SigningKey;
    use legalis_net::ethereum::EthereumClient;
    use legalis_net::http::{HttpClient, RetryPolicy};
    use legalis_net::test_util::ethereum::MockEthereumNode;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const CHAIN: u64 = 1337;

    fn client(node: &MockEthereumNode) -> Result<EthereumClient, Box<dyn std::error::Error>> {
        let http = HttpClient::builder(node.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .build()?;
        Ok(EthereumClient::new(http, &node.url())?)
    }

    fn key() -> Result<Arc<Secp256k1SigningKey>, Box<dyn std::error::Error>> {
        Ok(Arc::new(Secp256k1SigningKey::from_bytes(&[0x11; 32])?))
    }

    #[tokio::test]
    async fn ethereum_anchor_round_trip() -> TestResult {
        let node = MockEthereumNode::start(CHAIN)?;
        let anchorer = EthereumAnchorer::new(client(&node)?, key()?, BlockchainNetwork::Custom)?
            .with_custom_chain_id(CHAIN);
        let recs = records(3);
        let mut anchors = anchorer.anchor_batch(&recs).await?;
        assert_eq!(node.pending_transactions().len(), 1);
        assert!(
            anchors
                .iter()
                .all(|a| a.confirmations == 0 && a.transaction_hash.starts_with("0x"))
        );

        let verify = AnchorVerifier::new()
            .with_ethereum(client(&node)?)
            .with_custom_chain_id(CHAIN)
            .with_min_confirmations(3);
        assert!(matches!(
            verify.verify(&anchors[0], &recs[0]).await?,
            AnchorStatus::Pending { .. }
        ));
        node.mine_block();
        assert!(matches!(
            verify.verify(&anchors[0], &recs[0]).await?,
            AnchorStatus::Pending { .. }
        ));
        node.advance_blocks(2);
        for (anchor, record) in anchors.iter_mut().zip(&recs) {
            let status = verify.confirm(anchor, record).await?;
            assert!(status.is_confirmed(), "{status:?}");
            assert_eq!(anchor.confirmations, 3);
            assert!(anchor.block_number.is_some());
        }
        // A registry believes the chain, not the anchor.
        let mut registry = AnchorRegistry::new();
        for anchor in &anchors {
            registry.add_anchor(anchor.clone());
        }
        assert!(!registry.is_record_anchored(recs[0].id, 1));
        let statuses = registry.verify_anchors(&verify, &recs[0]).await?;
        assert!(statuses.iter().all(AnchorStatus::is_confirmed));
        assert!(registry.is_record_anchored(recs[0].id, 3));
        assert!(!registry.is_record_anchored(recs[0].id, 4));
        assert_eq!(registry.confirmed_anchor_count(3), 1);
        assert!(!registry.is_record_anchored(recs[1].id, 1));
        let read: AnchorRegistry = serde_json::from_str(&serde_json::to_string(&registry)?)?;
        assert_eq!(read.anchor_count(), registry.anchor_count());
        assert!(!read.is_record_anchored(recs[0].id, 1));
        // An error ends the confirmation.
        let without_node = AnchorVerifier::new();
        assert!(
            registry
                .verify_anchors(&without_node, &recs[0])
                .await
                .is_err()
        );
        assert!(!registry.is_record_anchored(recs[0].id, 1));

        // Another sender recorded in the anchor: refused.
        let mut forged = anchors[0].clone();
        forged.metadata.insert(
            batch::ETHEREUM_SENDER_KEY.into(),
            Secp256k1SigningKey::from_bytes(&[0x22; 32])?
                .ethereum_address()
                .to_checksum_string(),
        );
        assert!(matches!(
            verify.verify(&forged, &recs[0]).await,
            Err(AuditError::TamperDetected(_))
        ));
        // The transaction of one batch is no anchor for another batch.
        let other = SimpleBlockchainAnchorer::new(AnchorConfig::new(BlockchainNetwork::Custom))
            .try_prepare_batch_at(&records(2), now())?;
        let mut foreign = other[0].clone();
        foreign.transaction_hash = anchors[0].transaction_hash.clone();
        foreign.metadata = anchors[0].metadata.clone();
        foreign.metadata.insert(
            INCLUSION_PROOF_KEY.into(),
            other[0].metadata[INCLUSION_PROOF_KEY].clone(),
        );
        assert!(matches!(
            verify.verify(&foreign, &recs[0]).await,
            Err(AuditError::TamperDetected(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn the_maximum_fee_is_enforced_before_signing() -> TestResult {
        let node = MockEthereumNode::start(CHAIN)?;
        let cheap = EthereumAnchorer::new(client(&node)?, key()?, BlockchainNetwork::Custom)?
            .with_custom_chain_id(CHAIN)
            .with_max_fee(1);
        let err = cheap.anchor(&sample(0)).await.err().ok_or("must fail")?;
        assert!(err.to_string().contains("above the maximum fee"), "{err}");
        assert!(node.pending_transactions().is_empty());
        let generous = EthereumAnchorer::new(client(&node)?, key()?, BlockchainNetwork::Custom)?
            .with_custom_chain_id(CHAIN)
            .with_max_fee(u64::MAX);
        generous.anchor(&sample(0)).await?;
        assert_eq!(node.pending_transactions().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn wrong_chain_is_refused_before_signing() -> TestResult {
        let node = MockEthereumNode::start(CHAIN)?;
        let anchorer = EthereumAnchorer::new(client(&node)?, key()?, BlockchainNetwork::Ethereum)?;
        let err = anchorer.anchor(&sample(0)).await.err().ok_or("must fail")?;
        assert!(
            err.to_string().contains("serves chain 1337, expected 1"),
            "{err}"
        );
        assert!(node.pending_transactions().is_empty());
        let custom = EthereumAnchorer::new(client(&node)?, key()?, BlockchainNetwork::Custom)?;
        let err = custom.anchor(&sample(0)).await.err().ok_or("must fail")?;
        assert!(err.is_not_configured(), "{err}");
        assert!(
            EthereumAnchorer::new(client(&node)?, key()?, BlockchainNetwork::Bitcoin)
                .err()
                .is_some_and(|e| e.is_unsupported())
        );
        Ok(())
    }
}
