//! Round-trip tests for the SQLite storage backend.
//!
//! Every test opens a fresh database file inside its own temporary directory
//! and talks to it only through the public `StorageBackend` API.

#![cfg(feature = "sqlite")]

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use legalis_core::{Effect, EffectType, Statute};
use legalis_registry::storage::{SqliteBackend, StorageBackend};
use legalis_registry::{StatuteEntry, StatuteStatus};

/// Builds the connection URL for a database file inside `dir`.
fn db_url(dir: &tempfile::TempDir) -> String {
    format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("registry.db").display()
    )
}

async fn open(dir: &tempfile::TempDir) -> SqliteBackend {
    match SqliteBackend::new(&db_url(dir)).await {
        Ok(backend) => backend,
        Err(e) => panic!("opening the SQLite backend failed: {e}"),
    }
}

fn temp_dir() -> tempfile::TempDir {
    match tempfile::Builder::new()
        .prefix("legalis-registry-sqlite-")
        .tempdir_in(std::env::temp_dir())
    {
        Ok(dir) => dir,
        Err(e) => panic!("creating a temp dir failed: {e}"),
    }
}

fn ts(secs: i64) -> DateTime<Utc> {
    match Utc.timestamp_opt(secs, 123_456_000) {
        chrono::LocalResult::Single(t) => t,
        _ => panic!("invalid timestamp {secs}"),
    }
}

/// A fully populated entry so that every column is exercised.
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
        .with_reference("third-act")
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

