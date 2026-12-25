use super::*;
use crate::{Actor, DecisionContext, DecisionResult, EventType};
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use std::collections::HashMap;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0)
        .single()
        .expect("time")
}

fn at() -> SystemTime {
    SystemTime::from(now() + chrono::Duration::minutes(5))
}

fn create_test_record() -> AuditRecord {
    AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "test".to_string(),
        },
        "statute-123".to_string(),
        Uuid::new_v4(),
        DecisionContext::default(),
        DecisionResult::Deterministic {
            effect_applied: "approved".to_string(),
            parameters: HashMap::new(),
        },
        None,
    )
}

fn signer(id: &str, seed: u8) -> SimpleWitnessSigner {
    let key = SigningKey::from_ed25519_seed(&[seed; 32]).expect("key");
    SimpleWitnessSigner::with_key(id.to_string(), format!("Witness {id}"), key)
        .with_clock(Arc::new(FixedClock::new(now())))
}

fn keys(signers: &[&SimpleWitnessSigner]) -> WitnessKeys {
    let mut keys = WitnessKeys::new();
    for s in signers {
        keys.register(
            s.witness_id.clone(),
            s.public_key().expect("key").clone(),
            Validity::unbounded(),
        )
        .expect("register");
    }
    keys
}

fn unsigned(record: &AuditRecord, witness: &str) -> WitnessSignature {
    WitnessSignature::new(
        record.id,
        witness.to_string(),
        format!("Witness {witness}"),
        "ed25519".to_string(),
        "sig1".to_string(),
        "key1".to_string(),
    )
}

#[test]
fn test_witness_signature_creation() {
    let record = create_test_record();
    let signature = unsigned(&record, "witness-1");
    assert_eq!(signature.record_id, record.id);
    assert_eq!(signature.witness_id, "witness-1");
    assert_eq!(signature.algorithm, "ed25519");
}

#[test]
fn sign_and_verify_round_trip() {
    let record = create_test_record();
    let w1 = signer("witness-1", 1);
    let sig = w1.try_sign(&record).expect("sign");
    assert_eq!(sig.algorithm, "ed25519");
    assert_eq!(sig.timestamp, now());
    assert!(sig.verify(&record));
    let keys = keys(&[&w1]);
    let id = sig.verify_with(&record, &keys, at()).expect("verify_with");
    assert_eq!(Some(id), w1.public_key().map(PublicKey::key_id));

    // The default algorithm (hybrid post-quantum) works the same way.
    let hybrid = SimpleWitnessSigner::new("witness-h".into(), "Hybrid".into());
    let sig = hybrid.try_sign(&record).expect("sign");
    assert_eq!(sig.algorithm, SignatureAlgorithm::default().name());
    assert!(sig.verify(&record));
}

#[test]
fn garbage_and_legacy_signatures_are_rejected() {
    let record = create_test_record();
    assert!(!unsigned(&record, "w").verify(&record));
    // The 0.1.6 signer's output: base64("sig:<hash>") and base64("pubkey:<id>").
    let legacy = WitnessSignature::new(
        record.id,
        "witness-1".into(),
        "W".into(),
        "simple".into(),
        "c2lnOjEyMzQ=".into(),
        "cHVia2V5OndpdG5lc3MtMQ==".into(),
    );
    assert!(!legacy.verify(&record));
    // A real signature under an unknown algorithm name.
    let mut renamed = signer("w", 1).try_sign(&record).expect("sign");
    renamed.algorithm = "rsa2048".into();
    assert!(!renamed.verify(&record));
    // No signature at all.
    let mut empty = signer("w", 1).try_sign(&record).expect("sign");
    empty.signature.clear();
    assert!(!empty.verify(&record));
}

#[test]
fn tampered_record_or_statement_is_rejected() {
    let record = create_test_record();
    let sig = signer("witness-1", 1).try_sign(&record).expect("sign");

    let mut edited = record.clone();
    edited.statute_id = "statute-999".into();
    assert!(!sig.verify(&edited), "edited record without rehash");
    edited.try_relink(None).expect("rehash");
    assert!(!sig.verify(&edited), "edited and rehashed record");

    let other = create_test_record();
    assert!(!sig.verify(&other));

    let mut renamed = sig.clone();
    renamed.witness_name = "Someone Else".into();
    assert!(!renamed.verify(&record));
    let mut retimed = sig.clone();
    retimed.timestamp += chrono::Duration::seconds(1);
    assert!(!retimed.verify(&record));
    let with_meta = sig.with_metadata("seal".into(), "added later".into());
    assert!(!with_meta.verify(&record));
}

#[test]
fn signed_metadata_verifies() {
    let record = create_test_record();
    let sig = signer("witness-1", 1)
        .try_sign_with_metadata(
            &record,
            HashMap::from([("office".to_string(), "Tokyo".to_string())]),
        )
        .expect("sign");
    assert!(sig.verify(&record));
}

