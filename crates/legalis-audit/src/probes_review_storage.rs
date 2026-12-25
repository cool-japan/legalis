//! Regression tests for the storage defects found by the review of 0.1.7.
//! Every test was run against the code before the fix and failed there.

use crate::chain::tests::sample;
use crate::encryption::EncryptionKey;
use crate::integrity::parallel::CachedVerifier;
use crate::storage::AuditStorage;
use crate::storage::encrypted::EncryptedStorage;
use crate::storage::jsonl::JsonlStorage;
use crate::storage::memory::MemoryStorage;
use crate::storage::partitioned::{
    DatePartitionGranularity, PartitionStrategy, PartitionedConfig, PartitionedStorage,
};
use crate::storage::sqlite::SqliteStorage;
use crate::tenant::isolation::TenantScopedStorage;
use crate::tenant::{TenantContext, TenantId};
use crate::{AuditError, AuditRecord, AuditTrail};
use chrono::{DateTime, TimeZone, Utc};
use oxisql_core::Connection;
use oxisql_sqlite_compat::SqliteConnection;
use std::path::Path;

fn tampered<T: std::fmt::Debug>(result: crate::AuditResult<T>) -> bool {
    matches!(result, Err(AuditError::TamperDetected(_)))
}

fn chain(n: usize) -> Vec<AuditRecord> {
    let mut trail = AuditTrail::new();
    for i in 0..n {
        trail.record(sample(i)).expect("record");
    }
    trail
        .query(&crate::query::QueryBuilder::new())
        .expect("all")
}

/// Runs one statement on a database file, from outside the storage.
fn run_sql(path: &Path, sql: &str) {
    let (path, sql) = (path.to_string_lossy().into_owned(), sql.to_string());
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(async move {
                let conn = SqliteConnection::open(&path).await.expect("open");
                conn.execute(&sql, &[]).await.expect("statement");
            });
    })
    .join()
    .expect("sql");
}

const DELETE_LAST: &str = "DELETE FROM audit_records WHERE seq = 3";

#[test]
fn sql_append_does_not_erase_the_evidence_of_a_deleted_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.db");
    {
        let mut trail = AuditTrail::with_sqlite(&path).expect("open");
        for i in 0..3 {
            trail.record(sample(i)).expect("record");
        }
    }
    run_sql(&path, DELETE_LAST);
    {
        let mut trail = AuditTrail::with_sqlite(&path).expect("open");
        assert!(tampered(trail.verify_integrity()));
        assert!(tampered(trail.record(sample(9))));
        assert!(tampered(trail.verify_integrity()));
        assert_eq!(trail.try_count().expect("count"), 2);
    }
    let mut storage = SqliteStorage::new(&path).expect("open");
    assert!(tampered(storage.store(sample(9))));
}

#[test]
fn sql_store_leaves_evidence_of_a_deleted_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.db");
    {
        let mut storage = SqliteStorage::new(&path).expect("open");
        for record in chain(3) {
            storage.store(record).expect("store");
        }
        // Plain stores and appends mix.
        storage.append_linked(sample(7)).expect("append");
        let trail = AuditTrail::with_storage(Box::new(storage));
        assert!(trail.verify_integrity().expect("verify"));
    }
    run_sql(&path, "DELETE FROM audit_records WHERE seq = 4");
    let mut trail = AuditTrail::with_sqlite(&path).expect("open");
    assert!(tampered(trail.record(sample(9))));
}

fn tenant(id: &str) -> TenantContext {
    TenantContext::new(TenantId::new(id).expect("tenant"))
}

fn scoped<S: AuditStorage + 'static>(storage: S, id: &str) -> AuditTrail {
    AuditTrail::with_storage(Box::new(
        TenantScopedStorage::new(storage, tenant(id)).expect("scope"),
    ))
}

#[test]
fn sql_tenants_notice_a_deleted_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.db");
    {
        let mut a = scoped(SqliteStorage::new(&path).expect("open"), "a");
        a.record(sample(0)).expect("a0");
    }
    {
        let mut b = scoped(SqliteStorage::new(&path).expect("open"), "b");
        b.record(sample(1)).expect("b0");
    }
    {
        let mut a = scoped(SqliteStorage::new(&path).expect("open"), "a");
        a.record(sample(2)).expect("a1");
        assert!(a.verify_integrity().expect("verify"));
    }
    run_sql(&path, DELETE_LAST);
    for id in ["a", "b"] {
        let mut trail = scoped(SqliteStorage::new(&path).expect("open"), id);
        assert!(tampered(trail.record(sample(3))), "{id}");
        assert!(tampered(trail.verify_integrity()), "{id}");
    }
}

