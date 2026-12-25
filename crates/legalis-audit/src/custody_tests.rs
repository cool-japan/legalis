use super::*;
use chrono::TimeZone;
use legalis_crypto::sign::{SigningKey, Validity};

fn create_test_handler(id: &str) -> CustodyHandler {
    CustodyHandler {
        id: id.to_string(),
        name: format!("Handler {}", id),
        role: "Investigator".to_string(),
        organization: "Test Org".to_string(),
    }
}

fn t(minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 9, minute, 0)
        .single()
        .expect("time")
}

fn at() -> SystemTime {
    SystemTime::from(t(59))
}

fn record_at(audit_id: Uuid, event: CustodyEvent, handler: &str, minute: u32) -> CustodyRecord {
    CustodyRecord::new_at(
        audit_id,
        event,
        create_test_handler(handler),
        format!("Room {minute}"),
        Some(format!("note {minute}")),
        None,
        t(minute),
    )
}

fn keys() -> (SigningKey, SigningKey, CustodianKeys) {
    let k1 = SigningKey::from_ed25519_seed(&[1; 32]).expect("key");
    let k2 = SigningKey::from_ed25519_seed(&[2; 32]).expect("key");
    let mut keys = CustodianKeys::new();
    keys.register("H001", k1.public_key().clone(), Validity::unbounded())
        .expect("register");
    keys.register("H002", k2.public_key().clone(), Validity::unbounded())
        .expect("register");
    (k1, k2, keys)
}

fn signed_chain() -> (CustodyManager, Uuid, CustodianKeys) {
    let (k1, k2, keys) = keys();
    let audit_id = Uuid::from_u128(7);
    let mut manager = CustodyManager::new();
    manager
        .add_signed_custody_record(
            audit_id,
            CustodyEvent::Collected,
            create_test_handler("H001"),
            "Room A".into(),
            None,
            t(1),
            &k1,
        )
        .expect("first");
    manager
        .add_signed_custody_record(
            audit_id,
            CustodyEvent::Transferred,
            create_test_handler("H002"),
            "Lab B".into(),
            Some("sealed bag 4".into()),
            t(2),
            &k2,
        )
        .expect("second");
    (manager, audit_id, keys)
}

#[test]
fn test_custody_record_creation() {
    let audit_id = Uuid::new_v4();
    let handler = create_test_handler("H001");
    let record = CustodyRecord::new(
        audit_id,
        CustodyEvent::Collected,
        handler,
        "Evidence Room A".to_string(),
        Some("Initial collection".to_string()),
        None,
    );

    assert_eq!(record.audit_record_id, audit_id);
    assert!(record.verify());
    assert!(record.record_hash.starts_with(CUSTODY_HASH_PREFIX));
}

#[test]
fn record_hash_is_the_canonical_digest_of_every_field() {
    let record = record_at(Uuid::from_u128(3), CustodyEvent::Examined, "H001", 4);
    // Built independently of the module's private view type.
    let expected = canonical_digest(
        "legalis/audit/custody-record/v1",
        &serde_json::json!({
            "id": record.id,
            "audit_record_id": record.audit_record_id,
            "timestamp": record.timestamp,
            "event": "Examined",
            "handler": {
                "id": "H001",
                "name": "Handler H001",
                "role": "Investigator",
                "organization": "Test Org",
            },
            "location": "Room 4",
            "notes": "note 4",
            "previous_hash": null,
        }),
    )
    .expect("digest");
    assert_eq!(record.record_hash, format!("sha256:{}", expected.to_hex()));
}

type Edit = Box<dyn Fn(&mut CustodyRecord)>;

#[test]
fn changing_any_field_fails_verification() {
    let base = record_at(Uuid::from_u128(3), CustodyEvent::Collected, "H001", 4);
    let edits: Vec<(&str, Edit)> = vec![
        ("location", Box::new(|r| r.location = "Room Z".into())),
        ("notes", Box::new(|r| r.notes = None)),
        (
            "handler name",
            Box::new(|r| r.handler.name = "Mallory".into()),
        ),
        (
            "handler role",
            Box::new(|r| r.handler.role = "Clerk".into()),
        ),
        (
            "organization",
            Box::new(|r| r.handler.organization = "Other".into()),
        ),
        ("handler id", Box::new(|r| r.handler.id = "H999".into())),
        ("event", Box::new(|r| r.event = CustodyEvent::Disposed)),
        (
            "timestamp",
            Box::new(|r| r.timestamp += chrono::Duration::nanoseconds(1)),
        ),
        (
            "audit record",
            Box::new(|r| r.audit_record_id = Uuid::nil()),
        ),
        ("previous", Box::new(|r| r.previous_hash = Some("x".into()))),
    ];
    for (name, edit) in edits {
        let mut r = base.clone();
        edit(&mut r);
        assert!(!r.verify(), "{name} edit verified");
        assert!(
            matches!(r.try_verify(), Err(AuditError::TamperDetected(_))),
            "{name}"
        );
    }
}

