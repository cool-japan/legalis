//! Tests of statute proofs and Merkle batch proofs.

use super::*;
use crate::clock::FixedClock;
use crate::{ComparisonOp, Condition, Effect, EffectType, StatuteException};
use proptest::prelude::*;

fn statute(id: &str) -> Statute {
    Statute::new(id, "Test Statute", Effect::new(EffectType::Grant, "Test"))
}

fn clock() -> Arc<dyn Clock> {
    match FixedClock::from_unix_seconds(1_750_000_000) {
        Some(c) => Arc::new(c),
        None => Arc::new(SystemClock),
    }
}

fn verifier() -> OnChainVerifier {
    OnChainVerifier::new(BlockchainNetwork::EthereumGoerli).with_clock(clock())
}

fn hex32(text: &str) -> Digest<32> {
    match Digest::<32>::from_hex(text) {
        Ok(d) => d,
        Err(e) => panic!("bad test vector {text}: {e}"),
    }
}

#[test]
fn test_proof_generation() {
    let proof = verifier().try_generate_proof(&statute("test-001")).unwrap();
    assert_eq!(proof.statute_id, "test-001");
    assert_eq!(proof.content_hash.len(), "sha256:".len() + 64);
    assert_eq!(proof.timestamp, 1_750_000_000);
    assert!(!proof.has_tx_details());
}

#[test]
fn proof_content_hash_is_the_canonical_statute_digest() {
    let s = statute("test-001");
    let proof = verifier().try_generate_proof(&s).unwrap();
    let expected = crate::digest::statute_digest_prefixed(&s).unwrap();
    assert_eq!(proof.content_hash, expected.to_string());
}

#[test]
fn test_proof_verification() {
    let s = statute("test-002");
    let v = verifier();
    let proof = v.try_generate_proof(&s).unwrap();
    assert!(v.verify_proof(&s, &proof));
}

// 0.1.6 hashed neither the effect type nor parameters, exceptions or
// temporal validity: every one of these tampered statutes verified there.
#[test]
fn tampering_with_any_field_breaks_the_proof() {
    let s = statute("tamper").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let v = verifier();
    let proof = v.try_generate_proof(&s).unwrap();

    let mut revoked = s.clone();
    revoked.effect.effect_type = EffectType::Revoke;
    let mut param = s.clone();
    param
        .effect
        .parameters
        .insert("amount".into(), "1000".into());
    let mut exception = s.clone();
    exception.exceptions.push(StatuteException {
        id: "e".into(),
        description: "d".into(),
        condition: Condition::age(ComparisonOp::LessThan, 16),
    });
    let mut temporal = s.clone();
    temporal.temporal_validity.expiry_date = chrono::NaiveDate::from_ymd_opt(2030, 1, 1);
    let mut applies = s.clone();
    applies.applies_to.push("corporation".into());

    for tampered in [revoked, param, exception, temporal, applies] {
        assert!(!v.verify_proof(&tampered, &proof));
        assert!(v.try_verify_proof(&tampered, &proof).is_err());
    }
}

#[test]
fn a_forged_merkle_root_or_id_is_rejected() {
    let s = statute("forge");
    let v = verifier();
    let mut proof = v.try_generate_proof(&s).unwrap();
    proof.merkle_root = format_sha256(&hex32(&"00".repeat(32)));
    assert!(!v.verify_proof(&s, &proof));

    let mut proof = v.try_generate_proof(&s).unwrap();
    proof.statute_id = "other".into();
    assert!(!v.verify_proof(&s, &proof));

    let mut proof = v.try_generate_proof(&s).unwrap();
    proof.content_hash = proof.content_hash.to_uppercase();
    assert!(!v.verify_proof(&s, &proof));
}

