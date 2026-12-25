//! Integration test for the PostgreSQL storage backend.
//!
//! Runs only when `LEGALIS_TEST_POSTGRES_URL` points at a disposable
//! database, e.g. `postgres://postgres:secret@127.0.0.1:55432/postgres`.
//! The backend requires TLS unless the URL says `sslmode=disable`; a local
//! test server without TLS therefore needs
//! `postgres://postgres:secret@127.0.0.1:55432/postgres?sslmode=disable`.
//! The test DROPS the registry tables in that database first. Without the
//! variable it prints a notice and returns.
//!
//! Everything runs in one test function so that parallel test processes do
//! not race on the shared tables.

#![cfg(feature = "postgres")]

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use legalis_core::{Effect, EffectType, Statute};
use legalis_registry::storage::{CURRENT_SCHEMA_VERSION, PostgresBackend, StorageBackend};
use legalis_registry::{StatuteEntry, StatuteStatus};
use oxisql_core::ConnectionPool;

const URL_VAR: &str = "LEGALIS_TEST_POSTGRES_URL";

fn ts(secs: i64) -> DateTime<Utc> {
    // Microsecond precision: what TIMESTAMPTZ stores.
    match Utc.timestamp_opt(secs, 123_456_000) {
        chrono::LocalResult::Single(t) => t,
        _ => panic!("invalid timestamp {secs}"),
    }
}

fn full_entry(id: &str, jurisdiction: &str) -> StatuteEntry {
    let statute = Statute::new(
        id,
        format!("Title of {id}"),
        Effect::new(EffectType::Grant, "Test effect"),
    );
    let mut entry = StatuteEntry::new(statute, jurisdiction)
        .with_status(StatuteStatus::Active)
        .with_effective_date(ts(1_600_000_000))
        .with_expiry_date(ts(1_900_000_000))
        .with_amends("parent-act")
        .with_supersedes("old-act")
        .with_reference("other-act")
        .with_tag("tax")
        .with_tag("finance")
        .with_metadata("source", "gazette \"No. 5\" ; DROP TABLE statutes; --")
        .with_metadata("unicode", "労働基準法");
    entry.created_at = ts(1_700_000_000);
    entry.modified_at = ts(1_700_000_100);
    entry
}

fn as_json(entry: &StatuteEntry) -> serde_json::Value {
    match serde_json::to_value(entry) {
        Ok(v) => v,
        Err(e) => panic!("serialising entry failed: {e}"),
    }
}

fn ids(entries: &[StatuteEntry]) -> Vec<String> {
    entries.iter().map(|e| e.statute.id.clone()).collect()
}

async fn must<T>(
    what: &str,
    fut: impl std::future::Future<Output = legalis_registry::RegistryResult<T>>,
) -> T {
    match fut.await {
        Ok(v) => v,
        Err(e) => panic!("{what} failed: {e}"),
    }
}