#[test]
fn test_custody_chain() {
    let audit_id = Uuid::new_v4();
    let mut chain = CustodyChain::new(audit_id);
    chain
        .add_record(record_at(audit_id, CustodyEvent::Collected, "H001", 1))
        .unwrap();
    chain
        .add_record(record_at(audit_id, CustodyEvent::Transferred, "H002", 2))
        .unwrap();

    assert_eq!(chain.records.len(), 2);
    assert_eq!(
        chain.records[1].previous_hash.as_deref(),
        Some(chain.records[0].record_hash.as_str())
    );
    assert!(chain.verify_integrity().unwrap());
}

#[test]
fn edited_location_in_a_chain_is_detected() {
    let audit_id = Uuid::new_v4();
    let mut chain = CustodyChain::new(audit_id);
    chain
        .add_record(record_at(audit_id, CustodyEvent::Collected, "H001", 1))
        .unwrap();
    chain
        .add_record(record_at(audit_id, CustodyEvent::Transferred, "H002", 2))
        .unwrap();
    chain.records[0].location = "Somewhere else".into();
    assert!(matches!(
        chain.verify_integrity(),
        Err(AuditError::TamperDetected(_))
    ));
}

#[test]
fn removed_and_reordered_records_are_detected() {
    let audit_id = Uuid::new_v4();
    let mut chain = CustodyChain::new(audit_id);
    for (i, h) in ["H001", "H002", "H001"].iter().enumerate() {
        chain
            .add_record(record_at(
                audit_id,
                CustodyEvent::Examined,
                h,
                u32::try_from(i).unwrap_or(0),
            ))
            .unwrap();
    }
    let mut removed = chain.clone();
    removed.records.remove(1);
    assert!(removed.verify_integrity().is_err());
    let mut swapped = chain.clone();
    swapped.records.swap(1, 2);
    assert!(swapped.verify_integrity().is_err());
    let mut foreign = chain;
    foreign.records[2].audit_record_id = Uuid::nil();
    assert!(foreign.verify_integrity().is_err());
}

#[test]
fn add_record_refuses_another_audit_record_and_time_going_back() {
    let audit_id = Uuid::new_v4();
    let mut chain = CustodyChain::new(audit_id);
    assert!(
        chain
            .add_record(record_at(Uuid::nil(), CustodyEvent::Collected, "H001", 1))
            .is_err()
    );
    chain
        .add_record(record_at(audit_id, CustodyEvent::Collected, "H001", 5))
        .unwrap();
    assert!(
        chain
            .add_record(record_at(audit_id, CustodyEvent::Examined, "H001", 4))
            .is_err()
    );
}

#[test]
fn garbage_signature_is_rejected() {
    let audit_id = Uuid::new_v4();
    let mut chain = CustodyChain::new(audit_id);
    let mut record = record_at(audit_id, CustodyEvent::Collected, "H001", 1);
    record.sign("not a signature".into());
    chain.records.push(record.clone());
    assert!(matches!(
        chain.verify_integrity(),
        Err(AuditError::TamperDetected(_))
    ));
    // A signed record that does not link to the head is refused by add_record.
    let mut chain = CustodyChain::new(audit_id);
    chain
        .add_record(record_at(audit_id, CustodyEvent::Collected, "H001", 1))
        .unwrap();
    assert!(chain.add_record(record).is_err());
}

#[test]
fn signed_chain_verifies_with_the_handlers_keys() {
    let (manager, audit_id, keys) = signed_chain();
    let chain = manager.get_chain(audit_id).expect("chain");
    let (k1, k2, _) = self::keys();
    assert_eq!(
        chain.verify_integrity_with(&keys, at()).expect("verify"),
        vec![k1.key_id(), k2.key_id()]
    );
    manager.verify_all_with(&keys, at()).expect("all");
    assert!(chain.verify_integrity().expect("plain"));
}

#[test]
fn bad_signatures_fail_integrity() {
    let (manager, audit_id, keys) = signed_chain();
    let chain = manager.get_chain(audit_id).expect("chain").clone();

    // A signature by another handler's key, copied onto the record.
    let mut swapped = chain.clone();
    let mut forged = swapped.records[0].clone();
    let (_, k2, _) = self::keys();
    forged.sign_with(&k2).expect("sign");
    swapped.records[0].signature = forged.signature;
    assert!(matches!(
        swapped.verify_integrity_with(&keys, at()),
        Err(AuditError::TamperDetected(_))
    ));

    // The signature of record 1 moved onto record 0.
    let mut moved = chain.clone();
    moved.records[0].signature = moved.records[1].signature.clone();
    assert!(moved.verify_integrity_with(&keys, at()).is_err());

    // An unsigned record.
    let mut unsigned = chain.clone();
    unsigned.records[1].signature = None;
    assert!(unsigned.verify_integrity().is_ok());
    assert!(matches!(
        unsigned.verify_integrity_with(&keys, at()),
        Err(AuditError::TamperDetected(_))
    ));

    // An unknown key and a revoked key.
    let stranger = SigningKey::from_ed25519_seed(&[9; 32]).expect("key");
    let mut unknown = chain.clone();
    let mut r = unknown.records[1].clone();
    r.sign_with(&stranger).expect("sign");
    unknown.records[1] = r;
    assert!(unknown.verify_integrity_with(&keys, at()).is_err());
    let mut revoked = keys.clone();
    revoked
        .revoke("H002", SystemTime::from(t(30)))
        .expect("revoke");
    assert!(chain.verify_integrity_with(&revoked, at()).is_err());
    assert!(
        chain
            .verify_integrity_with(&revoked, SystemTime::from(t(10)))
            .is_ok()
    );
}