#[test]
fn a_proof_in_the_0_1_6_format_is_read_only_through_the_legacy_path() {
    // What 0.1.6 OnChainVerifier::hash_statute computed (copied from that
    // release): sha256(id || title || description || Debug(conds) ||
    // jurisdiction || version).
    let s = statute("legacy").with_jurisdiction("JP");
    let mut buf = Vec::new();
    buf.extend_from_slice(b"legacy");
    buf.extend_from_slice(b"Test Statute");
    buf.extend_from_slice(b"Test");
    buf.extend_from_slice(b"JP");
    buf.extend_from_slice(b"1");
    let old_hash = legalis_crypto::hash::sha256(&buf).to_hex();
    let old = StatuteProof::new_at(
        "legacy".into(),
        old_hash.clone(),
        old_hash,
        BlockchainNetwork::Polygon,
        0,
    );
    let v = verifier();
    assert!(!v.verify_proof(&s, &old));
    assert!(v.verify_proof_legacy_v016(&s, &old));
    // The weakness of that format: a Revoke shares the Grant's hash.
    let mut revoked = s.clone();
    revoked.effect.effect_type = EffectType::Revoke;
    assert!(v.verify_proof_legacy_v016(&revoked, &old));
}

#[test]
fn test_proof_storage() {
    let s = statute("test-003");
    let mut v = verifier();
    let proof = v.try_generate_proof(&s).unwrap();
    assert!(v.store_proof(proof).is_ok());
    assert_eq!(v.proof_count(), 1);
    assert!(v.verify_against_stored(&s).unwrap());
    let mut changed = s.clone();
    changed.title = "Changed".into();
    assert!(!v.verify_against_stored(&changed).unwrap());
}

#[test]
fn test_duplicate_proof_error() {
    let s = statute("test-004");
    let mut v = verifier();
    let proof1 = v.try_generate_proof(&s).unwrap();
    let proof2 = v.try_generate_proof(&s).unwrap();
    assert!(v.store_proof(proof1).is_ok());
    assert!(v.store_proof(proof2).is_err());
}

fn batch(n: usize) -> BatchVerifier {
    let mut b = BatchVerifier::new(BlockchainNetwork::BinanceSmartChain).with_clock(clock());
    for i in 0..n {
        b.add_statute(statute(&format!("batch-{i:03}")));
    }
    b
}

#[test]
fn test_batch_verification() {
    let b = batch(2);
    assert_eq!(b.len(), 2);
    let proof = b.try_generate_batch_proof().unwrap();
    assert_eq!(proof.statute_count, 2);
    assert!(b.verify_batch(&proof));
}

// 0.1.6 never looked at merkle_root in verify_batch.
#[test]
fn a_batch_with_a_forged_root_is_rejected() {
    let b = batch(5);
    let mut proof = b.try_generate_batch_proof().unwrap();
    proof.merkle_root = format_sha256(&hex32(&"11".repeat(32)));
    assert!(!b.verify_batch(&proof));
    assert!(b.try_verify_batch(&proof).is_err());
}

// 0.1.6 zipped the proofs with the statutes, so a truncated list passed as
// long as statute_count was right.
#[test]
fn a_batch_with_missing_or_reordered_proofs_is_rejected() {
    let b = batch(3);
    let good = b.try_generate_batch_proof().unwrap();

    let mut truncated = good.clone();
    truncated.individual_proofs.pop();
    assert!(!b.verify_batch(&truncated));

    let mut reordered = good.clone();
    reordered.individual_proofs.swap(0, 1);
    assert!(!b.verify_batch(&reordered));

    let mut other = batch(3);
    other.add_statute(statute("extra"));
    assert!(!other.verify_batch(&good));
}

// Independently computed with python3 hashlib (RFC 6962 MTH, leaves are
// the 32 bytes [i; 32]). With 5 leaves RFC 6962 splits 4 + 1; the 0.1.6
// pairwise hex concatenation gives 7b3c53ca....
#[test]
fn merkle_root_matches_rfc6962_vectors() {
    let leaves = |n: u8| -> Vec<Digest<32>> {
        (0..n)
            .map(|i| hex32(&format!("{i:02x}").repeat(32)))
            .collect()
    };
    assert_eq!(
        merkle_root_of(&leaves(1)).to_hex(),
        "7f9c9e31ac8256ca2f258583df262dbc7d6f68f2a03043d5c99a4ae5a7396ce9"
    );
    assert_eq!(
        merkle_root_of(&leaves(5)).to_hex(),
        "85e20cac1f02fda7bcdb2fc3f908568c57018c77815f1fa361acad13994f08bf"
    );
    assert_eq!(
        merkle_root_of(&leaves(7)).to_hex(),
        "7318881c41fce3c1de3640df8e8c110c93f43f686b74204a9d1ad5b8c71c2047"
    );
    // The audit path of leaf 3 in the 5-leaf tree (python3).
    let tree = merkle_tree_of(&leaves(5));
    let path: Vec<String> = tree
        .inclusion_proof(3, 5)
        .unwrap()
        .path()
        .iter()
        .map(|d| d.to_hex())
        .collect();
    assert_eq!(
        path,
        vec![
            "cba8c596120bdb69debbd923d92cba948bde7c7d06a465a1bb7d98d3116038fa",
            "28fb81e496897e0ce886f08602392e9239b65c659041e5202163e58ad898f444",
            "1da033bf8927ed69376d91533748494f7f5e88c20603dede2afc9bfd43d46f17",
        ]
    );
}

