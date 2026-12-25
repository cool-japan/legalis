use super::*;
use crate::{AuditTrail, EvaluatedCondition};
use chrono::TimeZone;
use std::collections::HashMap;

pub(crate) fn sample(n: usize) -> AuditRecord {
    let mut parameters = HashMap::new();
    parameters.insert("amount".to_string(), format!("{}", n * 10));
    let mut context = DecisionContext::default();
    context
        .attributes
        .insert("age".to_string(), (20 + n).to_string());
    context.evaluated_conditions.push(EvaluatedCondition {
        description: "age >= 18".into(),
        result: true,
        input_value: Some((20 + n).to_string()),
        threshold: Some("18".into()),
    });
    let mut r = AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "engine".into(),
        },
        format!("statute-{n}"),
        Uuid::from_u128(n as u128 + 1),
        context,
        DecisionResult::Deterministic {
            effect_applied: "approved".into(),
            parameters,
        },
        None,
    );
    r.id = Uuid::from_u128(0xA000 + n as u128);
    r.timestamp = Utc
        .with_ymd_and_hms(2026, 12, 24, 9, 0, 0)
        .single()
        .expect("time")
        + chrono::Duration::nanoseconds(123_456_789);
    r.relink(None);
    r
}

/// The 0.1.6 hash, as 0.1.6 computed it (serde_json of the result in the
/// map's current iteration order).
pub(crate) fn legacy_hash_v016(record: &AuditRecord) -> String {
    let data = format!(
        "{}{}{}{}{}{}",
        record.id,
        record.timestamp.timestamp(),
        record.statute_id,
        record.subject_id,
        record.previous_hash.as_deref().unwrap_or(""),
        serde_json::to_string(&record.result).expect("result json")
    );
    let mut h: u64 = 0;
    for b in data.bytes() {
        h = h.wrapping_mul(31).wrapping_add(u64::from(b));
    }
    format!("{h:x}")
}

/// A chain of `n` records hashed as 0.1.6 did.
pub(crate) fn legacy_chain(n: usize) -> Vec<AuditRecord> {
    let mut prev: Option<String> = None;
    (0..n)
        .map(|i| {
            let mut r = sample(i);
            r.previous_hash = prev.take();
            r.record_hash = legacy_hash_v016(&r);
            prev = Some(r.record_hash.clone());
            r
        })
        .collect()
}

fn current_chain(n: usize) -> Vec<AuditRecord> {
    let mut prev: Option<String> = None;
    (0..n)
        .map(|i| {
            let mut r = sample(i);
            r.try_relink(prev.take()).expect("hash");
            prev = Some(r.record_hash.clone());
            r
        })
        .collect()
}

#[test]
fn record_hash_is_sha256_over_the_documented_canonical_view() {
    let r = sample(1);
    assert!(r.record_hash.starts_with("sha256:"));
    assert_eq!(r.record_hash.len(), "sha256:".len() + 64);
    // Independent construction from a JSON value of every field.
    let view = serde_json::json!({
        "id": r.id,
        "timestamp": r.timestamp,
        "event_type": r.event_type,
        "actor": r.actor,
        "statute_id": r.statute_id,
        "subject_id": r.subject_id,
        "context": r.context,
        "result": r.result,
        "previous_hash": r.previous_hash,
    });
    let expected = canonical_digest_with(HashAlgorithm::Sha256, RECORD_HASH_DOMAIN, &view)
        .expect("digest")
        .to_string();
    assert_eq!(r.record_hash, expected);
    assert!(r.verify());
}

#[test]
fn editing_any_field_breaks_the_hash() {
    // 0.1.6 left event_type, actor and context out of the hash, so the first
    // three edits passed `verify` there.
    let base = sample(2);
    let mut edits: Vec<AuditRecord> = Vec::new();
    let mut r = base.clone();
    r.actor = Actor::User {
        user_id: "mallory".into(),
        role: "admin".into(),
    };
    edits.push(r);
    let mut r = base.clone();
    r.context.attributes.insert("age".into(), "17".into());
    edits.push(r);
    let mut r = base.clone();
    r.event_type = EventType::HumanOverride;
    edits.push(r);
    let mut r = base.clone();
    r.timestamp += chrono::Duration::nanoseconds(1);
    edits.push(r);
    let mut r = base.clone();
    r.statute_id.push('x');
    edits.push(r);
    let mut r = base.clone();
    r.previous_hash = Some("sha256:00".into());
    edits.push(r);
    for edited in edits {
        assert!(!edited.verify());
        assert!(matches!(
            edited.try_verify(),
            Err(AuditError::TamperDetected(_))
        ));
    }
}

