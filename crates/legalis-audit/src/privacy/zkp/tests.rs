use super::*;
use crate::EventType;
use crate::chain::tests::sample;
use chrono::{TimeZone, Utc};
use legalis_core::clock::FixedClock;
use legalis_crypto::sign::SignatureAlgorithm;
use proptest::prelude::*;
use std::sync::OnceLock;
use uuid::Uuid;

fn chain(n: usize) -> Vec<AuditRecord> {
    let mut out: Vec<AuditRecord> = Vec::new();
    for i in 0..n {
        let mut r = sample(i);
        if i % 4 == 3 {
            r.event_type = EventType::HumanOverride;
        }
        r.try_relink(out.last().map(|p| p.record_hash.clone()))
            .expect("relink");
        out.push(r);
    }
    out
}

fn start() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 10, 0, 0)
        .single()
        .expect("time")
}

fn clock() -> Arc<dyn Clock> {
    Arc::new(FixedClock::new(start()))
}

fn key() -> SigningKey {
    SigningKey::generate(SignatureAlgorithm::Ed25519).expect("key")
}

fn pair() -> (ZkProofGenerator, ZkProofVerifier) {
    let k = key();
    let verifier = ZkProofVerifier::new(k.public_key().to_bytes()).with_clock(clock());
    let generator = ZkProofGenerator::new(k.export_secret().expose().to_vec()).with_clock(clock());
    (generator, verifier)
}

fn other_verifier() -> ZkProofVerifier {
    ZkProofVerifier::from_public_key(key().public_key().clone()).with_clock(clock())
}

fn edited(proof: &ZkProof, key: &str, value: &str) -> ZkProof {
    let mut p = proof.clone();
    p.public_params.insert(key.to_string(), value.to_string());
    p
}

#[test]
fn blinded_leaves_and_root_follow_rfc6962_over_the_documented_digests() {
    // Expected values computed independently with python3 (hashlib, json
    // with sorted keys and no whitespace, u64be length framing).
    let salt = [0x11u8; 32];
    let record_hash = format!("sha256:{}", "ab".repeat(32));
    let c = trail::tests_api::blinded(&salt, &record_hash);
    assert_eq!(
        c,
        "b9f68e2cd205e97c49f93d93ece6d64300cf4f967077769c5fcdd55843451a0b"
    );
    let l0 = trail::tests_api::leaf_hex(
        "00000000-0000-0000-0000-00000000a000",
        "2026-12-24T09:00:00.123456789+00:00",
        &c,
    );
    assert_eq!(
        l0,
        "3c316e4149d598b8ac83317155cc1191341d6b9279c9105272a25935cc2ece8c"
    );
    let l1 = trail::tests_api::leaf_hex(
        "00000000-0000-0000-0000-00000000a001",
        "2026-12-24T09:00:01+00:00",
        &"00".repeat(32),
    );
    let root = trail::tests_api::root_hex(&[l0, l1]);
    assert_eq!(
        root,
        "a946d202366274c61753c3d9644f005c654b3349ddb84b5483942a05cd41ea69"
    );
    assert_eq!(
        trail::tests_api::statement_hex("2", "a", "b", &"cd".repeat(32)),
        "036cbcfb39311df01802a5d0bde7b07f7ef8c5a0f067ae445cc6434da6a1cef4"
    );
}

#[test]
fn integrity_proof_verifies_only_under_the_pinned_key_and_unchanged() {
    let (generator, verifier) = pair();
    let records = chain(5);
    let proof = generator.prove_integrity(&records).expect("prove");
    assert_eq!(proof.proof_type, ProofType::IntegrityProof);
    assert_eq!(
        proof.public_params.get("record_count").map(String::as_str),
        Some("5")
    );
    assert!(verifier.verify(&proof).expect("verify"));
    assert!(!other_verifier().verify(&proof).expect("verify"));
    assert!(
        !verifier
            .verify(&edited(&proof, "record_count", "4"))
            .expect("verify")
    );
    assert!(
        !verifier
            .verify(&edited(
                &proof,
                "first_timestamp",
                "2027-01-01T00:00:00+00:00"
            ))
            .expect("verify")
    );
    assert!(
        !verifier
            .verify(&edited(&proof, "extra", "x"))
            .expect("verify")
    );
    let mut swapped = proof.clone();
    swapped.proof_type = ProofType::RecordExistence;
    assert!(!verifier.verify(&swapped).expect("verify"));
    let mut root = proof.clone();
    root.commitment = "00".repeat(32);
    assert!(!verifier.verify(&root).expect("verify"));
}