#[test]
fn inclusion_proofs_verify_and_reject() {
    let b = batch(7);
    let proof = b.try_generate_batch_proof().unwrap();
    for i in 0..7 {
        let inclusion = b.try_inclusion_proof(i).unwrap();
        let s = statute(&format!("batch-{i:03}"));
        assert!(inclusion.verify(&s, &proof.merkle_root).is_ok());
    }
    let inclusion = b.try_inclusion_proof(2).unwrap();
    // Another statute, a tampered one, another root, a shortened path.
    assert!(
        inclusion
            .verify(&statute("batch-003"), &proof.merkle_root)
            .is_err()
    );
    let mut tampered = statute("batch-002");
    tampered.effect.effect_type = EffectType::Prohibition;
    assert!(inclusion.verify(&tampered, &proof.merkle_root).is_err());
    let other_root = batch(6).try_generate_batch_proof().unwrap().merkle_root;
    assert!(
        inclusion
            .verify(&statute("batch-002"), &other_root)
            .is_err()
    );
    let mut short = inclusion.clone();
    short.path.pop();
    assert!(
        short
            .verify(&statute("batch-002"), &proof.merkle_root)
            .is_err()
    );
    assert!(b.try_inclusion_proof(7).is_err());
}

#[test]
fn empty_batch_has_the_rfc6962_empty_root() {
    let b = batch(0);
    let proof = b.try_generate_batch_proof().unwrap();
    assert_eq!(
        proof.merkle_root,
        "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert!(b.verify_batch(&proof));
}

#[test]
#[allow(deprecated)]
fn deprecated_entry_points_delegate() {
    let s = statute("dep");
    let v = verifier();
    let proof = v.generate_proof(&s);
    assert!(v.verify_proof(&s, &proof));
    assert!(!proof.is_on_chain());
    let b = batch(2);
    assert!(b.verify_batch(&b.generate_batch_proof()));
}

#[test]
fn test_network_display_and_chain_ids() {
    assert_eq!(
        BlockchainNetwork::EthereumMainnet.to_string(),
        "Ethereum Mainnet"
    );
    assert_eq!(BlockchainNetwork::Polygon.to_string(), "Polygon");
    assert_eq!(BlockchainNetwork::Arbitrum.chain_id(), 42161);
    assert_eq!(BlockchainNetwork::Optimism.chain_id(), 10);
    assert_eq!(BlockchainNetwork::BinanceSmartChain.chain_id(), 56);
    assert_eq!(BlockchainNetwork::Avalanche.chain_id(), 43114);
    assert_eq!(BlockchainNetwork::EthereumGoerli.chain_id(), 5);
}

#[test]
fn tx_details_are_a_claim() {
    let proof = StatuteProof::new_at(
        "test".to_string(),
        "hash".to_string(),
        "root".to_string(),
        BlockchainNetwork::Avalanche,
        0,
    );
    assert!(!proof.has_tx_details());
    let proof_with_tx = proof.with_tx_details("0xabc123".to_string(), 12345);
    assert!(proof_with_tx.has_tx_details());
    assert_eq!(proof_with_tx.tx_hash.as_deref(), Some("0xabc123"));
    assert_eq!(proof_with_tx.block_number, Some(12345));
    // A claim does not make a malformed proof verify.
    assert!(!verifier().verify_proof(&statute("test"), &proof_with_tx));
}

#[test]
fn test_clear_proofs() {
    let mut v = verifier();
    let proof = v.try_generate_proof(&statute("clear-test")).unwrap();
    v.store_proof(proof).unwrap();
    assert_eq!(v.proof_count(), 1);
    v.clear_proofs();
    assert_eq!(v.proof_count(), 0);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    // Any change of a statute's content changes its proof digest.
    #[test]
    fn proofs_bind_every_field(
        a in crate::formats::roundtrip_tests::statute(),
        b in crate::formats::roundtrip_tests::statute(),
    ) {
        let v = verifier();
        let pa = v.try_generate_proof(&a).unwrap();
        prop_assert!(v.verify_proof(&a, &pa));
        let mut b = b;
        b.id = a.id.clone();
        let same = crate::digest::statute_digest(&a).ok() == crate::digest::statute_digest(&b).ok();
        prop_assert_eq!(v.verify_proof(&b, &pa), same);
        // A one-field change of `a` itself.
        let mut c = a.clone();
        c.version = c.version.wrapping_add(1);
        prop_assert!(!v.verify_proof(&c, &pa));
    }

    // Parsing a mutated proof string never panics and never verifies.
    #[test]
    fn mutated_hash_text_never_verifies(pos in 0usize..71, ch in proptest::char::any()) {
        let s = statute("m");
        let v = verifier();
        let proof = v.try_generate_proof(&s).unwrap();
        let mut chars: Vec<char> = proof.content_hash.chars().collect();
        let i = pos % chars.len();
        prop_assume!(chars[i] != ch);
        chars[i] = ch;
        let mut mutated = proof.clone();
        mutated.content_hash = chars.into_iter().collect();
        prop_assert!(!v.verify_proof(&s, &mutated));
    }
}

#[test]
fn proofs_for_another_network_are_rejected() {
    // Review finding: a Polygon proof verified under a mainnet verifier.
    let s = statute("net-001");
    let polygon = OnChainVerifier::new(BlockchainNetwork::Polygon).with_clock(clock());
    let proof = polygon.try_generate_proof(&s).unwrap();
    assert!(polygon.try_verify_proof(&s, &proof).is_ok());
    let mainnet = OnChainVerifier::new(BlockchainNetwork::EthereumMainnet).with_clock(clock());
    assert!(matches!(
        mainnet.try_verify_proof(&s, &proof),
        Err(VerificationError::NetworkMismatch { .. })
    ));
    assert!(!mainnet.verify_proof(&s, &proof));

    let b = batch(3);
    let mut batch_proof = b.try_generate_batch_proof().unwrap();
    assert!(b.try_verify_batch(&batch_proof).is_ok());
    batch_proof.network = BlockchainNetwork::Avalanche;
    assert!(matches!(
        b.try_verify_batch(&batch_proof),
        Err(VerificationError::NetworkMismatch { .. })
    ));
    // The batch claims the right network but one proof does not.
    batch_proof.network = BlockchainNetwork::BinanceSmartChain;
    batch_proof.individual_proofs[1].network = BlockchainNetwork::Avalanche;
    assert!(matches!(
        b.try_verify_batch(&batch_proof),
        Err(VerificationError::NetworkMismatch { .. })
    ));
}

#[test]
fn inclusion_tree_size_is_bound_to_the_batch() {
    // Review finding: with RFC 9162, the first leaves of a 5-leaf tree also
    // verify with tree_size 6; verify_in binds the size to the batch.
    let b = batch(5);
    let proof = b.try_generate_batch_proof().unwrap();
    let inclusion = b.try_inclusion_proof(0).unwrap();
    let s = statute("batch-000");
    assert!(inclusion.verify_in(&s, &proof).is_ok());
    let mut inflated = inclusion.clone();
    inflated.tree_size = 6;
    // verify alone cannot tell; verify_in can.
    assert!(inflated.verify(&s, &proof.merkle_root).is_ok());
    assert!(inflated.verify_in(&s, &proof).is_err());
    // A batch whose count disagrees with its proofs is rejected too.
    let mut lying = proof.clone();
    lying.statute_count = 6;
    assert!(inflated.verify_in(&s, &lying).is_err());
    let mut other = statute("batch-001");
    other.title = "changed".into();
    assert!(
        b.try_inclusion_proof(1)
            .unwrap()
            .verify_in(&other, &proof)
            .is_err()
    );
}