#[test]
fn verify_chain_detects_reorder_removal_and_insertion() {
    let chain = current_chain(5);
    assert_eq!(verify_chain(&chain).expect("valid").records, 5);

    let mut reordered = chain.clone();
    reordered.swap(1, 2);
    assert!(matches!(
        verify_chain(&reordered),
        Err(AuditError::TamperDetected(_))
    ));

    let mut removed = chain.clone();
    removed.remove(2);
    assert!(verify_chain(&removed).is_err());

    let mut inserted = chain.clone();
    inserted.insert(3, sample(9));
    assert!(verify_chain(&inserted).is_err());
}

#[test]
fn trail_rejects_an_edited_actor() {
    let mut trail = AuditTrail::new();
    for i in 0..3 {
        trail.record(sample(i)).expect("record");
    }
    assert!(trail.verify_integrity().expect("valid"));
    let records = trail.query_by_statute("statute-1").expect("query");
    let mut tampered = records[0].clone();
    tampered.actor = Actor::External {
        system_id: "forged".into(),
    };
    assert!(tampered.try_verify().is_err());
}

#[test]
fn hash_formats_are_classified() {
    assert_eq!(
        record_hash_format(&sample(0).record_hash),
        RecordHashFormat::Current(HashAlgorithm::Sha256)
    );
    assert_eq!(record_hash_format("1a2b3c"), RecordHashFormat::LegacyV016);
    assert_eq!(record_hash_format("0"), RecordHashFormat::LegacyV016);
    assert_eq!(record_hash_format("01"), RecordHashFormat::Unrecognised);
    assert_eq!(record_hash_format(""), RecordHashFormat::Unrecognised);
    assert_eq!(
        record_hash_format("12345678901234567"),
        RecordHashFormat::Unrecognised
    );
    assert_eq!(record_hash_format("ABC"), RecordHashFormat::Unrecognised);
}

#[test]
fn legacy_records_are_not_verified_as_current() {
    let chain = legacy_chain(3);
    for r in &chain {
        assert!(!r.verify(), "a 0.1.6 hash must not pass verify()");
        let err = r.try_verify().expect_err("legacy");
        assert!(err.is_legacy_hash(), "{err}");
        assert!(r.verify_legacy_v016().expect("checkable"));
    }
    let err = verify_chain(&chain).expect_err("strict");
    assert!(err.is_legacy_hash());
    let report = verify_chain_legacy_v016(&chain).expect("legacy chain");
    assert_eq!(report.legacy_records, 3);
    assert_eq!(report.current_records, 0);
    assert!(!report.is_tamper_evident());
}

#[test]
fn legacy_check_finds_any_parameter_order() {
    let mut r = sample(0);
    let mut parameters = HashMap::new();
    for k in ["a", "b", "c", "d", "e"] {
        parameters.insert(k.to_string(), format!("value \"{k}\"\n"));
    }
    r.result = DecisionResult::Overridden {
        original_result: Box::new(DecisionResult::Deterministic {
            effect_applied: "deny".into(),
            parameters: parameters.clone(),
        }),
        new_result: Box::new(DecisionResult::Deterministic {
            effect_applied: "grant".into(),
            parameters,
        }),
        justification: "appeal".into(),
    };
    r.record_hash = legacy_hash_v016(&r);
    assert!(r.verify_legacy_v016().expect("checkable"));
    // The stored hash of another serialisation order also matches: write
    // the record with the maps in reverse order.
    let maps = {
        let mut m = Vec::new();
        collect_maps(&r.result, 0, &mut m).expect("maps");
        m
    };
    let reversed: Vec<Vec<usize>> = maps.iter().map(|m| (0..m.len()).rev().collect()).collect();
    let orders: Vec<&[usize]> = reversed.iter().map(Vec::as_slice).collect();
    let mut json = String::new();
    write_legacy_result(&r.result, &maps, &orders, &mut 0, &mut json).expect("json");
    let data = format!(
        "{}{}{}{}{}",
        r.id,
        r.timestamp.timestamp(),
        r.statute_id,
        r.subject_id,
        ""
    );
    let h = Polynomial(0).feed(&data).feed(&json).0;
    r.record_hash = format!("{h:x}");
    assert!(r.verify_legacy_v016().expect("checkable"));
    r.statute_id.push('!');
    assert!(!r.verify_legacy_v016().expect("checkable"));
}

#[test]
fn legacy_check_refuses_too_many_orderings() {
    let mut r = sample(0);
    let parameters: HashMap<String, String> =
        (0..9).map(|i| (format!("k{i}"), "v".to_string())).collect();
    r.result = DecisionResult::Deterministic {
        effect_applied: "x".into(),
        parameters,
    };
    r.record_hash = legacy_hash_v016(&r);
    assert!(matches!(
        r.verify_legacy_v016(),
        Err(AuditError::InvalidRecord(_))
    ));
}