#[test]
fn sql_refuses_a_timestamp_it_could_not_read_back() {
    let mut trail = AuditTrail::with_storage(Box::new(SqliteStorage::in_memory().expect("open")));
    let year = |y: i32| {
        Utc.with_ymd_and_hms(y, 12, 31, 23, 59, 59)
            .single()
            .expect("time")
    };
    let mut good = sample(0);
    good.timestamp = year(9999);
    let id = trail.record(good).expect("year 9999");
    for time in [
        year(10_000),
        year(-1),
        DateTime::<Utc>::MAX_UTC,
        DateTime::<Utc>::MIN_UTC,
    ] {
        let mut bad = sample(1);
        bad.timestamp = time;
        assert!(
            matches!(trail.record(bad), Err(AuditError::InvalidRecord(_))),
            "{time}"
        );
    }
    assert_eq!(trail.get(id).expect("get").timestamp, year(9999));
    assert_eq!(trail.try_count().expect("count"), 1);
    assert!(trail.verify_integrity().expect("verify"));
}

#[test]
fn two_writers_of_one_tenant_form_one_chain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.jsonl");
    let open = || JsonlStorage::new(&path).expect("open");
    let mut first = scoped(open(), "a");
    let mut second = scoped(open(), "a");
    let mut other = scoped(open(), "b");
    for i in 0..3 {
        first.record(sample(3 * i)).expect("first");
        other.record(sample(3 * i + 1)).expect("other");
        second.record(sample(3 * i + 2)).expect("second");
    }
    // The last writer has seen everything; the others see a valid prefix.
    for trail in [&first, &second, &other] {
        assert!(trail.verify_integrity().expect("verify"));
    }
    assert_eq!(second.try_count().expect("count"), 6);
    let fresh = scoped(open(), "a");
    assert_eq!(fresh.try_count().expect("count"), 6);
    assert!(fresh.verify_integrity().expect("verify"));

    let memory = MemoryStorage::new();
    let mut one = scoped(memory.clone(), "a");
    let mut two = scoped(memory.clone(), "a");
    one.record(sample(0)).expect("one");
    two.record(sample(1)).expect("two");
    one.record(sample(2)).expect("one");
    assert!(one.verify_integrity().expect("verify"));
    assert!(two.verify_integrity().expect("verify"));
}

#[test]
fn a_tenant_notices_that_its_newest_records_vanished() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.jsonl");
    let mut trail = scoped(JsonlStorage::new(&path).expect("open"), "a");
    for i in 0..3 {
        trail.record(sample(i)).expect("record");
    }
    let text = std::fs::read_to_string(&path).expect("read");
    let kept: String = text.lines().take(2).map(|l| format!("{l}\n")).collect();
    std::fs::write(&path, kept).expect("write");
    assert!(tampered(trail.record(sample(9))));
}

#[test]
fn a_tenant_append_is_refused_when_its_head_may_be_unreadable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.jsonl");
    scoped(JsonlStorage::new(&path).expect("open"), "a")
        .record(sample(0))
        .expect("a");
    let mut text = std::fs::read_to_string(&path).expect("read");
    text.push_str("{damaged\n");
    std::fs::write(&path, &text).expect("write");
    // Another tenant's record after the damaged line does not make the
    // damaged one harmless for tenant a.
    let mut record = chain(1).remove(0);
    record
        .context
        .metadata
        .insert(crate::tenant::TENANT_METADATA_KEY.into(), "b".into());
    record.relink(None);
    text.push_str(&serde_json::to_string(&record).expect("json"));
    text.push('\n');
    std::fs::write(&path, &text).expect("write");
    let mut trail = scoped(JsonlStorage::new(&path).expect("open"), "a");
    assert!(trail.record(sample(1)).is_err());
}

fn key_of(byte: u8) -> EncryptionKey {
    use base64::Engine;
    let text = base64::engine::general_purpose::STANDARD.encode([byte; 32]);
    EncryptionKey::from_base64(&text).expect("key")
}

fn key() -> EncryptionKey {
    key_of(7)
}

#[test]
fn an_encrypted_restore_continues_the_chain() {
    let mut source = EncryptedStorage::new(key());
    for i in 0..3 {
        source.append_linked(sample(i)).expect("append");
    }
    let exported = source.export_encrypted().expect("export");
    let mut restored = EncryptedStorage::new(key());
    restored.import_encrypted(exported.clone()).expect("import");
    assert_eq!(
        restored.get_last_hash().expect("head"),
        source.get_last_hash().expect("head")
    );
    restored.append_linked(sample(3)).expect("append");
    let trail = AuditTrail::with_storage(Box::new(restored));
    assert!(trail.verify_integrity().expect("verify"));
    assert_eq!(trail.try_count().expect("count"), 4);

    // All or nothing: a gap, an unreadable record, a wrong key, a second
    // import.
    let mut gap = exported.clone();
    gap.remove(1);
    let mut damaged = exported.clone();
    damaged[2].record_id = uuid::Uuid::from_u128(1).to_string();
    let mut no_id = exported.clone();
    no_id[2].record_id = "x".into();
    for bad in [gap, damaged, no_id, exported[1..].to_vec()] {
        let mut target = EncryptedStorage::new(key());
        assert!(target.import_encrypted(bad).is_err());
        assert_eq!(target.count().expect("count"), 0);
        assert_eq!(target.get_last_hash().expect("head"), None);
    }
    let mut other = EncryptedStorage::new(key_of(8));
    assert!(other.import_encrypted(exported.clone()).is_err());
    let mut twice = EncryptedStorage::new(key());
    twice.import_encrypted(exported.clone()).expect("import");
    assert!(twice.import_encrypted(exported).is_err());
    assert_eq!(twice.count().expect("count"), 3);
}

