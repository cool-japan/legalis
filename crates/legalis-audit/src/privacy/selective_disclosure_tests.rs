use super::*;
use crate::{Actor, DecisionContext, DecisionResult, EventType};
use legalis_crypto::sign::{SigningKey, Validity};

const KEY: [u8; 32] = [7; 32];

fn sd() -> SelectiveDisclosure {
    SelectiveDisclosure::try_new(&KEY).expect("key")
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

#[test]
fn test_commit_record() {
    let record = create_test_record();
    let committed = sd().commit_record(&record);
    assert_eq!(committed.record_id, record.id);
    assert_eq!(committed.commitments.len(), FIELD_NAMES.len());
    assert!(
        committed
            .commitments
            .values()
            .all(|c| c.starts_with(COMMITMENT_PREFIX) && c.len() == 5 + 64)
    );
    assert!(committed.disclosed_fields.is_empty());
}

#[test]
fn commitment_is_the_salted_digest_of_the_field() {
    let record = create_test_record();
    let committed = sd().commit_record(&record);
    // Recomputed here from the documented construction, with the
    // legalis-crypto primitives directly.
    let salt_input = canonical_digest(
        "legalis/audit/selective-disclosure-salt/v1",
        &serde_json::json!({"record_id": record.id, "field": "statute_id"}),
    )
    .expect("digest");
    let salt = hmac_sha256(&KEY, salt_input.as_bytes()).expect("hmac");
    let expected = canonical_digest(
        "legalis/audit/selective-disclosure-field/v1",
        &serde_json::json!({
            "record_id": record.id,
            "field": "statute_id",
            "salt": salt.to_hex(),
            "value": "statute-123",
        }),
    )
    .expect("digest");
    assert_eq!(
        committed.commitments.get("statute_id"),
        Some(&format!("sdc1:{}", expected.to_hex()))
    );
}

#[test]
fn commitments_hide_low_entropy_values_without_the_key() {
    let record = create_test_record();
    let committed = sd().commit_record(&record);
    let target = committed.commitments.get("statute_id").expect("c");
    // Somebody without the key tries the candidate statute ids, with an
    // empty salt, with the 0.1.6 construction and with another key.
    let other = SelectiveDisclosure::try_new(&[8; 32]).expect("key");
    for candidate in ["statute-1", "statute-12", "statute-123", "statute-1234"] {
        let unsalted = field_commitment(
            &record.id,
            "statute_id",
            &Digest::from_bytes([0; 32]),
            candidate,
        )
        .expect("c");
        assert_ne!(&unsalted, target);
        let mut r = record.clone();
        r.statute_id = candidate.to_string();
        assert_ne!(
            other.commit_record(&r).commitments.get("statute_id"),
            Some(target)
        );
        let mut h: u64 = 5381;
        for b in format!("statute_id:{candidate}:4").bytes() {
            h = h.wrapping_mul(33).wrapping_add(u64::from(b));
        }
        assert_ne!(&format!("{h:016x}"), target);
    }
}

#[test]
fn short_key_is_refused() {
    let record = create_test_record();
    assert!(SelectiveDisclosure::try_new(&[1, 2, 3, 4]).is_err());
    let short = SelectiveDisclosure::new(vec![1, 2, 3, 4]);
    assert!(short.try_commit_record(&record).is_err());
    let committed = short.commit_record(&record);
    assert!(committed.commitments.is_empty());
    let mut c = committed.clone();
    assert!(short.disclose_fields(&record, &mut c, &["id"]).is_err());
    assert!(
        short
            .disclose_statistics(&[], StatisticType::Count)
            .is_err()
    );
    assert!(SelectiveDisclosure::generate().is_ok());
}

#[test]
fn test_selective_disclosure() {
    let sd = sd();
    let record = create_test_record();
    let mut committed = sd.commit_record(&record);
    let proof = sd
        .disclose_fields(&record, &mut committed, &["statute_id", "event_type"])
        .unwrap();
    assert_eq!(proof.revealed_fields.len(), 2);
    assert!(proof.revealed_fields.contains_key("statute_id"));
    assert!(proof.revealed_fields.contains_key("event_type"));
    assert!(proof.proofs.values().all(|p| p.starts_with(OPENING_PREFIX)));
    assert!(committed.disclosed_fields.contains("statute_id"));
    assert!(
        sd.disclose_fields(&record, &mut committed, &["password"])
            .is_err()
    );
}

#[test]
fn test_verify_disclosure() {
    let sd = sd();
    let record = create_test_record();
    let mut committed = sd.commit_record(&record);
    let proof = sd
        .disclose_fields(&record, &mut committed, &["statute_id"])
        .unwrap();
    assert!(sd.verify_disclosure(&committed, &proof).unwrap());
    // The verifier needs no key.
    let verifier = SelectiveDisclosure::new(Vec::new());
    assert!(verifier.verify_disclosure(&committed, &proof).unwrap());
}

#[test]
fn disclosure_without_the_correct_salt_is_rejected() {
    let sd = sd();
    let record = create_test_record();
    let mut committed = sd.commit_record(&record);
    let proof = sd
        .disclose_fields(&record, &mut committed, &["statute_id", "subject_id"])
        .unwrap();

    let mut no_salt = proof.clone();
    no_salt.proofs.clear();
    assert!(!sd.verify_disclosure(&committed, &no_salt).unwrap());

    let mut one_missing = proof.clone();
    one_missing.proofs.remove("subject_id");
    assert!(!sd.verify_disclosure(&committed, &one_missing).unwrap());

    let mut wrong_salt = proof.clone();
    wrong_salt
        .proofs
        .insert("statute_id".into(), format!("sdo1:{}", "00".repeat(32)));
    assert!(!sd.verify_disclosure(&committed, &wrong_salt).unwrap());

    let mut swapped = proof.clone();
    let a = swapped.proofs.get("statute_id").cloned();
    let b = swapped.proofs.get("subject_id").cloned();
    swapped
        .proofs
        .insert("statute_id".into(), b.unwrap_or_default());
    swapped
        .proofs
        .insert("subject_id".into(), a.unwrap_or_default());
    assert!(!sd.verify_disclosure(&committed, &swapped).unwrap());

    let mut garbage = proof.clone();
    garbage.proofs.insert("statute_id".into(), "abc".into());
    assert!(!sd.verify_disclosure(&committed, &garbage).unwrap());

    let mut wrong_value = proof.clone();
    wrong_value
        .revealed_fields
        .insert("statute_id".into(), "statute-999".into());
    assert!(!sd.verify_disclosure(&committed, &wrong_value).unwrap());

    let mut empty = proof;
    empty.revealed_fields.clear();
    empty.proofs.clear();
    assert!(!sd.verify_disclosure(&committed, &empty).unwrap());
}

#[test]
fn test_invalid_disclosure_verification() {
    let sd = sd();
    let record1 = create_test_record();
    let record2 = create_test_record();
    let mut committed1 = sd.commit_record(&record1);
    let mut committed2 = sd.commit_record(&record2);
    assert!(
        sd.disclose_fields(&record2, &mut committed1, &["statute_id"])
            .is_err()
    );
    let proof2 = sd
        .disclose_fields(&record2, &mut committed2, &["statute_id"])
        .unwrap();
    assert!(!sd.verify_disclosure(&committed1, &proof2).unwrap());
    // Moved to the other record id: the commitment binds the record id.
    let mut moved = proof2;
    moved.record_id = record1.id;
    assert!(!sd.verify_disclosure(&committed1, &moved).unwrap());
}

#[test]
fn test_create_redacted_record() {
    let sd = sd();
    let record = create_test_record();
    let mut committed = sd.commit_record(&record);
    let proof = sd
        .disclose_fields(&record, &mut committed, &["statute_id", "timestamp"])
        .unwrap();
    let redacted = sd.create_redacted_record(&proof);
    assert_eq!(redacted.record_id, record.id);
    assert_eq!(redacted.disclosed_fields.len(), 2);
    assert_eq!(redacted.redacted_field_count, 5);
}

#[test]
fn test_disclose_statistics() {
    let sd = sd();
    let records: Vec<AuditRecord> = (0..5).map(|_| create_test_record()).collect();
    let count_stat = sd
        .disclose_statistics(&records, StatisticType::Count)
        .unwrap();
    assert_eq!(count_stat.value, 5.0);
    assert!(count_stat.commitment.starts_with(TAG_PREFIX));
    assert!(sd.verify_statistic(&count_stat, &records).unwrap());

    let unique_statutes = sd
        .disclose_statistics(&records, StatisticType::UniqueStatutes)
        .unwrap();
    assert_eq!(unique_statutes.value, 1.0);
    assert!(sd.verify_statistic(&unique_statutes, &records).unwrap());
    let subjects = sd
        .disclose_statistics(&records, StatisticType::UniqueSubjects)
        .unwrap();
    assert_eq!(subjects.value, 5.0);
}

#[test]
fn statistic_tags_bind_value_records_and_key() {
    let sd = sd();
    let records: Vec<AuditRecord> = (0..3).map(|_| create_test_record()).collect();
    let stat = sd
        .disclose_statistics(&records, StatisticType::Count)
        .unwrap();
    let mut inflated = stat.clone();
    inflated.value = 4.0;
    assert!(!sd.verify_statistic(&inflated, &records).unwrap());
    assert!(!sd.verify_statistic(&stat, &records[..2]).unwrap());
    let mut others = records.clone();
    others[0] = create_test_record();
    assert!(!sd.verify_statistic(&stat, &others).unwrap());
    let other_key = SelectiveDisclosure::try_new(&[8; 32]).expect("key");
    assert!(!other_key.verify_statistic(&stat, &records).unwrap());
    let mut legacy = stat;
    legacy.commitment = "0123456789abcdef".into();
    assert!(!sd.verify_statistic(&legacy, &records).unwrap());
    // A tampered record is refused.
    let mut tampered = records;
    tampered[1].statute_id = "edited".into();
    assert!(
        sd.disclose_statistics(&tampered, StatisticType::Count)
            .is_err()
    );
}

#[test]
fn test_create_summary() {
    let sd = sd();
    let records: Vec<AuditRecord> = (0..3).map(|_| create_test_record()).collect();
    let summary = sd.create_summary(&records, &["statute_id", "event_type"]);
    assert_eq!(summary.total_records, 3);
    assert_eq!(summary.field_summaries.len(), 2);
    assert!(summary.field_summaries.contains_key("statute_id"));
    assert!(summary.commitment.starts_with(TAG_PREFIX));
    assert!(sd.verify_summary(&summary, &records).unwrap());
    let mut edited = summary.clone();
    if let Some(s) = edited.field_summaries.get_mut("statute_id") {
        s.unique_count = 3;
    }
    assert!(!sd.verify_summary(&edited, &records).unwrap());
    assert!(!sd.verify_summary(&summary, &records[..1]).unwrap());
}

#[test]
fn test_time_span_statistic() {
    let sd = sd();
    let mut records: Vec<AuditRecord> = (0..3).map(|_| create_test_record()).collect();
    let base = records[0].timestamp;
    for (i, r) in records.iter_mut().enumerate() {
        // Out of order on purpose: the span is max - min, not last - first.
        let offsets = [100, 0, 40];
        r.timestamp = base + chrono::Duration::seconds(offsets[i]);
        r.try_relink(None).expect("rehash");
    }
    let time_span = sd
        .disclose_statistics(&records, StatisticType::TimeSpan)
        .unwrap();
    assert_eq!(time_span.value, 100.0);
}

#[test]
fn test_empty_records_statistics() {
    let sd = sd();
    let records: Vec<AuditRecord> = vec![];
    let time_span = sd
        .disclose_statistics(&records, StatisticType::TimeSpan)
        .unwrap();
    assert_eq!(time_span.value, 0.0);
    assert!(sd.verify_statistic(&time_span, &records).unwrap());
}

#[test]
fn signed_disclosure_round_trip_and_rejections() {
    let record = create_test_record();
    let issuer = SigningKey::from_ed25519_seed(&[3; 32]).expect("key");
    let mut trust = TrustStore::new();
    trust
        .insert(issuer.public_key().clone(), Validity::unbounded())
        .expect("trust");
    let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);

    let signed = SelectiveDisclosure::sign_record(&record, &issuer).expect("sign");
    let disclosure = SelectiveDisclosure::disclose_signed(&signed, &["statute_id"]).expect("d");
    let seen =
        SelectiveDisclosure::verify_signed_disclosure(&disclosure, &trust, at).expect("verify");
    assert_eq!(seen.record_id, record.id);
    assert_eq!(seen.issuer, issuer.key_id());
    assert_eq!(seen.field_count, 7);
    assert_eq!(
        seen.fields.get("statute_id").map(String::as_str),
        Some("statute-123")
    );
    assert!(!seen.fields.contains_key("actor"));

    // Through the text form, unchanged.
    let parsed: Disclosure = disclosure.to_string().parse().expect("parse");
    assert!(SelectiveDisclosure::verify_signed_disclosure(&parsed, &trust, at).is_ok());

    // An untrusted issuer.
    let stranger = SigningKey::from_ed25519_seed(&[4; 32]).expect("key");
    let foreign = SelectiveDisclosure::sign_record(&record, &stranger).expect("sign");
    let d = SelectiveDisclosure::disclose_signed(&foreign, &["statute_id"]).expect("d");
    assert!(SelectiveDisclosure::verify_signed_disclosure(&d, &trust, at).is_err());

    // A disclosure of another record context does not verify here.
    let other = RecordBuilder::new("legalis/audit/other-context/v1")
        .and_then(|b| b.field("id", record.id.to_string().as_bytes()))
        .and_then(|b| b.build())
        .and_then(|c| c.sign(&issuer))
        .and_then(|s| s.disclose(&["id"]))
        .expect("other");
    assert!(SelectiveDisclosure::verify_signed_disclosure(&other, &trust, at).is_err());

    // Unknown field names and a tampered record are refused.
    assert!(SelectiveDisclosure::disclose_signed(&signed, &["password"]).is_err());
    let mut edited = record;
    edited.statute_id = "x".into();
    assert!(SelectiveDisclosure::sign_record(&edited, &issuer).is_err());
}
