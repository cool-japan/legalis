//! Tests of the post-quantum proofs and the signed audit trail. Every
//! verification test includes inputs that must be rejected.

use super::*;
use crate::backend::BackendError;
use crate::clock::FixedClock;
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};

fn key(alg: SignatureAlgorithm, seed: u8) -> SigningKey {
    SigningKey::generate_with(alg, &mut DeterministicRng::from_seed([seed; 32])).expect("keygen")
}

fn rng(seed: u8) -> DeterministicRng {
    DeterministicRng::from_seed([seed; 32])
}

#[test]
fn ml_dsa_proof_verifies_only_under_the_trusted_key_and_data() {
    let k = key(SignatureAlgorithm::MlDsa65, 1);
    let proof = QuantumProof::sign_with_key_rng(b"statute v1", &k, &mut rng(2)).expect("sign");
    assert_eq!(proof.scheme(), PostQuantumScheme::Dilithium);
    assert_eq!(proof.format_version(), 2);
    assert!(proof.verify_with_key(b"statute v1", k.public_key()).is_ok());
    assert!(
        proof
            .verify_with_key(b"statute v2", k.public_key())
            .is_err()
    );
    let stranger = key(SignatureAlgorithm::MlDsa65, 3);
    assert!(
        proof
            .verify_with_key(b"statute v1", stranger.public_key())
            .is_err()
    );
    // A forger signs with their own key: it does not verify under the
    // trusted key, although it is self-consistent.
    let forged =
        QuantumProof::sign_with_key_rng(b"statute v1", &stranger, &mut rng(4)).expect("sign");
    assert!(
        forged
            .verify_with_key(b"statute v1", k.public_key())
            .is_err()
    );
    // A flipped signature byte.
    let mut broken = proof.clone();
    if let Some(b) = broken.signature.last_mut() {
        *b ^= 1;
    }
    assert!(
        broken
            .verify_with_key(b"statute v1", k.public_key())
            .is_err()
    );
    // A scheme tag that does not match the algorithm.
    let mut retagged = proof.clone();
    retagged.scheme = PostQuantumScheme::SphincsPlus;
    assert!(
        retagged
            .verify_with_key(b"statute v1", k.public_key())
            .is_err()
    );
    // A proof for data is not an audit-entry signature (context separation).
    assert!(
        proof
            .verify_in_context(b"statute v1", k.public_key(), signing::AUDIT_ENTRY_CONTEXT)
            .is_err()
    );
}

#[test]
fn hybrid_and_slh_dsa_keys_map_to_their_schemes() {
    let hybrid = key(SignatureAlgorithm::Ed25519MlDsa65, 5);
    let p = QuantumProof::sign_with_key_rng(b"x", &hybrid, &mut rng(6)).expect("sign");
    assert_eq!(p.scheme(), PostQuantumScheme::Dilithium);
    assert!(p.verify_with_key(b"x", hybrid.public_key()).is_ok());
    let slh = key(SignatureAlgorithm::SlhDsaShake128f, 7);
    let p = QuantumProof::sign_with_key_rng(b"x", &slh, &mut rng(8)).expect("sign");
    assert_eq!(p.scheme(), PostQuantumScheme::SphincsPlus);
    assert!(p.verify_with_key(b"x", slh.public_key()).is_ok());
    assert!(p.verify_with_key(b"y", slh.public_key()).is_err());
    let classical = key(SignatureAlgorithm::Ed25519, 9);
    assert!(matches!(
        QuantumProof::sign_with_key(b"x", &classical),
        Err(QuantumError::InvalidInput(_))
    ));
}

#[cfg(feature = "serde")]
#[test]
#[allow(deprecated)]
fn proofs_of_016_are_digests_not_signatures() {
    // A proof as 0.1.6 serialized it: SHA-256(data || 0) with the constant
    // 0x42 public key, no format version.
    let digest = signing::legacy_digest(b"legal document", PostQuantumScheme::Dilithium);
    let json = serde_json::json!({
        "scheme": "Dilithium",
        "signature": digest,
        "public_key": vec![0x42u8; 32],
    });
    let proof: QuantumProof = serde_json::from_value(json).expect("read 0.1.6 proof");
    assert!(proof.is_legacy_v016());
    // 0.1.6 accepted this as a valid signature.
    assert!(!proof.verify(b"legal document"));
    assert!(
        proof
            .verify_with_key(
                b"legal document",
                key(SignatureAlgorithm::MlDsa65, 1).public_key()
            )
            .is_err()
    );
    assert!(proof.verify_legacy_v016(b"legal document"));
    assert!(!proof.verify_legacy_v016(b"tampered"));
    // New proofs round-trip with their format version.
    let k = key(SignatureAlgorithm::MlDsa65, 2);
    let p = QuantumProof::sign_with_key_rng(b"d", &k, &mut rng(1)).expect("sign");
    let back: QuantumProof =
        serde_json::from_str(&serde_json::to_string(&p).expect("ser")).expect("de");
    assert!(back.verify_with_key(b"d", k.public_key()).is_ok());
}