#[test]
fn legacy_records_may_only_precede_current_ones() {
    let mut chain = legacy_chain(2);
    // A current record continuing a legacy chain is accepted.
    let mut next = sample(5);
    next.try_relink(Some(chain[1].record_hash.clone()))
        .expect("hash");
    chain.push(next.clone());
    let report = verify_chain_legacy_v016(&chain).expect("mixed chain");
    assert_eq!((report.legacy_records, report.current_records), (2, 1));

    // A legacy record after it is refused.
    let mut late = sample(6);
    late.previous_hash = Some(next.record_hash.clone());
    late.record_hash = legacy_hash_v016(&late);
    chain.push(late);
    assert!(matches!(
        verify_chain_legacy_v016(&chain),
        Err(AuditError::TamperDetected(_))
    ));
}

#[test]
fn migrate_chain_reseals_a_legacy_log_and_refuses_a_broken_one() {
    let chain = legacy_chain(4);
    let migration = migrate_chain(&chain).expect("migrate");
    assert_eq!(migration.report.records, 4);
    assert_eq!(migration.report.legacy_records, 4);
    assert_eq!(
        migration.report.old_head.as_deref(),
        Some(chain[3].record_hash.as_str())
    );
    let report = verify_chain(&migration.records).expect("current chain");
    assert_eq!(report.head, migration.report.new_head);
    for (old, new) in chain.iter().zip(&migration.records) {
        assert_eq!(old.id, new.id);
        assert_eq!(old.timestamp, new.timestamp);
        assert_eq!(old.statute_id, new.statute_id);
    }

    let mut broken = chain.clone();
    broken[2].statute_id = "edited".into();
    assert!(migrate_chain(&broken).is_err());
}

#[test]
fn migrating_a_current_chain_changes_nothing() {
    let chain = current_chain(3);
    let migration = migrate_chain(&chain).expect("migrate");
    for (a, b) in chain.iter().zip(&migration.records) {
        assert_eq!(a.record_hash, b.record_hash);
        assert_eq!(a.previous_hash, b.previous_hash);
    }
    assert_eq!(migration.report.legacy_records, 0);
}

#[test]
fn trail_migration_into_an_empty_trail() {
    let source = AuditTrail::with_storage(Box::new(LegacyStorage::new(legacy_chain(3))));
    let err = source.verify_integrity().expect_err("legacy trail");
    assert!(err.is_legacy_hash());
    let legacy = source.verify_integrity_legacy_v016().expect("legacy ok");
    assert_eq!(legacy.legacy_records, 3);

    let mut target = AuditTrail::new();
    let report = source.migrate_chain_into(&mut target).expect("migrate");
    assert_eq!(report.records, 3);
    assert!(target.verify_integrity().expect("current"));
    assert!(
        source.migrate_chain_into(&mut target).is_err(),
        "target not empty"
    );
}

/// A storage pre-filled with records as written (no relinking).
struct LegacyStorage(crate::storage::memory::MemoryStorage);

impl LegacyStorage {
    fn new(records: Vec<AuditRecord>) -> Self {
        use crate::storage::AuditStorage;
        let mut s = crate::storage::memory::MemoryStorage::new();
        let head = records.last().map(|r| r.record_hash.clone());
        for r in records {
            s.store(r).expect("store");
        }
        s.set_last_hash(head).expect("head");
        Self(s)
    }
}

impl crate::storage::AuditStorage for LegacyStorage {
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.0.store(record)
    }
    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.0.get(id)
    }
    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        self.0.get_all()
    }
    fn get_by_statute(&self, s: &str) -> AuditResult<Vec<AuditRecord>> {
        self.0.get_by_statute(s)
    }
    fn get_by_subject(&self, s: Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.0.get_by_subject(s)
    }
    fn get_by_time_range(
        &self,
        a: DateTime<Utc>,
        b: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        self.0.get_by_time_range(a, b)
    }
    fn count(&self) -> AuditResult<usize> {
        self.0.count()
    }
    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        self.0.get_last_hash()
    }
    fn set_last_hash(&mut self, h: Option<String>) -> AuditResult<()> {
        self.0.set_last_hash(h)
    }
}

#[test]
fn verify_integrity_detects_a_truncated_head() {
    use crate::storage::AuditStorage;
    let chain = current_chain(3);
    let mut storage = crate::storage::memory::MemoryStorage::new();
    for r in &chain[..2] {
        storage.store(r.clone()).expect("store");
    }
    // The head still names the removed third record.
    storage
        .set_last_hash(Some(chain[2].record_hash.clone()))
        .expect("head");
    let trail = AuditTrail::with_storage(Box::new(storage));
    assert!(matches!(
        trail.verify_integrity(),
        Err(AuditError::TamperDetected(_))
    ));
}
