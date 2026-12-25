//! SQLite storage backend on the Pure-Rust `oxisql-sqlite-compat` engine.

use super::codec::{EncodedEntry, db_error, encode};
use super::ops;
use super::schema::{self, Dialect};
use super::*;
use oxisql_core::{Connection, Transaction};
use oxisql_sqlite_compat::SqliteConnection;
use std::future::Future;
use std::path::{Path, PathBuf};

const DIALECT: Dialect = Dialect::Sqlite;
const BACKEND: &str = "sqlite";

/// Where a SQLite database lives.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Memory,
    File { path: PathBuf, must_exist: bool },
}

fn invalid_url(url: &str, why: &str) -> RegistryError {
    db_error(BACKEND, "parsing database URL", format!("{url:?}: {why}"))
}

/// Parses the URL forms accepted by [`SqliteBackend::new`].
fn parse_target(url: &str) -> RegistryResult<Target> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(invalid_url(url, "empty URL"));
    }
    if trimmed == ":memory:" {
        return Ok(Target::Memory);
    }
    let rest = if let Some(r) = trimmed.strip_prefix("sqlite://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("sqlite:") {
        r
    } else if trimmed.contains("://") {
        return Err(invalid_url(url, "not a sqlite: URL or file path"));
    } else {
        return Ok(Target::File {
            path: PathBuf::from(trimmed),
            must_exist: false,
        });
    };
    let (location, query) = match rest.split_once('?') {
        Some((l, q)) => (l, Some(q)),
        None => (rest, None),
    };
    let mut memory = location == ":memory:";
    let mut must_exist = false;
    for option in query.into_iter().flat_map(|q| q.split('&')) {
        match option {
            "" | "mode=rwc" => {}
            "mode=rw" => must_exist = true,
            "mode=memory" => memory = true,
            other => {
                return Err(invalid_url(
                    url,
                    &format!(
                        "unsupported option {other:?} (supported: mode=rwc, mode=rw, mode=memory)"
                    ),
                ));
            }
        }
    }
    if memory {
        return Ok(Target::Memory);
    }
    if location.is_empty() {
        return Err(invalid_url(url, "missing database path"));
    }
    Ok(Target::File {
        path: PathBuf::from(location),
        must_exist,
    })
}

/// SQLite storage backend.
///
/// Uses a single connection to a SQLite-format database file (or an
/// in-memory database) through the Pure-Rust `oxisql-sqlite-compat` engine;
/// no C library is linked. Operations are serialised on that connection and
/// run on their own Tokio task, so a caller that stops awaiting an operation
/// (for example on timeout) never leaves a half-finished transaction behind.
///
/// Requires a Tokio runtime.
#[derive(Debug, Clone)]
pub struct SqliteBackend {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    conn: SqliteConnection,
    lock: tokio::sync::Mutex<()>,
}

impl SqliteBackend {
    /// Opens (creating if needed) the database named by `database_url` and
    /// brings its schema up to date.
    ///
    /// Accepted forms: a plain file path, `sqlite://<path>`, `sqlite:<path>`,
    /// `:memory:` and `sqlite::memory:`. URL options: `mode=rwc` (the
    /// default: create the file if missing), `mode=rw` (the file must already
    /// exist) and `mode=memory`. Any other option, including read-only
    /// `mode=ro`, is rejected because it cannot be honoured.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if the URL is not
    /// supported, the database cannot be opened, or its schema is newer than
    /// [`CURRENT_SCHEMA_VERSION`].
    pub async fn new(database_url: &str) -> RegistryResult<Self> {
        match parse_target(database_url)? {
            Target::Memory => Self::open_in_memory().await,
            Target::File { path, must_exist } => {
                if must_exist && !path.exists() {
                    return Err(invalid_url(
                        database_url,
                        "mode=rw requires an existing database file",
                    ));
                }
                Self::open(&path).await
            }
        }
    }

    /// Opens (creating if needed) the database file at `path` and brings its
    /// schema up to date.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if the path is not valid
    /// UTF-8, the database cannot be opened, or its schema is newer than
    /// [`CURRENT_SCHEMA_VERSION`].
    pub async fn open(path: impl AsRef<Path>) -> RegistryResult<Self> {
        let path = path.as_ref();
        let path_str = path.to_str().ok_or_else(|| {
            db_error(
                BACKEND,
                "opening database",
                format!("path {} is not valid UTF-8", path.display()),
            )
        })?;
        let conn = SqliteConnection::open(path_str)
            .await
            .map_err(|e| db_error(BACKEND, "opening database", e))?;
        Self::with_connection(conn).await
    }