async fn reset_database(url: &str) {
    let pool = match oxisql_pool::postgres::OxidbPgPool::try_from_url(url) {
        Ok(p) => p,
        Err(e) => panic!("pool: {e}"),
    };
    let conn = match ConnectionPool::get(&pool).await {
        Ok(c) => c,
        Err(e) => panic!("connect: {e}"),
    };
    if let Err(e) = conn
        .execute_batch(
            "DROP TABLE IF EXISTS statute_tags, statute_heads, statutes, \
             registry_schema_version CASCADE",
        )
        .await
    {
        panic!("reset: {e}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres_backend_round_trip() {
    let url = match std::env::var(URL_VAR) {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            eprintln!(
                "SKIPPED: set {URL_VAR}=postgres://user:pass@host:port/db \
                 (a disposable database) to run the PostgreSQL storage test"
            );
            return;
        }
    };
    reset_database(&url).await;

    let backend = must("connect", PostgresBackend::new(&url)).await;
    assert_eq!(
        must("schema_version", backend.schema_version()).await,
        CURRENT_SCHEMA_VERSION
    );
    must("health", backend.health_check()).await;
    // Opening again is idempotent.
    let backend2 = must("reconnect", PostgresBackend::new(&url)).await;
    drop(backend2);

    // Round trip of every field.
    let entry = full_entry("act-1", "JP");
    must("store", backend.store(&entry)).await;
    let got = must("get", backend.get("act-1")).await;
    assert_eq!(got.map(|e| as_json(&e)), Some(as_json(&entry)));
    assert!(must("get missing", backend.get("nope")).await.is_none());

    // Replacing a version replaces every column and the tag index.
    let mut updated = entry.clone();
    updated.status = StatuteStatus::Repealed;
    updated.tags = vec!["labour".to_string(), "labour".to_string()];
    updated.references.clear();
    updated.amends = None;
    updated.effective_date = None;
    updated.etag = "etag-2".to_string();
    must("store update", backend.store(&updated)).await;
    let got = must("get updated", backend.get("act-1")).await;
    assert_eq!(got.map(|e| as_json(&e)), Some(as_json(&updated)));
    assert!(must("tag tax", backend.find_by_tag("tax")).await.is_empty());
    assert_eq!(
        ids(&must("tag labour", backend.find_by_tag("labour")).await),
        vec!["act-1"]
    );

    // Versions.
    for v in [3_u32, 2] {
        let mut e = full_entry("act-1", "JP");
        e.version = v;
        e.etag = format!("etag-v{v}");
        must("store version", backend.store(&e)).await;
    }
    assert_eq!(
        must("versions", backend.list_versions("act-1")).await,
        vec![1, 2, 3]
    );
    assert_eq!(
        must("latest", backend.get("act-1"))
            .await
            .map(|e| e.version),
        Some(3)
    );
    assert_eq!(
        must("v2", backend.get_version("act-1", 2))
            .await
            .map(|e| e.etag),
        Some("etag-v2".to_string())
    );

    // Listing, paging and searching.
    for (id, j) in [("b", "US"), ("c", "JP"), ("d", "DE")] {
        must("store", backend.store(&full_entry(id, j))).await;
    }
    let mut pct = full_entry("e", "JP");
    pct.tags = vec!["100%".to_string()];
    must("store", backend.store(&pct)).await;
    assert_eq!(
        ids(&must("list", backend.list()).await),
        vec!["act-1", "b", "c", "d", "e"]
    );
    assert_eq!(must("count", backend.count()).await, 5);
    assert_eq!(
        ids(&must("page", backend.list_page(1, 2)).await),
        vec!["b", "c"]
    );
    assert!(must("page end", backend.list_page(10, 2)).await.is_empty());
    assert_eq!(
        ids(&must("jp", backend.find_by_jurisdiction("JP")).await),
        vec!["act-1", "c", "e"]
    );
    assert_eq!(
        ids(&must("tax", backend.find_by_tag("tax")).await),
        vec!["act-1", "b", "c", "d"]
    );
    assert!(must("ta%", backend.find_by_tag("ta%")).await.is_empty());
    assert_eq!(
        ids(&must("100%", backend.find_by_tag("100%")).await),
        vec!["e"]
    );

    // Delete.
    must("delete", backend.delete("act-1")).await;
    assert!(must("get deleted", backend.get("act-1")).await.is_none());
    assert!(
        must("versions deleted", backend.list_versions("act-1"))
            .await
            .is_empty()
    );
    assert_eq!(must("count", backend.count()).await, 4);
    must("delete missing", backend.delete("never")).await;

    // Concurrent writers.
    let backend = Arc::new(backend);
    let mut handles = Vec::new();
    for w in 0..8 {
        let backend = Arc::clone(&backend);
        handles.push(tokio::spawn(async move {
            for i in 0..10 {
                backend
                    .store(&full_entry(&format!("w{w}-{i}"), "FR"))
                    .await?;
                backend.count().await?;
            }
            Ok::<(), legalis_registry::RegistryError>(())
        }));
    }
    for h in handles {
        match h.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => panic!("writer failed: {e}"),
            Err(e) => panic!("writer panicked: {e}"),
        }
    }
    assert_eq!(
        must("fr", backend.find_by_jurisdiction("FR")).await.len(),
        80
    );
    assert_eq!(must("count", backend.count()).await, 84);

    // Versions above i32::MAX (anywhere in the u32 range) round-trip.
    for v in [3_000_000_000_u32, u32::MAX] {
        let mut e = full_entry("big", "JP");
        e.version = v;
        e.etag = format!("etag-v{v}");
        must("store big version", backend.store(&e)).await;
    }
    assert_eq!(
        must("big versions", backend.list_versions("big")).await,
        vec![3_000_000_000, u32::MAX]
    );
    assert_eq!(
        must("big latest", backend.get("big"))
            .await
            .map(|e| e.version),
        Some(u32::MAX)
    );
    assert_eq!(
        must("big v", backend.get_version("big", 3_000_000_000))
            .await
            .map(|e| e.etag),
        Some("etag-v3000000000".to_string())
    );
    must("delete big", backend.delete("big")).await;

    // A database written by a newer release is refused.
    {
        let pool = match oxisql_pool::postgres::OxidbPgPool::try_from_url(&url) {
            Ok(p) => p,
            Err(e) => panic!("pool: {e}"),
        };
        let conn = match ConnectionPool::get(&pool).await {
            Ok(c) => c,
            Err(e) => panic!("connect: {e}"),
        };
        let future = i64::from(CURRENT_SCHEMA_VERSION) + 1;
        if let Err(e) = conn
            .execute(
                "INSERT INTO registry_schema_version (version, applied_at) VALUES ($1, $2)",
                &[&future, &"2099-01-01T00:00:00Z"],
            )
            .await
        {
            panic!("insert future version: {e}");
        }
    }
    match PostgresBackend::new(&url).await {
        Ok(_) => panic!("a newer schema version must be refused"),
        Err(e) => assert!(e.to_string().contains("schema version"), "{e}"),
    }

    upgrade_from_schema_1(&url).await;

    reset_database(&url).await;
}