#[test]
#[allow(deprecated)]
fn keyless_sign_cannot_produce_falcon_or_kyber() {
    assert!(!QuantumProof::sign(b"d", PostQuantumScheme::Falcon).verify(b"d"));
    assert!(!QuantumProof::sign(b"d", PostQuantumScheme::Kyber).verify(b"d"));
    let p = QuantumProof::sign(b"d", PostQuantumScheme::Dilithium);
    // 0.1.6 returned true here for anyone's proof; without a trusted key
    // nothing is verified.
    assert!(!p.verify(b"d"));
    let carried = legalis_crypto::sign::PublicKey::from_bytes(p.public_key()).expect("key");
    assert!(p.verify_with_key(b"d", &carried).is_ok());
    assert!(p.verify_with_key(b"e", &carried).is_err());
    // A forger's self-made proof passes the carried-key check, which is why
    // the trusted key must come from elsewhere.
    let trusted = key(SignatureAlgorithm::MlDsa65, 12);
    assert!(p.verify_with_key(b"d", trusted.public_key()).is_err());
}

fn clock() -> FixedClock {
    FixedClock::from_unix_seconds(1_750_000_000).expect("clock")
}

fn signed_trail(k: &SigningKey) -> QuantumAuditTrail {
    let mut trail = QuantumAuditTrail::new(PostQuantumScheme::Dilithium);
    let c = clock();
    let mut r = rng(40);
    for (i, action) in ["create", "amend", "repeal", "restore"].iter().enumerate() {
        trail
            .record_signed_with(action, format!("statute-{i}").as_bytes(), k, &c, &mut r)
            .expect("record");
        c.advance(chrono::Duration::seconds(60));
    }
    trail
}

fn broken_at(result: Result<AuditTrailVerified, QuantumError>) -> Option<usize> {
    match result {
        Err(QuantumError::AuditBroken { index, .. }) => Some(index),
        _ => None,
    }
}

#[test]
fn signed_trail_detects_edit_reorder_delete_and_foreign_keys() {
    let k = key(SignatureAlgorithm::MlDsa65, 30);
    let trail = signed_trail(&k);
    let ok = trail.verify_with_key(k.public_key()).expect("verify");
    assert_eq!(ok.entries, 4);
    assert!(
        ok.head
            .as_deref()
            .is_some_and(|h| h.starts_with("sha3-256:"))
    );
    assert_eq!(trail.entries[1].timestamp, 1_750_000_060);

    let mut edited = trail.clone();
    edited.entries[2].data = b"statute-X".to_vec();
    assert_eq!(broken_at(edited.verify_with_key(k.public_key())), Some(2));

    let mut retimed = trail.clone();
    retimed.entries[1].timestamp += 1;
    assert_eq!(broken_at(retimed.verify_with_key(k.public_key())), Some(1));

    let mut reordered = trail.clone();
    reordered.entries.swap(1, 2);
    assert_eq!(
        broken_at(reordered.verify_with_key(k.public_key())),
        Some(1)
    );

    let mut deleted = trail.clone();
    deleted.entries.remove(1);
    assert_eq!(broken_at(deleted.verify_with_key(k.public_key())), Some(1));

    let stranger = key(SignatureAlgorithm::MlDsa65, 31);
    assert_eq!(
        broken_at(trail.verify_with_key(stranger.public_key())),
        Some(0)
    );

    // An attacker rewrites the whole trail and re-signs it with their key.
    let mut rewritten = QuantumAuditTrail::new(PostQuantumScheme::Dilithium);
    let c = clock();
    rewritten
        .record_signed_with("create", b"statute-evil", &stranger, &c, &mut rng(1))
        .expect("record");
    assert!(rewritten.verify_with_key(stranger.public_key()).is_ok());
    assert_eq!(
        broken_at(rewritten.verify_with_key(k.public_key())),
        Some(0)
    );
}