#[test]
fn an_encrypted_record_is_never_replaced() {
    let mut storage = EncryptedStorage::new(key());
    let first = storage.append_linked(sample(0)).expect("append");
    let mut again = sample(1);
    again.id = first.id;
    assert!(storage.append_linked(again.clone()).is_err());
    assert!(storage.store(again).is_err());
    assert_eq!(
        storage.get(first.id).expect("get").record_hash,
        first.record_hash
    );
    assert_eq!(
        storage.get_last_hash().expect("head"),
        Some(first.record_hash)
    );
    let trail = AuditTrail::with_storage(Box::new(storage));
    assert!(trail.verify_integrity().expect("verify"));
}

fn partitioned(dir: &Path, strategy: PartitionStrategy) -> PartitionedStorage {
    PartitionedStorage::new(PartitionedConfig::new(dir.to_path_buf(), strategy)).expect("open")
}

/// A record of month `n % 4` in the jurisdiction `place`.
fn placed(n: usize, place: &str) -> AuditRecord {
    let mut r = sample(n);
    r.timestamp = Utc
        .with_ymd_and_hms(2026, 4 - n as u32 % 4, 1, 0, 0, 0)
        .single()
        .expect("time");
    r.context
        .metadata
        .insert("jurisdiction".into(), place.into());
    r
}

#[test]
fn partitions_keep_the_chain_order_and_survive_a_reopen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let both = PartitionStrategy::ByDateAndJurisdiction(DatePartitionGranularity::Monthly);
    let mut ids = Vec::new();
    {
        let mut trail = AuditTrail::with_storage(Box::new(partitioned(dir.path(), both.clone())));
        for n in 0..12 {
            // The timestamps go backwards across the partitions.
            ids.push(
                trail
                    .record(placed(n, ["JP", "jp", "US"][n % 3]))
                    .expect("record"),
            );
        }
        assert!(trail.verify_integrity().expect("verify"));
    }
    let mut storage = partitioned(dir.path(), both.clone());
    let all = storage.get_all().expect("all");
    assert_eq!(all.iter().map(|r| r.id).collect::<Vec<_>>(), ids);
    assert_eq!(storage.count().expect("count"), 12);
    assert_eq!(
        storage.get_last_hash().expect("head"),
        all.last().map(|r| r.record_hash.clone())
    );
    storage.append_linked(placed(12, "JP")).expect("append");
    let trail = AuditTrail::with_storage(Box::new(partitioned(dir.path(), both)));
    assert!(trail.verify_integrity().expect("verify"));
    assert_eq!(trail.try_count().expect("count"), 13);
}

#[test]
fn a_hostile_jurisdiction_stays_in_the_partition_directory() {
    let base = tempfile::tempdir().expect("tempdir");
    let dir = base.path().join("partitions");
    let names = ["../escaped", "/etc/x", "a/b", "a\\b", "", "..", "C:x"];
    {
        let mut storage = partitioned(&dir, PartitionStrategy::ByJurisdiction);
        for (n, name) in (0..).zip(names) {
            storage.append_linked(placed(n, name)).expect("append");
        }
    }
    assert_eq!(std::fs::read_dir(base.path()).expect("dir").count(), 1);
    let storage = partitioned(&dir, PartitionStrategy::ByJurisdiction);
    let mut keys = storage.list_partitions();
    keys.sort();
    let mut expected = names.map(String::from).to_vec();
    expected.sort();
    assert_eq!(keys, expected);
}

#[test]
fn weekly_partitions_use_the_iso_week_year() {
    let dir = tempfile::tempdir().expect("tempdir");
    let weekly = PartitionStrategy::ByDate(DatePartitionGranularity::Weekly);
    let mut storage = partitioned(dir.path(), weekly);
    let mut r = sample(0);
    // Friday 1 January 2027 is in week 53 of 2026.
    r.timestamp = Utc
        .with_ymd_and_hms(2027, 1, 1, 0, 0, 0)
        .single()
        .expect("t");
    storage.append_linked(r).expect("append");
    assert_eq!(storage.list_partitions(), ["2026-W53"]);
}