    /// Opens a fresh in-memory database; its contents are lost when the
    /// backend is dropped.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if the engine cannot be
    /// initialised.
    pub async fn open_in_memory() -> RegistryResult<Self> {
        let conn = SqliteConnection::open_memory()
            .await
            .map_err(|e| db_error(BACKEND, "opening in-memory database", e))?;
        Self::with_connection(conn).await
    }

    async fn with_connection(conn: SqliteConnection) -> RegistryResult<Self> {
        let backend = Self {
            inner: Arc::new(Inner {
                conn,
                lock: tokio::sync::Mutex::new(()),
            }),
        };
        backend
            .run(|conn| async move { schema::migrate(&conn, DIALECT).await.map(|_| ()) })
            .await?;
        Ok(backend)
    }

    /// Returns the schema version recorded in the database.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] on a database error.
    pub async fn schema_version(&self) -> RegistryResult<u32> {
        self.run(|conn| async move { schema::read_version(&conn, DIALECT).await })
            .await
    }

    /// Checks that the database answers queries.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if it does not.
    pub async fn health_check(&self) -> RegistryResult<()> {
        self.run(|conn| async move {
            conn.ping()
                .await
                .map_err(|e| db_error(BACKEND, "health check", e))
        })
        .await
    }

    /// Runs `op` on its own task while holding the connection lock.
    async fn run<T, F, Fut>(&self, op: F) -> RegistryResult<T>
    where
        F: FnOnce(SqliteConnection) -> Fut + Send + 'static,
        Fut: Future<Output = RegistryResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        let inner = Arc::clone(&self.inner);
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|e| db_error(BACKEND, "storage operations require a Tokio runtime", e))?;
        let task = runtime.spawn(async move {
            let _guard = inner.lock.lock().await;
            op(inner.conn.clone()).await
        });
        match task.await {
            Ok(result) => result,
            Err(e) => Err(db_error(BACKEND, "storage task failed", e)),
        }
    }
}

