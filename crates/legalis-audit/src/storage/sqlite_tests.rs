use super::*;
use crate::chain::tests::legacy_chain;
use crate::storage::AuditStorage;
use crate::storage::sql::conformance;
use crate::{AuditError, AuditTrail};
use oxisql_core::Connection;

fn statute_count(trail: &AuditTrail) -> usize {
    trail
        .query_by_statute("statute-0")
        .map(|v| v.len())
        .unwrap_or(0)
}

#[test]
fn in_memory_round_trip_keeps_order_precision_and_chain() {
    let storage = SqliteStorage::in_memory().expect("open");
    assert_eq!(storage.schema_version().expect("version"), 2);
    conformance::round_trip(AuditTrail::with_storage(Box::new(storage)), &statute_count);
}

#[test]
fn file_round_trip_survives_reopen() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("audit.db");
    {
        let trail = AuditTrail::with_sqlite(&path).expect("open");
        conformance::round_trip(trail, &statute_count);
    }
    let trail = AuditTrail::with_sqlite(&path).expect("reopen");
    assert_eq!(trail.try_count().expect("count"), 6);
    assert!(trail.verify_integrity().expect("chain after reopen"));
}

#[test]
fn head_methods_round_trip() {
    let mut storage = SqliteStorage::in_memory().expect("open");
    conformance::head_round_trip(&mut storage);
}

#[test]
fn missing_record_is_record_not_found() {
    let storage = SqliteStorage::in_memory().expect("open");
    let id = Uuid::from_u128(42);
    assert!(matches!(storage.get(id), Err(AuditError::RecordNotFound(x)) if x == id));
}

#[tokio::test(flavor = "current_thread")]
async fn usable_and_droppable_inside_a_current_thread_runtime() {
    // 0.1.6 panicked here: "Cannot start a runtime from within a runtime".
    let mut trail = AuditTrail::with_storage(Box::new(
        SqliteStorage::in_memory().expect("open in runtime"),
    ));
    trail.record(conformance::record(1)).expect("record");
    assert!(trail.verify_integrity().expect("verify"));
    drop(trail);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usable_and_droppable_inside_a_multi_thread_runtime() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let mut trail = AuditTrail::with_sqlite(dir.path().join("mt.db")).expect("open in runtime");
    trail.record(conformance::record(1)).expect("record");
    trail.record(conformance::record(2)).expect("record");
    assert_eq!(trail.try_count().expect("count"), 2);
    drop(trail);
}

#[test]
fn a_016_database_is_upgraded_and_ordered_by_its_chain() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("v016.db");
    let chain = legacy_chain(4);
    // Write the database as 0.1.6 did: its schema, seconds only, no version
    // table, and rows inserted in an order that is not the chain order (all
    // in the same second, so the timestamp cannot tell them apart).
    let path_text = path.to_string_lossy().into_owned();
    let rows = chain.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async move {
            let conn = SqliteConnection::open(&path_text).await.expect("open");
            for statement in [
                "CREATE TABLE audit_records (id TEXT PRIMARY KEY, timestamp INTEGER NOT NULL, \
                 event_type TEXT NOT NULL, actor TEXT NOT NULL, statute_id TEXT NOT NULL, \
                 subject_id TEXT NOT NULL, context TEXT NOT NULL, result TEXT NOT NULL, \
                 previous_hash TEXT, record_hash TEXT NOT NULL)",
                "CREATE TABLE metadata (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            ] {
                conn.execute(statement, &[]).await.expect("schema");
            }
            for i in [2usize, 0, 3, 1] {
                let r = &rows[i];
                conn.execute(
                    "INSERT INTO audit_records VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                    &[
                        &r.id.to_string(),
                        &r.timestamp.timestamp(),
                        &serde_json::to_string(&r.event_type).expect("json"),
                        &serde_json::to_string(&r.actor).expect("json"),
                        &r.statute_id,
                        &r.subject_id.to_string(),
                        &serde_json::to_string(&r.context).expect("json"),
                        &serde_json::to_string(&r.result).expect("json"),
                        &r.previous_hash,
                        &r.record_hash,
                    ],
                )
                .await
                .expect("insert");
            }
            conn.execute(
                "INSERT INTO metadata (key, value) VALUES ('last_hash', $1)",
                &[&rows[3].record_hash],
            )
            .await
            .expect("head");
        });
    })
    .join()
    .expect("writer");

    let storage = SqliteStorage::new(&path).expect("upgrade");
    assert_eq!(storage.schema_version().expect("version"), 2);
    let ids: Vec<Uuid> = storage
        .get_all()
        .expect("all")
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, chain.iter().map(|r| r.id).collect::<Vec<_>>());
    let mut trail = AuditTrail::with_storage(Box::new(storage));
    assert!(
        trail
            .verify_integrity()
            .expect_err("legacy")
            .is_legacy_hash()
    );
    let report = trail.verify_integrity_legacy_v016().expect("legacy chain");
    assert_eq!(report.legacy_records, 4);
    trail
        .record(conformance::record(7))
        .expect("append after upgrade");
    let report = trail.verify_integrity_legacy_v016().expect("mixed chain");
    assert_eq!((report.legacy_records, report.current_records), (4, 1));
}
