//! Tests of the snapshot inclusion proofs and statement proofs.

use super::zk::{ProofBody, parse_proof_data};
use super::*;
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::zk::{Predicate, Witness};

fn h(data: &[u8]) -> [u8; 32] {
    legalis_crypto::hash::sha256(data).into_bytes()
}

fn snapshot() -> RegistrySnapshot {
    let mut snapshot = RegistrySnapshot::new();
    for (id, version, content) in [
        ("JP-CIVIL-709", 3, b"a"),
        ("US-IRC-1", 1, b"b"),
        ("DE-BGB-823", 2, b"c"),
    ] {
        assert!(snapshot.push(id, version, h(content)).is_ok());
    }
    snapshot
}

fn hex(bytes: &[u8]) -> String {
    legalis_crypto::encoding::hex_encode(bytes)
}

#[test]
fn snapshot_leaves_and_root_match_rfc_6962_computed_independently() {
    // Values computed with python3 hashlib: leaf = "LGRL" 01 len id version
    // digest; leaf hash = SHA-256(00 || leaf); node = SHA-256(01 || l || r).
    let leaf = snapshot_leaf("JP-CIVIL-709", 3, &h(b"a")).unwrap_or_default();
    assert_eq!(
        hex(&leaf),
        "4c47524c010000000c4a502d434956494c2d37303900000003\
         ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb"
    );
    assert_eq!(
        legalis_crypto::merkle::leaf_hash(&leaf).to_hex(),
        "5bfcea827406be26cbee5b30748cf9cffdb17508d1f3edd3d82e83db987e06c3"
    );
    assert_eq!(
        hex(&snapshot().root()),
        "c73f4a5b2e4fa762b44d9c61e9a059f63794780efc6edbf9dbe85b585a47df37"
    );
    let mut dup = snapshot();
    assert!(dup.push("US-IRC-1", 1, h(b"x")).is_err());
    assert!(snapshot_leaf("", 1, &h(b"a")).is_err());
}

#[test]
fn existence_and_version_proofs_verify_against_the_registered_root_only() {
    let snapshot = snapshot();
    let mut manager = ZkProofManager::new();
    let existence = snapshot
        .prove(ZkProofType::Existence, "US-IRC-1", 1)
        .unwrap_or_else(|e| panic!("{e}"));
    let version = snapshot
        .prove(ZkProofType::Version, "DE-BGB-823", 2)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        version.public_inputs.last().map(String::as_str),
        Some("version:2")
    );
    let (e_id, v_id) = (existence.proof_id, version.proof_id);
    manager.add_proof(existence.clone());
    manager.add_proof(version.clone());

    // No key registered yet: nothing verifies.
    assert!(!manager.verify_proof(&e_id));
    let key_hash = manager
        .register_verification_key(&snapshot.verification_key())
        .unwrap_or_default();
    assert_eq!(key_hash, existence.verification_key_hash);
    assert!(manager.verify_proof(&e_id));
    assert!(manager.verify_proof(&v_id));
    assert_eq!(manager.get_verified_proofs("US-IRC-1").len(), 1);

    // Another snapshot (one more leaf) does not accept the proof.
    let mut later = snapshot.clone();
    assert!(later.push("FR-CC-1240", 1, h(b"d")).is_ok());
    assert!(verify_zk_proof(&existence, &later.verification_key()).is_err());

    // Not in the snapshot.
    assert!(
        snapshot
            .prove(ZkProofType::Existence, "US-IRC-1", 2)
            .is_err()
    );
    assert!(snapshot.prove(ZkProofType::Range, "US-IRC-1", 1).is_err());
}