async fn raw_connection(url: &str) -> Box<dyn oxisql_core::Connection + Send> {
    let pool = match oxisql_pool::postgres::OxidbPgPool::try_from_url(url) {
        Ok(p) => p,
        Err(e) => panic!("pool: {e}"),
    };
    match ConnectionPool::get(&pool).await {
        Ok(c) => c,
        Err(e) => panic!("connect: {e}"),
    }
}

/// `data_type` of every version column, as PostgreSQL reports it.
async fn version_column_types(url: &str) -> Vec<String> {
    let conn = raw_connection(url).await;
    let rows = match conn
        .query(
            "SELECT data_type FROM information_schema.columns \
             WHERE table_schema = current_schema() AND \
             ((table_name = 'statutes' AND column_name = 'version') OR \
              (table_name = 'statute_heads' AND column_name = 'latest_version') OR \
              (table_name = 'statute_tags' AND column_name = 'version')) \
             ORDER BY table_name",
            &[],
        )
        .await
    {
        Ok(rows) => rows,
        Err(e) => panic!("information_schema: {e}"),
    };
    rows.iter()
        .map(|r| match r.get_by_index(0) {
            Some(oxisql_core::Value::Text(t)) => t.clone(),
            other => panic!("unexpected data_type {other:?}"),
        })
        .collect()
}

/// A database left at schema 1 (version columns INTEGER) is upgraded in
/// place when a newer release opens it; stored rows survive.
async fn upgrade_from_schema_1(url: &str) {
    reset_database(url).await;
    {
        let backend = must("create", PostgresBackend::new(url)).await;
        let mut e = full_entry("old", "JP");
        e.version = 7;
        must("store old", backend.store(&e)).await;
    }
    {
        // Put the database back into the exact state schema 1 created.
        let conn = raw_connection(url).await;
        if let Err(e) = conn
            .execute_batch(
                "ALTER TABLE statute_tags ALTER COLUMN version TYPE INTEGER; \
                 ALTER TABLE statutes ALTER COLUMN version TYPE INTEGER; \
                 ALTER TABLE statute_heads ALTER COLUMN latest_version TYPE INTEGER; \
                 DELETE FROM registry_schema_version WHERE version > 1",
            )
            .await
        {
            panic!("downgrade to schema 1: {e}");
        }
    }
    assert_eq!(
        version_column_types(url).await,
        vec!["integer", "integer", "integer"]
    );

    let backend = must("upgrade", PostgresBackend::new(url)).await;
    assert_eq!(
        must("schema_version", backend.schema_version()).await,
        CURRENT_SCHEMA_VERSION
    );
    const { assert!(CURRENT_SCHEMA_VERSION >= 2) };
    assert_eq!(
        version_column_types(url).await,
        vec!["bigint", "bigint", "bigint"]
    );
    assert_eq!(
        must("old survives", backend.get("old"))
            .await
            .map(|e| e.version),
        Some(7)
    );
    let mut e = full_entry("old", "JP");
    e.version = u32::MAX;
    must("store above i32::MAX", backend.store(&e)).await;
    assert_eq!(
        must("versions after upgrade", backend.list_versions("old")).await,
        vec![7, u32::MAX]
    );
    assert_eq!(
        must("tag after upgrade", backend.find_by_tag("tax"))
            .await
            .iter()
            .map(|e| e.version)
            .collect::<Vec<_>>(),
        vec![u32::MAX]
    );
}