#[test]
fn truncation_is_caught_only_against_a_checkpoint() {
    let k = key(SignatureAlgorithm::MlDsa65, 32);
    let trail = signed_trail(&k);
    let checkpoint = trail.checkpoint().expect("checkpoint");
    assert_eq!(checkpoint.entries, 4);
    let mut truncated = trail.clone();
    truncated.entries.pop();
    // The chain itself cannot show that the tail is missing.
    assert!(truncated.verify_with_key(k.public_key()).is_ok());
    assert_eq!(
        broken_at(truncated.verify_against_checkpoint(k.public_key(), &checkpoint)),
        Some(3)
    );
    assert!(
        trail
            .verify_against_checkpoint(k.public_key(), &checkpoint)
            .is_ok()
    );
    // A longer trail that extends the checkpoint is fine.
    let mut longer = trail.clone();
    longer
        .record_signed_with("note", b"n", &k, &clock(), &mut rng(9))
        .expect("record");
    assert!(
        longer
            .verify_against_checkpoint(k.public_key(), &checkpoint)
            .is_ok()
    );
}

#[test]
fn trail_refuses_unsupported_schemes_and_foreign_key_kinds() {
    let k = key(SignatureAlgorithm::MlDsa65, 33);
    let c = clock();
    let mut falcon = QuantumAuditTrail::new(PostQuantumScheme::Falcon);
    assert!(matches!(
        falcon.record_signed("a", b"d", &k, &c),
        Err(QuantumError::Backend(BackendError::Unsupported { .. }))
    ));
    let mut kyber = QuantumAuditTrail::new(PostQuantumScheme::Kyber);
    assert!(matches!(
        kyber.record_signed("a", b"d", &k, &c),
        Err(QuantumError::InvalidInput(_))
    ));
    let mut sphincs = QuantumAuditTrail::new(PostQuantumScheme::SphincsPlus);
    assert!(sphincs.record_signed("a", b"d", &k, &c).is_err());
    assert!(sphincs.is_empty());
}

#[test]
#[allow(deprecated)]
fn deprecated_verify_all_now_checks_the_chain() {
    // record_unsigned is what the deprecated record does, with a fixed
    // time instead of the system clock.
    let mut trail = QuantumAuditTrail::new(PostQuantumScheme::Dilithium);
    trail.record_unsigned("create", b"data1", 100);
    trail.record_unsigned("update", b"data2", 200);
    trail.record_unsigned("delete", b"data3", 300);
    assert!(trail.verify_all());
    let mut edited = trail.clone();
    edited.entries[1].data = b"other".to_vec();
    assert!(!edited.verify_all());
    // 0.1.6 accepted a reordered trail: each entry was verified alone.
    let mut reordered = trail.clone();
    reordered.entries.swap(0, 1);
    assert!(!reordered.verify_all());
    let mut deleted = trail.clone();
    deleted.entries.remove(1);
    assert!(!deleted.verify_all());
    // Unsigned entries never verify under a key.
    let k = key(SignatureAlgorithm::MlDsa65, 34);
    assert_eq!(broken_at(trail.verify_with_key(k.public_key())), Some(0));
}

#[cfg(feature = "serde")]
#[test]
fn trail_round_trips_and_016_entries_are_unchained() {
    let k = key(SignatureAlgorithm::MlDsa65, 35);
    let trail = signed_trail(&k);
    let json = serde_json::to_string(&trail).expect("ser");
    assert!(json.contains("\"format_version\":2"));
    let back: QuantumAuditTrail = serde_json::from_str(&json).expect("de");
    assert_eq!(back.format_version(), 2);
    assert!(back.verify_with_key(k.public_key()).is_ok());
    // A trail as 0.1.6 serialized it.
    let old = serde_json::json!({
        "entries": [{
            "timestamp": 1, "action": "create", "data": [1, 2],
            "proof": {"scheme": "Dilithium", "signature": [0], "public_key": [66]}
        }],
        "scheme": "Dilithium"
    });
    let mut old: QuantumAuditTrail = serde_json::from_value(old).expect("read 0.1.6 trail");
    assert_eq!(old.format_version(), 1);
    assert_eq!(broken_at(old.verify_with_key(k.public_key())), Some(0));
    assert!(old.record_signed("next", b"x", &k, &clock()).is_err());
}