#[test]
fn tampered_snapshot_proofs_are_rejected() {
    let snapshot = snapshot();
    let key = snapshot.verification_key();
    let proof = snapshot
        .prove(ZkProofType::Version, "JP-CIVIL-709", 3)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(verify_zk_proof(&proof, &key).is_ok());

    let mut other_statute = proof.clone();
    other_statute.statute_id = "US-IRC-1".to_string();
    assert!(verify_zk_proof(&other_statute, &key).is_err());

    let mut relabelled = proof.clone();
    relabelled.proof_type = ZkProofType::Existence;
    assert!(verify_zk_proof(&relabelled, &key).is_err());

    let mut lying_inputs = proof.clone();
    lying_inputs.public_inputs[2] = "version:4".to_string();
    assert!(verify_zk_proof(&lying_inputs, &key).is_err());

    let mut random = proof.clone();
    random.proof_data = vec![0x4c, 0x47, 0x52, 0x5a, 1, 1, 7, 7, 7];
    assert!(verify_zk_proof(&random, &key).is_err());

    // Every single-byte change of the proof data is rejected.
    for index in 0..proof.proof_data.len() {
        for flip in [0x01u8, 0x80] {
            let mut mutated = proof.clone();
            mutated.proof_data[index] ^= flip;
            assert!(
                verify_zk_proof(&mutated, &key).is_err(),
                "byte {index} ^ {flip:#x} accepted"
            );
        }
    }
    let mut truncated = proof.clone();
    truncated.proof_data.pop();
    assert!(verify_zk_proof(&truncated, &key).is_err());
    let mut extended = proof;
    extended.proof_data.push(0);
    assert!(verify_zk_proof(&extended, &key).is_err());
}

fn witness(rng: &mut DeterministicRng) -> Witness {
    let mut witness = Witness::new();
    assert!(witness.commit_with(rng, "income", 3_000_000u64).is_ok());
    assert!(witness.commit_with(rng, "age", 34u64).is_ok());
    assert!(
        witness
            .commit_with(rng, "owner", "0x00000000000000000000000000000000000000aa")
            .is_ok()
    );
    witness
}