/// Replaces one statute version and its tag rows, then advances the head.
async fn store_in(tx: &mut (dyn Transaction + '_), enc: &EncodedEntry) -> RegistryResult<()> {
    let err = |ctx: &str, e: oxisql_core::OxiSqlError| db_error(BACKEND, ctx, e);
    let key: [&dyn oxisql_core::ToSqlValue; 2] = [&enc.statute_id, &enc.version];
    tx.execute(
        "DELETE FROM statute_tags WHERE statute_id = $1 AND version = $2",
        &key,
    )
    .await
    .map_err(|e| err("store: clearing tags", e))?;
    tx.execute(
        "DELETE FROM statutes WHERE statute_id = $1 AND version = $2",
        &key,
    )
    .await
    .map_err(|e| err("store: replacing version", e))?;
    tx.execute(
        "INSERT INTO statutes (registry_id, statute_id, version, etag, status, \
         effective_date, expiry_date, amends, jurisdiction, created_at, modified_at, \
         statute_data, tags, statute_references, supersedes, metadata) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
        &[
            &enc.registry_id,
            &enc.statute_id,
            &enc.version,
            &enc.etag,
            &enc.status,
            &enc.effective_date,
            &enc.expiry_date,
            &enc.amends,
            &enc.jurisdiction,
            &enc.created_at,
            &enc.modified_at,
            &enc.statute_data,
            &enc.tags,
            &enc.references,
            &enc.supersedes,
            &enc.metadata,
        ],
    )
    .await
    .map_err(|e| err("store: inserting version", e))?;
    for tag in &enc.distinct_tags {
        tx.execute(
            "INSERT INTO statute_tags (statute_id, version, tag) VALUES ($1, $2, $3)",
            &[&enc.statute_id, &enc.version, tag],
        )
        .await
        .map_err(|e| err("store: inserting tag", e))?;
    }
    let heads = tx
        .query(
            "SELECT latest_version FROM statute_heads WHERE statute_id = $1",
            &[&enc.statute_id],
        )
        .await
        .map_err(|e| err("store: reading head", e))?;
    let current = match heads.first() {
        Some(row) => Some(super::codec::RowReader::new(BACKEND, row).i64(0)?),
        None => None,
    };
    match current {
        None => {
            tx.execute(
                "INSERT INTO statute_heads (statute_id, latest_version) VALUES ($1, $2)",
                &key,
            )
            .await
            .map_err(|e| err("store: inserting head", e))?;
        }
        Some(latest) if latest < enc.version => {
            tx.execute(
                "UPDATE statute_heads SET latest_version = $2 WHERE statute_id = $1",
                &key,
            )
            .await
            .map_err(|e| err("store: advancing head", e))?;
        }
        Some(_) => {}
    }
    Ok(())
}

#[async_trait::async_trait]
impl StorageBackend for SqliteBackend {
    async fn store(&self, entry: &StatuteEntry) -> RegistryResult<()> {
        let enc = encode(BACKEND, entry)?;
        self.run(move |conn| async move {
            let mut tx = ops::begin(&conn, DIALECT, "store").await?;
            let result = store_in(tx.as_mut(), &enc).await;
            ops::finish(tx, DIALECT, "store", result).await
        })
        .await
    }

    async fn get(&self, statute_id: &str) -> RegistryResult<Option<StatuteEntry>> {
        let id = statute_id.to_string();
        self.run(move |conn| async move { ops::get(&conn, DIALECT, &id).await })
            .await
    }

    async fn get_version(
        &self,
        statute_id: &str,
        version: u32,
    ) -> RegistryResult<Option<StatuteEntry>> {
        let id = statute_id.to_string();
        self.run(move |conn| async move { ops::get_version(&conn, DIALECT, &id, version).await })
            .await
    }

    async fn list(&self) -> RegistryResult<Vec<StatuteEntry>> {
        self.run(|conn| async move { ops::list(&conn, DIALECT).await })
            .await
    }

    async fn list_page(&self, offset: usize, limit: usize) -> RegistryResult<Vec<StatuteEntry>> {
        self.run(move |conn| async move { ops::list_page(&conn, DIALECT, offset, limit).await })
            .await
    }

    async fn list_versions(&self, statute_id: &str) -> RegistryResult<Vec<u32>> {
        let id = statute_id.to_string();
        self.run(move |conn| async move { ops::list_versions(&conn, DIALECT, &id).await })
            .await
    }

    async fn delete(&self, statute_id: &str) -> RegistryResult<()> {
        let id = statute_id.to_string();
        self.run(move |conn| async move {
            let mut tx = ops::begin(&conn, DIALECT, "delete").await?;
            let result = ops::delete_in(tx.as_mut(), DIALECT, &id).await;
            ops::finish(tx, DIALECT, "delete", result).await
        })
        .await
    }

    async fn find_by_jurisdiction(&self, jurisdiction: &str) -> RegistryResult<Vec<StatuteEntry>> {
        let j = jurisdiction.to_string();
        self.run(move |conn| async move { ops::find_by_jurisdiction(&conn, DIALECT, &j).await })
            .await
    }

    async fn find_by_tag(&self, tag: &str) -> RegistryResult<Vec<StatuteEntry>> {
        let tag = tag.to_string();
        self.run(move |conn| async move { ops::find_by_tag(&conn, DIALECT, &tag).await })
            .await
    }

    async fn count(&self) -> RegistryResult<usize> {
        self.run(|conn| async move { ops::count(&conn, DIALECT).await })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, must_exist: bool) -> Target {
        Target::File {
            path: PathBuf::from(path),
            must_exist,
        }
    }

    #[test]
    fn parses_supported_url_forms() -> RegistryResult<()> {
        assert_eq!(parse_target(":memory:")?, Target::Memory);
        assert_eq!(parse_target("sqlite::memory:")?, Target::Memory);
        assert_eq!(parse_target("sqlite://x.db?mode=memory")?, Target::Memory);
        assert_eq!(parse_target("x.db")?, file("x.db", false));
        assert_eq!(parse_target("sqlite:x.db")?, file("x.db", false));
        assert_eq!(parse_target("sqlite://dir/x.db")?, file("dir/x.db", false));
        assert_eq!(
            parse_target("sqlite://dir/x.db?mode=rwc")?,
            file("dir/x.db", false)
        );
        assert_eq!(
            parse_target("sqlite://dir/x.db?mode=rw")?,
            file("dir/x.db", true)
        );
        Ok(())
    }

    fn entry(id: &str) -> StatuteEntry {
        let effect = legalis_core::Effect::new(legalis_core::EffectType::Grant, "e");
        StatuteEntry::new(legalis_core::Statute::new(id, id, effect), "JP")
    }

    /// Runs an operation that fails after `writes` of its own writes.
    async fn fail_after(backend: &SqliteBackend, id: &str, writes: bool) -> RegistryResult<()> {
        let enc = encode(BACKEND, &entry(id))?;
        let failed: RegistryResult<()> = backend
            .run(move |conn| async move {
                let mut tx = ops::begin(&conn, DIALECT, "test").await?;
                let result = if writes {
                    store_in(tx.as_mut(), &enc).await
                } else {
                    Ok(())
                };
                let result = result.and(Err(db_error(BACKEND, "test", "injected failure")));
                ops::finish(tx, DIALECT, "test", result).await
            })
            .await;
        assert!(failed.is_err_and(|e| e.to_string().contains("injected failure")));
        Ok(())
    }

    /// The engine loses committed transactions on some rollbacks and
    /// silently ignores writes after others (see `ops::finish`).
    #[tokio::test]
    async fn a_failed_operation_harms_neither_earlier_nor_later_writes() -> RegistryResult<()> {
        for writes in [false, true] {
            let dir = tempfile::tempdir().map_err(|e| db_error(BACKEND, "temp dir", e))?;
            let path = dir.path().join("registry.db");
            {
                let backend = SqliteBackend::open(&path).await?;
                backend.store(&entry("before")).await?;
                fail_after(&backend, "failed", writes).await?;
                assert!(backend.get("before").await?.is_some(), "writes: {writes}");
                assert!(backend.get("failed").await?.is_none(), "writes: {writes}");
                backend.store(&entry("after")).await?;
                backend.delete("before").await?;
                backend.store(&entry("before")).await?;
                fail_after(&backend, "failed", writes).await?;
            }
            let reopened = SqliteBackend::open(&path).await?;
            for id in ["before", "after"] {
                assert!(reopened.get(id).await?.is_some(), "{id}, writes: {writes}");
            }
            assert!(reopened.get("failed").await?.is_none());
            assert_eq!(reopened.count().await?, 2);
        }
        Ok(())
    }

    #[tokio::test]
    async fn refusing_a_newer_schema_leaves_the_database_as_it_was() -> RegistryResult<()> {
        let dir = tempfile::tempdir().map_err(|e| db_error(BACKEND, "temp dir", e))?;
        let path = dir.path().join("registry.db");
        {
            let backend = SqliteBackend::open(&path).await?;
            backend.store(&entry("kept")).await?;
            backend
                .run(|conn| async move {
                    conn.execute(
                        "INSERT INTO registry_schema_version (version, applied_at) \
                         VALUES (99, 'later')",
                        &[],
                    )
                    .await
                    .map_err(|e| db_error(BACKEND, "test", e))?;
                    // On the connection that holds the uncheckpointed writes.
                    assert!(schema::migrate(&conn, DIALECT).await.is_err());
                    Ok(())
                })
                .await?;
            assert!(backend.get("kept").await?.is_some());
            backend.store(&entry("later")).await?;
        }
        assert!(SqliteBackend::open(&path).await.is_err());
        let conn = SqliteConnection::open(&path.display().to_string())
            .await
            .map_err(|e| db_error(BACKEND, "test", e))?;
        assert_eq!(ops::count(&conn, DIALECT).await?, 2);
        assert_eq!(schema::read_version(&conn, DIALECT).await?, 99);
        Ok(())
    }

    #[test]
    fn without_a_tokio_runtime_operations_fail_with_an_error() {
        let result = futures::executor::block_on(SqliteBackend::open_in_memory());
        match result {
            Ok(_) => panic!("opening without a Tokio runtime must fail"),
            Err(e) => assert!(e.to_string().contains("Tokio runtime"), "{e}"),
        }
    }

    #[test]
    fn rejects_unsupported_urls() {
        for url in [
            "",
            "   ",
            "sqlite://",
            "sqlite://x.db?mode=ro",
            "sqlite://x.db?cache=shared",
            "postgres://host/db",
        ] {
            assert!(parse_target(url).is_err(), "{url:?}");
        }
    }
}