#[test]
fn a_broken_or_tampered_chain_gets_no_integrity_proof() {
    let (generator, _) = pair();
    let mut records = chain(4);
    records[2].statute_id = "edited".into();
    assert!(matches!(
        generator.prove_integrity(&records),
        Err(AuditError::TamperDetected(_))
    ));
    let mut records = chain(4);
    records.swap(1, 2);
    assert!(generator.prove_integrity(&records).is_err());
    assert!(generator.prove_integrity(&[]).is_err());
}

/// The 0.1.6 construction: djb2 of public data, challenge recomputed.
fn djb2(data: &str) -> String {
    let mut hash: u64 = 5381;
    for byte in data.bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(u64::from(byte));
    }
    format!("{hash:016x}")
}

#[test]
fn forged_016_style_proofs_with_a_recomputed_challenge_are_rejected() {
    let (_, verifier) = pair();
    for proof_type in [
        ProofType::RecordExistence,
        ProofType::IntegrityProof,
        ProofType::CountRangeProof,
        ProofType::AttributeMembership,
    ] {
        let commitment = djb2("anything:4");
        let mut params = HashMap::new();
        params.insert("record_id".to_string(), Uuid::nil().to_string());
        params.insert("record_count".to_string(), "5".to_string());
        params.insert("min_count".to_string(), "0".to_string());
        params.insert("max_count".to_string(), "9".to_string());
        params.insert("set_size".to_string(), "1".to_string());
        params.insert("set_hash".to_string(), "x".to_string());
        let forged = ZkProof {
            proof_type: proof_type.clone(),
            challenge: djb2(&format!("{commitment}:challenge")),
            commitment,
            response: djb2("response"),
            public_params: params.clone(),
        };
        assert!(!verifier.verify(&forged).expect("verify"), "{proof_type:?}");
        // Even with the current format marker the forgery fails.
        let mut marked = forged.clone();
        marked
            .public_params
            .insert(ZKP_FORMAT_KEY.into(), ZKP_FORMAT_V2.into());
        assert!(!verifier.verify(&marked).expect("verify"), "{proof_type:?}");
    }
}

#[test]
fn existence_proofs_for_every_position_and_their_tampering() {
    let (generator, verifier) = pair();
    let records = chain(5);
    for index in 0..records.len() {
        let proof = generator
            .prove_record_in_trail(&records, index)
            .expect("prove");
        assert!(verifier.verify(&proof).expect("verify"), "index {index}");
        assert_eq!(
            proof.public_params.get("record_id"),
            Some(&records[index].id.to_string())
        );
        let other = records[(index + 1) % records.len()].id.to_string();
        assert!(
            !verifier
                .verify(&edited(&proof, "record_id", &other))
                .expect("verify")
        );
        let next = ((index + 1) % records.len()).to_string();
        assert!(
            !verifier
                .verify(&edited(&proof, "leaf_index", &next))
                .expect("verify")
        );
        let mut path = proof.clone();
        path.challenge = path
            .challenge
            .replacen(|c: char| c.is_ascii_hexdigit(), "0", 1);
        if path.challenge != proof.challenge {
            assert!(!verifier.verify(&path).expect("verify"));
        }
        let mut commitment = proof.clone();
        commitment.commitment = "11".repeat(32);
        assert!(!verifier.verify(&commitment).expect("verify"));
        assert!(!other_verifier().verify(&proof).expect("verify"));
    }
    assert!(generator.prove_record_in_trail(&records, 5).is_err());
}

#[test]
fn single_record_existence_and_opening() {
    let (generator, verifier) = pair();
    let record = chain(1).remove(0);
    let proof = generator.prove_record_existence(&record).expect("prove");
    assert!(verifier.verify(&proof).expect("verify"));
    assert!(proof.challenge.is_empty());
    let opening = generator.record_opening(&record).expect("opening");
    assert!(
        verifier
            .verify_record_opening(&proof, &record, &opening)
            .expect("verify")
    );
    let reparsed = RecordOpening::from_hex(&opening.to_hex()).expect("hex");
    assert_eq!(reparsed, opening);
    // A changed record, another record or another salt do not open it.
    let mut changed = record.clone();
    changed.statute_id = "other".into();
    changed.try_relink(None).expect("relink");
    assert!(
        !verifier
            .verify_record_opening(&proof, &changed, &opening)
            .expect("verify")
    );
    let wrong = RecordOpening::from_hex(&"22".repeat(32)).expect("hex");
    assert!(
        !verifier
            .verify_record_opening(&proof, &record, &wrong)
            .expect("verify")
    );
    assert_eq!(format!("{opening:?}"), "RecordOpening(..)");
}