#[test]
fn another_key_cannot_verify_or_impersonate() {
    let record = create_test_record();
    let (w1, w2) = (signer("witness-1", 1), signer("witness-2", 2));
    let keys = keys(&[&w1, &w2]);

    // witness-2 signs but claims to be witness-1.
    let mut impostor = signer("witness-1", 2).try_sign(&record).expect("sign");
    assert!(impostor.verify(&record), "self-consistent");
    assert!(matches!(
        impostor.verify_with(&record, &keys, at()),
        Err(AuditError::TamperDetected(_))
    ));

    // A signature by witness-1 with witness-2's key pasted in.
    let genuine = w1.try_sign(&record).expect("sign");
    impostor = genuine.clone();
    impostor.public_key = w2.public_key().expect("key").to_string();
    assert!(!impostor.verify(&record));
    assert!(impostor.verify_with(&record, &keys, at()).is_err());

    // A stranger's key is not trusted.
    let stranger = signer("witness-3", 3).try_sign(&record).expect("sign");
    assert!(stranger.verify(&record));
    assert!(stranger.verify_with(&record, &keys, at()).is_err());

    // Revocation is honoured at the validation time.
    let mut revoked = keys.clone();
    revoked
        .revoke("witness-1", SystemTime::from(now()))
        .expect("revoke");
    assert!(genuine.verify_with(&record, &revoked, at()).is_err());
    assert!(genuine.verify_with(&record, &keys, at()).is_ok());
}

#[test]
fn signer_without_key_produces_nothing_that_verifies() {
    let record = create_test_record();
    let s = SimpleWitnessSigner {
        witness_id: "w".into(),
        witness_name: "W".into(),
        key: None,
        clock: Arc::new(SystemClock),
    };
    assert!(s.try_sign(&record).expect_err("no key").is_not_configured());
    let sig = s.sign(&record);
    assert!(sig.signature.is_empty() && sig.public_key.is_empty());
    assert!(!sig.verify(&record));
}

#[test]
fn test_witness_registry() {
    let record = create_test_record();
    let (w1, w2) = (signer("witness-1", 1), signer("witness-2", 2));
    let mut registry = WitnessRegistry::new();
    assert!(!registry.verify_record(&record), "no signatures");

    registry.add_signature(w1.sign(&record));
    registry.add_signature(w2.sign(&record));

    assert_eq!(registry.signature_count(), 2);
    assert_eq!(registry.witness_count(), 2);
    assert_eq!(registry.get_signatures(record.id).len(), 2);
    assert!(registry.verify_record(&record));
    assert_eq!(
        registry
            .verify_record_with(&record, &keys(&[&w1, &w2]), at())
            .expect("verified"),
        vec!["witness-1".to_string(), "witness-2".to_string()]
    );
    assert!(
        registry
            .verify_record_with(&record, &keys(&[&w1]), at())
            .is_err()
    );

    registry.add_signature(unsigned(&record, "witness-3"));
    assert!(!registry.verify_record(&record));
}

#[test]
fn test_witness_quorum() {
    let record = create_test_record();
    let mut registry = WitnessRegistry::new();

    assert!(!registry.has_quorum(record.id, 1));
    registry.add_signature(unsigned(&record, "witness-1"));
    assert!(registry.has_quorum(record.id, 1));
    assert!(!registry.has_quorum(record.id, 2));
    // A second signature by the same witness does not count twice.
    registry.add_signature(unsigned(&record, "witness-1"));
    assert!(!registry.has_quorum(record.id, 2));
}

#[test]
fn test_notarization_policy() {
    let record = create_test_record();
    let sig1 = unsigned(&record, "witness-1");
    let sig2 = unsigned(&record, "witness-2");

    let policy = NotarizationPolicy::new(2);
    assert!(!policy.is_satisfied(&[&sig1]));
    assert!(policy.is_satisfied(&[&sig1, &sig2]));
    assert!(!policy.is_satisfied(&[&sig1, &sig1]), "same witness twice");
}

#[test]
fn test_required_witnesses_policy() {
    let record = create_test_record();
    let sig1 = unsigned(&record, "witness-1");
    let sig2 = unsigned(&record, "witness-2");

    let policy = NotarizationPolicy::new(1).with_required_witnesses(vec!["witness-1".to_string()]);

    assert!(policy.is_satisfied(&[&sig1]));
    assert!(!policy.is_satisfied(&[&sig2]));
    assert!(policy.is_satisfied(&[&sig1, &sig2]));
}

#[test]
fn verified_policy_check_counts_only_trusted_signatures() {
    let record = create_test_record();
    let (w1, w2) = (signer("witness-1", 1), signer("witness-2", 2));
    let keys = keys(&[&w1, &w2]);
    let (s1, s2) = (w1.sign(&record), w2.sign(&record));
    let policy = NotarizationPolicy::new(2).with_max_age(600);
    assert_eq!(
        policy.check(&record, &[&s1, &s2], &keys, at()).expect("ok"),
        vec!["witness-1".to_string(), "witness-2".to_string()]
    );
    // Too old at a later validation time.
    let late = SystemTime::from(now() + chrono::Duration::hours(1));
    assert!(policy.check(&record, &[&s1, &s2], &keys, late).is_err());
    // An unverifiable signature fails the check instead of being counted.
    let fake = unsigned(&record, "witness-2");
    assert!(policy.check(&record, &[&s1, &fake], &keys, at()).is_err());
    // A signature dated in the future of the check.
    let early = SystemTime::from(now() - chrono::Duration::minutes(1));
    assert!(!policy.is_satisfied_at(&[&s1, &s2], DateTime::<Utc>::from(early)));
}

#[test]
fn test_get_witness_signatures() {
    let record1 = create_test_record();
    let record2 = create_test_record();
    let mut registry = WitnessRegistry::new();
    registry.add_signature(unsigned(&record1, "witness-1"));
    registry.add_signature(unsigned(&record2, "witness-1"));
    assert_eq!(registry.get_witness_signatures("witness-1").len(), 2);
}