fn sorted_ids(entries: &[StatuteEntry]) -> Vec<String> {
    let mut ids: Vec<String> = entries.iter().map(|e| e.statute.id.clone()).collect();
    ids.sort();
    ids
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

#[tokio::test]
async fn store_and_get_round_trips_every_field() {
    let dir = temp_dir();
    let backend = open(&dir).await;
    let entry = full_entry("act-1", "JP");

    must("store", backend.store(&entry)).await;

    let got = must("get", backend.get("act-1")).await;
    let got = match got {
        Some(g) => g,
        None => panic!("stored entry not found"),
    };
    assert_eq!(as_json(&got), as_json(&entry));

    let by_version = must("get_version", backend.get_version("act-1", 1)).await;
    assert_eq!(by_version.map(|e| as_json(&e)), Some(as_json(&entry)));

    assert!(must("get missing", backend.get("nope")).await.is_none());
    assert!(
        must("get_version missing", backend.get_version("act-1", 9))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn storing_the_same_version_again_updates_it() {
    let dir = temp_dir();
    let backend = open(&dir).await;
    let entry = full_entry("act-upd", "JP");
    must("store", backend.store(&entry)).await;

    let mut updated = entry.clone();
    updated.status = StatuteStatus::Repealed;
    updated.tags = vec!["labour".to_string()];
    updated.references.clear();
    updated.etag = "etag-2".to_string();
    updated.modified_at = ts(1_800_000_000);
    updated
        .metadata
        .insert("note".to_string(), "updated".to_string());
    must("store update", backend.store(&updated)).await;

    let got = must("get", backend.get("act-upd")).await;
    assert_eq!(got.map(|e| as_json(&e)), Some(as_json(&updated)));
    assert_eq!(must("count", backend.count()).await, 1);
    assert_eq!(
        must("list_versions", backend.list_versions("act-upd")).await,
        vec![1]
    );

    // The tag index follows the update.
    assert!(must("tag tax", backend.find_by_tag("tax")).await.is_empty());
    assert_eq!(
        sorted_ids(&must("tag labour", backend.find_by_tag("labour")).await),
        vec!["act-upd".to_string()]
    );
}

#[tokio::test]
async fn versions_are_kept_and_latest_wins() {
    let dir = temp_dir();
    let backend = open(&dir).await;
    let base = full_entry("act-v", "JP");
    for v in [2_u32, 1, 3] {
        let mut e = base.clone();
        e.version = v;
        e.etag = format!("etag-{v}");
        e.status = if v == 3 {
            StatuteStatus::Active
        } else {
            StatuteStatus::Superseded
        };
        must("store version", backend.store(&e)).await;
    }

    assert_eq!(
        must("list_versions", backend.list_versions("act-v")).await,
        vec![1, 2, 3]
    );
    let latest = must("get", backend.get("act-v")).await;
    assert_eq!(latest.as_ref().map(|e| e.version), Some(3));
    assert_eq!(
        latest.map(|e| e.status),
        Some(StatuteStatus::Active),
        "latest version must be returned"
    );
    let v2 = must("get_version", backend.get_version("act-v", 2)).await;
    assert_eq!(v2.map(|e| e.etag), Some("etag-2".to_string()));

    // list/count consider a statute once, at its latest version.
    let all = must("list", backend.list()).await;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].version, 3);
    assert_eq!(must("count", backend.count()).await, 1);
}

#[tokio::test]
async fn list_and_search_by_jurisdiction_and_tag() {
    let dir = temp_dir();
    let backend = open(&dir).await;

    let a = full_entry("a", "JP"); // tags: tax, finance
    let b = full_entry("b", "US").with_tag("tax_policy");
    let mut c = full_entry("c", "JP");
    c.tags = vec!["100%".to_string()];
    for e in [&a, &b, &c] {
        must("store", backend.store(e)).await;
    }

    assert_eq!(
        sorted_ids(&must("list", backend.list()).await),
        vec!["a", "b", "c"]
    );
    assert_eq!(must("count", backend.count()).await, 3);
    assert_eq!(
        sorted_ids(&must("jp", backend.find_by_jurisdiction("JP")).await),
        vec!["a", "c"]
    );
    assert!(
        must("none", backend.find_by_jurisdiction("FR"))
            .await
            .is_empty()
    );
    // "finance" is the last element of the tag array.
    assert_eq!(
        sorted_ids(&must("finance", backend.find_by_tag("finance")).await),
        vec!["a", "b"]
    );
    assert_eq!(
        sorted_ids(&must("tax", backend.find_by_tag("tax")).await),
        vec!["a", "b"]
    );
    assert_eq!(
        sorted_ids(&must("tax_policy", backend.find_by_tag("tax_policy")).await),
        vec!["b"]
    );
    // LIKE wildcards in the search term are matched literally.
    assert!(must("ta%", backend.find_by_tag("ta%")).await.is_empty());
    assert!(must("tax_", backend.find_by_tag("tax_")).await.is_empty());
    assert_eq!(
        sorted_ids(&must("100%", backend.find_by_tag("100%")).await),
        vec!["c"]
    );
}

#[tokio::test]
async fn delete_removes_every_version() {
    let dir = temp_dir();
    let backend = open(&dir).await;
    let base = full_entry("gone", "JP");
    for v in 1..=3 {
        let mut e = base.clone();
        e.version = v;
        must("store", backend.store(&e)).await;
    }
    must("store keep", backend.store(&full_entry("keep", "JP"))).await;

    must("delete", backend.delete("gone")).await;
    assert!(must("get", backend.get("gone")).await.is_none());
    assert!(
        must("versions", backend.list_versions("gone"))
            .await
            .is_empty()
    );
    assert!(must("tag", backend.find_by_tag("tax")).await.len() == 1);
    assert_eq!(must("count", backend.count()).await, 1);

    // Deleting something that does not exist is not an error.
    must("delete missing", backend.delete("never-existed")).await;
}

#[tokio::test]
async fn data_survives_reopening_the_database() {
    let dir = temp_dir();
    let entry = full_entry("durable", "DE");
    {
        let backend = open(&dir).await;
        must("store", backend.store(&entry)).await;
    }
    let backend = open(&dir).await;
    let got = must("get after reopen", backend.get("durable")).await;
    assert_eq!(got.map(|e| as_json(&e)), Some(as_json(&entry)));
    assert_eq!(must("count after reopen", backend.count()).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_writers_do_not_lose_updates() {
    let dir = temp_dir();
    let backend = Arc::new(open(&dir).await);
    let writers = 8_usize;
    let per_writer = 10_usize;

    let mut handles = Vec::new();
    for w in 0..writers {
        let backend = Arc::clone(&backend);
        handles.push(tokio::spawn(async move {
            for i in 0..per_writer {
                let entry = full_entry(&format!("w{w}-s{i}"), "JP");
                backend.store(&entry).await?;
                // Interleave reads with the writes of the other tasks.
                backend.count().await?;
            }
            Ok::<(), legalis_registry::RegistryError>(())
        }));
    }
    for h in handles {
        match h.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => panic!("writer failed: {e}"),
            Err(e) => panic!("writer task panicked: {e}"),
        }
    }

    assert_eq!(must("count", backend.count()).await, writers * per_writer);
    assert_eq!(
        must("list", backend.list()).await.len(),
        writers * per_writer
    );
    assert_eq!(
        must("tag", backend.find_by_tag("finance")).await.len(),
        writers * per_writer
    );
}

#[tokio::test]
async fn opening_twice_runs_migrations_idempotently() {
    let dir = temp_dir();
    {
        let backend = open(&dir).await;
        must("store", backend.store(&full_entry("x", "JP"))).await;
    }
    {
        let _backend = open(&dir).await;
    }
    let backend = open(&dir).await;
    assert_eq!(must("count", backend.count()).await, 1);
}

#[tokio::test]
async fn list_page_returns_latest_versions_in_statute_id_order() {
    let dir = temp_dir();
    let backend = open(&dir).await;
    for id in ["d", "a", "c", "e", "b"] {
        must("store", backend.store(&full_entry(id, "JP"))).await;
    }
    let mut newer = full_entry("c", "JP");
    newer.version = 2;
    must("store v2", backend.store(&newer)).await;

    let page1 = must("page1", backend.list_page(0, 2)).await;
    let page2 = must("page2", backend.list_page(2, 2)).await;
    let page3 = must("page3", backend.list_page(4, 2)).await;
    let page4 = must("page4", backend.list_page(6, 2)).await;
    let ids = |p: &[StatuteEntry]| p.iter().map(|e| e.statute.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&page1), vec!["a", "b"]);
    assert_eq!(ids(&page2), vec!["c", "d"]);
    assert_eq!(page2[0].version, 2, "pages carry the latest version");
    assert_eq!(ids(&page3), vec!["e"]);
    assert!(page4.is_empty());
    assert!(must("limit 0", backend.list_page(0, 0)).await.is_empty());

    // list() uses the same deterministic order.
    assert_eq!(
        ids(&must("list", backend.list()).await),
        vec!["a", "b", "c", "d", "e"]
    );
}

#[tokio::test]
async fn accepts_sqlx_style_urls_and_plain_paths() {
    let dir = temp_dir();
    let plain = dir.path().join("plain.db");
    let forms = [
        format!("sqlite://{}?mode=rwc", dir.path().join("a.db").display()),
        format!("sqlite://{}", dir.path().join("b.db").display()),
        format!("sqlite:{}", dir.path().join("c.db").display()),
        plain.display().to_string(),
        "sqlite::memory:".to_string(),
        ":memory:".to_string(),
    ];
    for url in &forms {
        let backend = match SqliteBackend::new(url).await {
            Ok(b) => b,
            Err(e) => panic!("{url}: {e}"),
        };
        must("store", backend.store(&full_entry("x", "JP"))).await;
        assert_eq!(must("count", backend.count()).await, 1, "{url}");
    }
    assert!(plain.exists(), "a plain path creates the file");

    let by_path = match SqliteBackend::open(&plain).await {
        Ok(b) => b,
        Err(e) => panic!("open by path: {e}"),
    };
    assert_eq!(must("count", by_path.count()).await, 1);
    let memory = match SqliteBackend::open_in_memory().await {
        Ok(b) => b,
        Err(e) => panic!("open in memory: {e}"),
    };
    assert_eq!(must("count", memory.count()).await, 0);
}

#[tokio::test]
async fn rejects_url_options_it_cannot_honour() {
    let dir = temp_dir();
    let missing = dir.path().join("missing.db");
    for url in [
        format!("sqlite://{}?mode=ro", missing.display()),
        format!("sqlite://{}?mode=rw", missing.display()),
        format!("sqlite://{}?cache=shared", missing.display()),
        "postgres://localhost/db".to_string(),
        String::new(),
    ] {
        assert!(
            SqliteBackend::new(&url).await.is_err(),
            "{url:?} must be rejected"
        );
    }
    assert!(!missing.exists(), "a rejected URL must not create a file");
}

#[tokio::test]
async fn schema_version_is_recorded_and_newer_schemas_are_refused() {
    use oxisql_core::Connection;

    let dir = temp_dir();
    let path = dir.path().join("registry.db");
    {
        let backend = match SqliteBackend::open(&path).await {
            Ok(b) => b,
            Err(e) => panic!("open: {e}"),
        };
        assert_eq!(
            must("schema_version", backend.schema_version()).await,
            legalis_registry::storage::CURRENT_SCHEMA_VERSION
        );
        must("health", backend.health_check()).await;
    }
    {
        // Simulate a database written by a future release.
        let raw =
            match oxisql_sqlite_compat::SqliteConnection::open(&path.display().to_string()).await {
                Ok(c) => c,
                Err(e) => panic!("raw open: {e}"),
            };
        let future = i64::from(legalis_registry::storage::CURRENT_SCHEMA_VERSION) + 1;
        if let Err(e) = raw
            .execute(
                "INSERT INTO registry_schema_version (version, applied_at) VALUES ($1, $2)",
                &[&future, &"2099-01-01T00:00:00Z"],
            )
            .await
        {
            panic!("raw insert: {e}");
        }
    }
    match SqliteBackend::open(&path).await {
        Ok(_) => panic!("a newer schema version must be refused"),
        Err(e) => assert!(e.to_string().contains("schema version"), "{e}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoned_operations_leave_the_database_consistent() {
    let dir = temp_dir();
    let backend = open(&dir).await;
    // Abandon many stores mid-flight; each either completes on its own task
    // or never starts, but none may leave a transaction open.
    for i in 0..20 {
        let entry = full_entry(&format!("t{i}"), "JP");
        let _ =
            tokio::time::timeout(std::time::Duration::from_micros(1), backend.store(&entry)).await;
    }
    must(
        "store after abandon",
        backend.store(&full_entry("final", "JP")),
    )
    .await;
    let count = must("count", backend.count()).await;
    assert!(count >= 1, "count {count}");
    assert_eq!(must("list", backend.list()).await.len(), count);
    drop(backend);

    // Everything that was acknowledged is still there after reopening.
    let reopened = open(&dir).await;
    assert!(must("get final", reopened.get("final")).await.is_some());
    assert_eq!(must("count", reopened.count()).await, count);
}

#[tokio::test]
async fn versions_above_i32_max_round_trip() {
    let dir = temp_dir();
    let backend = open(&dir).await;
    for v in [3_000_000_000_u32, u32::MAX, 1] {
        let mut e = full_entry("big", "JP");
        e.version = v;
        e.etag = format!("etag-v{v}");
        must("store", backend.store(&e)).await;
    }
    assert_eq!(
        must("list_versions", backend.list_versions("big")).await,
        vec![1, 3_000_000_000, u32::MAX]
    );
    let latest = must("get", backend.get("big")).await;
    assert_eq!(latest.map(|e| e.version), Some(u32::MAX));
    let mid = must("get_version", backend.get_version("big", 3_000_000_000)).await;
    assert_eq!(mid.map(|e| e.etag), Some("etag-v3000000000".to_string()));
    let tagged = must("tag", backend.find_by_tag("tax")).await;
    assert_eq!(
        tagged.iter().map(|e| e.version).collect::<Vec<_>>(),
        vec![u32::MAX]
    );
}

/// A database recorded at schema 1 is brought up to the current schema
/// when it is opened, and its rows survive.
#[tokio::test]
async fn schema_1_database_is_upgraded_on_open() {
    use oxisql_core::Connection;

    let dir = temp_dir();
    let path = dir.path().join("registry.db");
    {
        let backend = match SqliteBackend::open(&path).await {
            Ok(b) => b,
            Err(e) => panic!("open: {e}"),
        };
        let mut e = full_entry("old", "JP");
        e.version = 7;
        must("store", backend.store(&e)).await;
    }
    {
        // SQLite's schema 1 tables are already what later schemas use
        // (INTEGER is a 64-bit storage class); only the record differs.
        // (An equality match: oxisql-sqlite-compat 0.4.1 deletes every row
        // for `WHERE version > 1` on this INTEGER PRIMARY KEY column.)
        let raw =
            match oxisql_sqlite_compat::SqliteConnection::open(&path.display().to_string()).await {
                Ok(c) => c,
                Err(e) => panic!("raw open: {e}"),
            };
        if let Err(e) = raw
            .execute("DELETE FROM registry_schema_version WHERE version = 2", &[])
            .await
        {
            panic!("raw delete: {e}");
        }
    }
    let backend = match SqliteBackend::open(&path).await {
        Ok(b) => b,
        Err(e) => panic!("reopen: {e}"),
    };
    const { assert!(legalis_registry::storage::CURRENT_SCHEMA_VERSION >= 2) };
    assert_eq!(
        must("schema_version", backend.schema_version()).await,
        legalis_registry::storage::CURRENT_SCHEMA_VERSION
    );
    let mut e = full_entry("old", "JP");
    e.version = u32::MAX;
    must("store", backend.store(&e)).await;
    assert_eq!(
        must("list_versions", backend.list_versions("old")).await,
        vec![7, u32::MAX]
    );
}