#[test]
fn count_range_is_a_real_range_proof() {
    let (generator, verifier) = pair();
    let proof = generator.prove_count_range(50, 10, 100).expect("prove");
    assert_eq!(proof.proof_type, ProofType::CountRangeProof);
    assert!(verifier.verify(&proof).expect("verify"));
    assert!(
        verifier
            .verify_count_range(&proof, 10, 100)
            .expect("verify")
    );
    assert!(
        !verifier
            .verify_count_range(&proof, 0, 1000)
            .expect("verify")
    );
    // The range is authenticated by the proof.
    assert!(
        !verifier
            .verify(&edited(&proof, "min_count", "51"))
            .expect("verify")
    );
    assert!(
        !verifier
            .verify(&edited(&proof, "max_count", "49"))
            .expect("verify")
    );
    assert!(!other_verifier().verify(&proof).expect("verify"));
    // A presentation made for another range does not verify for this one.
    let other = generator.prove_count_range(50, 0, 1000).expect("prove");
    let mut spliced = proof.clone();
    spliced.response = other.response.clone();
    assert!(!verifier.verify(&spliced).expect("verify"));
    // Both ends included; outside the range there is no proof.
    assert!(generator.prove_count_range(10, 10, 10).is_ok());
    assert!(generator.prove_count_range(150, 10, 100).is_err());
    assert!(generator.prove_count_range(9, 10, 100).is_err());
}

#[test]
fn proofs_expire_with_their_credential() {
    let (generator, _) = pair();
    let generator = generator.with_validity(std::time::Duration::from_secs(3600));
    let proof = generator.prove_count_range(3, 1, 5).expect("prove");
    let later = Arc::new(FixedClock::new(start() + chrono::Duration::hours(2)));
    let k = generator.public_key().expect("key").clone();
    let at_start = ZkProofVerifier::from_public_key(k.clone()).with_clock(clock());
    let at_later = ZkProofVerifier::from_public_key(k).with_clock(later);
    assert!(at_start.verify(&proof).expect("verify"));
    assert!(!at_later.verify(&proof).expect("verify"));
}

#[test]
fn membership_hides_the_value_and_authenticates_the_set() {
    let (generator, verifier) = pair();
    let allowed = vec![
        "rejected".to_string(),
        "approved".to_string(),
        "pending".to_string(),
        "approved".to_string(),
    ];
    let proof = generator
        .prove_attribute_membership("approved", &allowed)
        .expect("prove");
    assert!(verifier.verify(&proof).expect("verify"));
    assert_eq!(
        proof.public_params.get("set_size").map(String::as_str),
        Some("3")
    );
    assert!(!proof.response.contains("approved"));
    assert!(
        verifier
            .verify_attribute_membership(&proof, &allowed)
            .expect("verify")
    );
    assert!(
        !verifier
            .verify_attribute_membership(&proof, &["approved".to_string()])
            .expect("verify")
    );
    let widened = edited(
        &proof,
        "set_values",
        r#"["approved","pending","rejected","zzz"]"#,
    );
    assert!(!verifier.verify(&widened).expect("verify"));
    assert!(
        !verifier
            .verify(&edited(&proof, "set_size", "4"))
            .expect("verify")
    );
    assert!(
        !verifier
            .verify(&edited(&proof, "set_hash", &"00".repeat(32)))
            .expect("verify")
    );
    assert!(
        generator
            .prove_attribute_membership("invalid", &allowed)
            .is_err()
    );
    assert!(generator.prove_attribute_membership("x", &[]).is_err());
    let mut swapped = proof.clone();
    swapped.proof_type = ProofType::CountRangeProof;
    assert!(!verifier.verify(&swapped).expect("verify"));
}

#[test]
fn compliance_needs_a_predicate_and_proves_it() {
    let (generator, verifier) = pair();
    let records = chain(8);
    assert!(
        generator
            .prove_compliance(&records, "GDPR-Article-15")
            .is_err()
    );
    let counts = compliance_counts(&records);
    assert_eq!(counts.get("total"), Some(&8));
    assert_eq!(counts.get("human_overrides"), Some(&2));
    assert_eq!(counts.get("automatic_decisions"), Some(&6));
    let policy = Predicate::at_most("human_overrides", 2u64);
    let proof = generator
        .prove_compliance_with(&records, "GDPR-Article-15", policy.clone())
        .expect("prove");
    assert_eq!(
        proof
            .public_params
            .get("verified_records")
            .map(String::as_str),
        Some("8")
    );
    // Without the policy's predicate the verifier cannot decide.
    assert!(verifier.verify(&proof).unwrap_err().is_not_configured());
    let verifier = verifier.with_policy("GDPR-Article-15", policy.clone());
    assert!(verifier.verify(&proof).expect("verify"));
    assert!(
        verifier
            .verify_compliance(&proof, "GDPR-Article-15", &policy)
            .expect("verify")
    );
    let stricter = Predicate::at_most("human_overrides", 1u64);
    assert!(
        !verifier
            .verify_compliance(&proof, "GDPR-Article-15", &stricter)
            .expect("verify")
    );
    assert!(
        !verifier
            .verify(&edited(&proof, "verified_records", "9"))
            .expect("verify")
    );
    assert!(
        generator
            .prove_compliance_with(&records, "p", stricter)
            .is_err()
    );
    assert!(
        generator
            .prove_compliance_with(&records, "p", Predicate::at_most("unknown", 1u64))
            .is_err()
    );
}