#[test]
fn the_fast_checks_include_faults_and_the_head() {
    let checks: [fn(&AuditTrail) -> crate::AuditResult<bool>; 3] = [
        AuditTrail::verify_integrity,
        AuditTrail::verify_integrity_parallel,
        |t| t.verify_integrity_sampled(1.0),
    ];
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.jsonl");
    let mut trail = AuditTrail::with_jsonl_file(&path).expect("open");
    for i in 0..3 {
        trail.record(sample(i)).expect("record");
    }
    let intact = std::fs::read_to_string(&path).expect("read");
    for damage in ["{damaged\n", "{\"torn\":"] {
        std::fs::write(&path, format!("{intact}{damage}")).expect("write");
        let trail = AuditTrail::with_jsonl_file(&path).expect("open");
        for check in checks {
            assert!(tampered(check(&trail)), "{damage}");
        }
    }
    // A recorded head that is not the last record.
    let mut storage = MemoryStorage::new();
    for i in 0..3 {
        storage.append_linked(sample(i)).expect("append");
    }
    storage
        .set_last_hash(Some("sha256:other".into()))
        .expect("set");
    let trail = AuditTrail::with_storage(Box::new(storage));
    for check in checks {
        assert!(tampered(check(&trail)));
    }
    // A recorded head over an empty trail.
    let mut empty = MemoryStorage::new();
    empty
        .set_last_hash(Some("sha256:other".into()))
        .expect("set");
    let trail = AuditTrail::with_storage(Box::new(empty));
    for check in checks {
        assert!(tampered(check(&trail)));
    }
}

#[test]
fn the_cached_verifier_notices_a_changed_base() {
    let long = chain(12);
    let verified = |n: usize| {
        let mut verifier = CachedVerifier::new();
        verifier.verify_incremental(&long[..n]).expect("verify");
        verifier
    };
    assert!(verified(5).verify_incremental(&long).is_ok());

    // Another valid trail, of the same length and longer.
    let other = {
        let mut trail = AuditTrail::new();
        for i in 0..12 {
            let mut r = sample(i);
            r.statute_id = "other".into();
            trail.record(r).expect("record");
        }
        trail
            .query(&crate::query::QueryBuilder::new())
            .expect("all")
    };
    assert!(tampered(verified(5).verify_incremental(&other[..5])));
    assert!(tampered(verified(5).verify_incremental(&other)));
    // Shorter input, also after a failure.
    let mut verifier = verified(5);
    assert!(tampered(verifier.verify_incremental(&long[..4])));
    assert!(tampered(verifier.verify_incremental(&[])));
    assert!(tampered(verifier.verify_incremental(&other)));
    assert!(verifier.verify_incremental(&long).is_ok());
    // An old record changed, with and without new records.
    for index in [0, 2, 4] {
        for n in [5, 12] {
            let mut changed = long[..n].to_vec();
            changed[index].statute_id = "changed".into();
            assert!(tampered(verified(5).verify_incremental(&changed)));
        }
    }
    // After a reset another trail is fine.
    let mut verifier = verified(5);
    verifier.reset();
    assert!(verifier.verify_incremental(&other).is_ok());
}
/// Found while testing the refusals above: `ROLLBACK` made the SQLite engine
/// drop committed records, or ignore every later write without an error.
#[test]
fn a_refused_sql_append_leaves_the_committed_records() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.db");
    let mut unstorable = sample(9);
    unstorable.timestamp = DateTime::<Utc>::MAX_UTC;
    for i in 0..3 {
        // The first append on a connection, and one after a write.
        let mut storage = SqliteStorage::new(&path).expect("open");
        for n in [2 * i, 2 * i + 1] {
            assert!(storage.append_linked(unstorable.clone()).is_err());
            assert_eq!(storage.count().expect("count"), n);
            storage.append_linked(sample(n)).expect("append");
            assert!(storage.append_linked(unstorable.clone()).is_err());
            assert!(storage.append_linked(sample(n)).is_err(), "duplicate");
            assert!(storage.store(sample(0)).is_err(), "duplicate");
            assert_eq!(storage.count().expect("count"), n + 1);
        }
    }
    // A database of a newer release is refused without a change to it.
    run_sql(
        &path,
        "INSERT INTO audit_schema_version (version, applied_at) VALUES (99, 0)",
    );
    assert!(SqliteStorage::new(&path).is_err());
    run_sql(&path, "DELETE FROM audit_schema_version WHERE version = 99");
    let trail = AuditTrail::with_sqlite(&path).expect("open");
    assert_eq!(trail.try_count().expect("count"), 6);
    assert!(trail.verify_integrity().expect("verify"));
}