#[test]
fn statement_proofs_verify_and_bind_type_statute_and_key() {
    let mut rng = DeterministicRng::from_seed([7; 32]);
    let witness = witness(&mut rng);
    let nonce = [9u8; 32];
    let range = ZkVerificationKey::range(
        "JP-TAX-1",
        "income",
        1_000_000,
        5_000_000,
        witness.commitments(),
        Some(&nonce),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let compliance = ZkVerificationKey::statement(
        ZkProofType::Compliance,
        "JP-TAX-1",
        Predicate::at_least("age", 18u64),
        witness.commitments(),
        None,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let ownership = ZkVerificationKey::ownership("JP-TAX-1", witness.commitments(), None)
        .unwrap_or_else(|e| panic!("{e}"));

    let mut manager = ZkProofManager::new();
    let mut ids = Vec::new();
    for key in [&range, &compliance, &ownership] {
        let proof = prove_statement_with(&mut rng, key, &witness).unwrap_or_else(|e| panic!("{e}"));
        assert!(verify_zk_proof(&proof, key).is_ok());
        ids.push(proof.proof_id);
        manager.add_proof(proof);
        assert!(manager.register_verification_key(key).is_ok());
    }
    for id in &ids {
        assert!(
            manager.verify_proof(id),
            "{:?}",
            manager.try_verify_proof(id)
        );
    }
    assert_eq!(manager.get_verified_proofs("JP-TAX-1").len(), 3);
    let types: Vec<ZkProofType> = ids
        .iter()
        .filter_map(|id| manager.get_proof(id).map(|p| p.proof_type))
        .collect();
    assert_eq!(
        types,
        vec![
            ZkProofType::Range,
            ZkProofType::Compliance,
            ZkProofType::Ownership
        ]
    );

    // A witness outside the range cannot prove it.
    let narrow =
        ZkVerificationKey::range("JP-TAX-1", "income", 0, 1_000, witness.commitments(), None)
            .unwrap_or_else(|e| panic!("{e}"));
    assert!(prove_statement_with(&mut rng, &narrow, &witness).is_err());

    // Relabelled, moved to another statute, checked under another key,
    // or mutated: rejected.
    let proof = prove_statement_with(&mut rng, &range, &witness).unwrap_or_else(|e| panic!("{e}"));
    let mut relabelled = proof.clone();
    relabelled.proof_type = ZkProofType::Compliance;
    assert!(verify_zk_proof(&relabelled, &range).is_err());
    let mut moved = proof.clone();
    moved.statute_id = "JP-TAX-2".to_string();
    assert!(verify_zk_proof(&moved, &range).is_err());
    assert!(verify_zk_proof(&proof, &compliance).is_err());
    let mut forged_hash = proof.clone();
    forged_hash.verification_key_hash = compliance.key_hash().unwrap_or_default();
    assert!(verify_zk_proof(&forged_hash, &compliance).is_err());
    let len = proof.proof_data.len();
    for index in [0, 5, 6, 10, len / 2, len - 1] {
        let mut mutated = proof.clone();
        mutated.proof_data[index] ^= 0x40;
        assert!(verify_zk_proof(&mutated, &range).is_err(), "byte {index}");
    }
    // A witness for other commitments is refused before proving.
    let other = Witness::new();
    assert!(prove_statement(&range, &other).is_err());
    // Snapshot types are not statement proofs.
    assert!(
        ZkVerificationKey::statement(
            ZkProofType::Existence,
            "JP-TAX-1",
            Predicate::knows("age"),
            witness.commitments(),
            None
        )
        .is_err()
    );
}

#[test]
fn keys_survive_serde_and_the_0_1_6_form_still_reads() {
    let snapshot = snapshot();
    let proof = snapshot
        .prove(ZkProofType::Existence, "US-IRC-1", 1)
        .unwrap_or_else(|e| panic!("{e}"));
    let id = proof.proof_id;
    let mut manager = ZkProofManager::new();
    manager.add_proof(proof);
    let hash = manager
        .register_verification_key(&snapshot.verification_key())
        .unwrap_or_default();
    let json = serde_json::to_string(&manager).unwrap_or_default();
    let mut back: ZkProofManager = serde_json::from_str(&json).unwrap_or_default();
    assert_eq!(
        back.verification_key(&hash).ok(),
        Some(snapshot.verification_key())
    );
    assert!(back.verify_proof(&id));

    let old = r#"{"proofs":{},"proof_index":{}}"#;
    let read: Result<ZkProofManager, _> = serde_json::from_str(old);
    assert!(read.is_ok_and(|m| m.total_proofs() == 0));
}

#[test]
fn a_tampered_stored_key_is_refused() {
    let snapshot = snapshot();
    let mut manager = ZkProofManager::new();
    let hash = manager
        .register_verification_key(&snapshot.verification_key())
        .unwrap_or_default();
    let mut value = serde_json::to_value(&manager).unwrap_or_default();
    let stored = &mut value["keys"][&hash]["bytes"];
    let text = stored.as_str().unwrap_or_default().to_string();
    assert_eq!(&text[2..], format!("{}{:016x}", hex(&snapshot.root()), 3));
    *stored = serde_json::Value::String(format!("01{}{:016x}", "00".repeat(32), 3));
    let back: ZkProofManager = serde_json::from_value(value).unwrap_or_default();
    assert!(back.verification_key(&hash).is_err());
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]
    #[test]
    fn mutated_proof_data_never_panics_and_never_verifies(
        index in 0usize..4096,
        byte in proptest::prelude::any::<u8>(),
        cut in 0usize..4096,
        tail in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..8),
    ) {
        let snapshot = snapshot();
        let key = snapshot.verification_key();
        let proof = snapshot
            .prove(ZkProofType::Existence, "DE-BGB-823", 2)
            .unwrap_or_else(|e| panic!("{e}"));
        let mut data = proof.proof_data.clone();
        let at = index % data.len();
        data[at] = byte;
        data.truncate(cut.max(1).min(data.len()));
        data.extend_from_slice(&tail);
        let _ = parse_proof_data(&data);
        let mut mutated = proof.clone();
        mutated.proof_data = data.clone();
        proptest::prop_assert_eq!(
            verify_zk_proof(&mutated, &key).is_ok(),
            data == proof.proof_data
        );
    }
}

#[test]
fn parsed_inclusion_bodies_are_bounded() {
    let mut data = b"LGRZ\x01\x01".to_vec();
    data.extend_from_slice(&0u64.to_be_bytes());
    data.extend_from_slice(&1u64.to_be_bytes());
    data.push(65);
    assert!(parse_proof_data(&data).is_err());
    let mut ok = b"LGRZ\x01\x01".to_vec();
    ok.extend_from_slice(&0u64.to_be_bytes());
    ok.extend_from_slice(&1u64.to_be_bytes());
    ok.push(0);
    ok.extend_from_slice(&7u32.to_be_bytes());
    ok.extend_from_slice(&[3u8; 32]);
    assert!(matches!(
        parse_proof_data(&ok),
        Ok(ProofBody::Inclusion { version: 7, .. })
    ));
    let mut statement = b"LGRZ\x01\x02".to_vec();
    statement.extend_from_slice(&u32::MAX.to_be_bytes());
    assert!(parse_proof_data(&statement).is_err());
}