#[test]
fn unusable_keys_are_errors_not_answers() {
    let generator = ZkProofGenerator::new(vec![1, 2, 3, 4]);
    assert!(generator.prove_count_range(5, 1, 9).is_err());
    assert!(generator.prove_integrity(&chain(2)).is_err());
    let (good, _) = pair();
    let proof = good.prove_count_range(5, 1, 9).expect("prove");
    let verifier = ZkProofVerifier::new(vec![1, 2, 3, 4]);
    assert!(verifier.verify(&proof).is_err());
}

#[test]
fn hybrid_post_quantum_key_works_end_to_end() {
    let k = SigningKey::generate(SignatureAlgorithm::default()).expect("key");
    let verifier = ZkProofVerifier::from_public_key(k.public_key().clone()).with_clock(clock());
    let generator = ZkProofGenerator::from_signing_key(k).with_clock(clock());
    let proof = generator.prove_integrity(&chain(3)).expect("prove");
    assert!(verifier.verify(&proof).expect("verify"));
    let proof = generator.prove_count_range(7, 0, 10).expect("prove");
    assert!(verifier.verify(&proof).expect("verify"));
}

struct Fixture {
    verifier: ZkProofVerifier,
    proofs: Vec<ZkProof>,
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let (generator, verifier) = pair();
        let records = chain(3);
        let policy = Predicate::at_most("human_overrides", 5u64);
        let proofs = vec![
            generator.prove_integrity(&records).expect("prove"),
            generator.prove_record_in_trail(&records, 1).expect("prove"),
            generator.prove_count_range(5, 1, 9).expect("prove"),
            generator
                .prove_attribute_membership("b", &["a".into(), "b".into()])
                .expect("prove"),
            generator
                .prove_compliance_with(&records, "p", policy.clone())
                .expect("prove"),
        ];
        Fixture {
            verifier: verifier.with_policy("p", policy),
            proofs,
        }
    })
}

fn mutate_text(text: &str, position: usize, replacement: char) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Some(replacement.to_string());
    }
    let i = position % chars.len();
    if chars[i] == replacement {
        return None;
    }
    let mut out = chars;
    out[i] = replacement;
    Some(out.into_iter().collect())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn mutated_valid_proofs_never_verify(
        which in 0usize..5,
        field in 0usize..6,
        position in 0usize..4096,
        replacement in prop::sample::select(vec!['0', 'f', 'A', '_', '-', ',', ':', '9', 'x', '"']),
    ) {
        let f = fixture();
        let original = &f.proofs[which];
        prop_assert!(f.verifier.verify_at(original, SystemTime::from(start())).unwrap_or(false));
        let mut proof = original.clone();
        let mut keys: Vec<String> = proof.public_params.keys().cloned().collect();
        keys.sort();
        let changed = match field {
            0 => mutate_text(&proof.commitment, position, replacement).map(|t| proof.commitment = t),
            1 => mutate_text(&proof.challenge, position, replacement).map(|t| proof.challenge = t),
            2 => mutate_text(&proof.response, position, replacement).map(|t| proof.response = t),
            3 => {
                let key = &keys[position % keys.len()];
                let value = proof.public_params.get(key).cloned().unwrap_or_default();
                mutate_text(&value, position / 7, replacement)
                    .map(|t| { proof.public_params.insert(key.clone(), t); })
            }
            4 => {
                let key = keys[position % keys.len()].clone();
                proof.public_params.remove(&key).map(|_| ())
            }
            _ => {
                let key = keys[position % keys.len()].clone();
                let value = proof.public_params.remove(&key).unwrap_or_default();
                let renamed = mutate_text(&key, position / 7, replacement).unwrap_or_else(|| format!("{key}x"));
                proof.public_params.insert(renamed, value);
                Some(())
            }
        };
        prop_assume!(changed.is_some());
        let verdict = f.verifier.verify_at(&proof, SystemTime::from(start()));
        prop_assert!(!matches!(verdict, Ok(true)), "mutation accepted: {proof:?}");
    }
}