#[test]
fn legacy_chain_is_reported_and_migrated() {
    let audit_id = Uuid::from_u128(5);
    let mut chain = CustodyChain::new(audit_id);
    let mut previous = None;
    for minute in [1, 2] {
        let mut r = record_at(audit_id, CustodyEvent::Examined, "H001", minute);
        r.previous_hash = previous.clone();
        r.record_hash = r.legacy_v016_hash();
        previous = Some(r.record_hash.clone());
        chain.records.push(r);
    }
    // The 0.1.6 hash, recomputed here from its 0.1.6 definition
    // ("{id}{audit}{secs}{event:?}{handler}{prev}", h = h * 31 + byte).
    let first = &chain.records[0];
    let input = format!(
        "{}{}{}Examined{}",
        first.id,
        first.audit_record_id,
        first.timestamp.timestamp(),
        "H001"
    );
    let mut h: u64 = 0;
    for b in input.bytes() {
        h = h.wrapping_mul(31).wrapping_add(u64::from(b));
    }
    assert_eq!(first.record_hash, format!("{h:x}"));
    assert!(first.verify_legacy_v016());
    let err = chain.verify_integrity().expect_err("legacy");
    assert!(err.is_legacy_hash(), "{err}");
    assert_eq!(chain.migrate_v016().expect("migrate"), 2);
    assert!(chain.verify_integrity().expect("verifies"));
    assert!(chain.migrate_v016().is_err());
}

#[test]
fn test_custody_manager() {
    let mut manager = CustodyManager::new();
    let audit_id = Uuid::new_v4();

    manager.init_chain(audit_id);

    let record_id = manager
        .add_custody_record(
            audit_id,
            CustodyEvent::Collected,
            create_test_handler("H001"),
            "Evidence Room".to_string(),
            None,
        )
        .unwrap();

    assert!(record_id != Uuid::nil());

    let chain = manager.get_chain(audit_id).unwrap();
    assert_eq!(chain.records.len(), 1);
    assert!(manager.verify_all().unwrap());
}

#[test]
fn test_custody_timeline() {
    let audit_id = Uuid::new_v4();
    let mut chain = CustodyChain::new(audit_id);
    chain
        .add_record(record_at(audit_id, CustodyEvent::Collected, "H001", 1))
        .unwrap();
    chain
        .add_record(record_at(audit_id, CustodyEvent::Transferred, "H002", 2))
        .unwrap();

    let timeline = chain.timeline();
    assert_eq!(timeline.len(), 2);
    assert_eq!(timeline[0].event, "Collected");
    assert_eq!(timeline[1].event, "Transferred");
    assert_eq!(chain.custody_duration(), Some(chrono::Duration::minutes(1)));
}

#[test]
fn test_custody_handlers() {
    let audit_id = Uuid::new_v4();
    let mut chain = CustodyChain::new(audit_id);
    chain
        .add_record(record_at(audit_id, CustodyEvent::Collected, "H001", 1))
        .unwrap();
    chain
        .add_record(record_at(audit_id, CustodyEvent::Transferred, "H002", 2))
        .unwrap();
    assert_eq!(chain.handlers().len(), 2);
}

#[test]
fn test_custody_status() {
    let audit_id = Uuid::new_v4();
    let mut chain = CustodyChain::new(audit_id);
    assert_eq!(chain.status, CustodyStatus::InCustody);
    chain
        .add_record(record_at(audit_id, CustodyEvent::Sealed, "H001", 1))
        .unwrap();
    assert_eq!(chain.status, CustodyStatus::Sealed);
}

#[test]
fn test_custody_report() {
    let mut manager = CustodyManager::new();

    let audit_id1 = Uuid::new_v4();
    manager
        .add_custody_record(
            audit_id1,
            CustodyEvent::Collected,
            create_test_handler("H001"),
            "Room A".to_string(),
            None,
        )
        .unwrap();

    let audit_id2 = Uuid::new_v4();
    manager
        .add_custody_record(
            audit_id2,
            CustodyEvent::Sealed,
            create_test_handler("H002"),
            "Room B".to_string(),
            None,
        )
        .unwrap();

    let report = manager.generate_report();
    assert_eq!(report.total_chains, 2);
    assert_eq!(report.total_custody_records, 2);
    assert_eq!(report.chains_in_custody, 1);
    assert_eq!(report.chains_sealed, 1);
}
