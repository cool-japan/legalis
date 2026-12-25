//! SQLite-based storage backend for audit trails.
//!
//! This backend is built on [`oxisql_sqlite_compat::SqliteConnection`], the
//! COOLJAPAN Pure-Rust SQLite-compatible engine (Limbo-backed via OxiSQL).  It
//! contains no C/C++ dependency — `libsqlite3` is never linked.
//!
//! # Threads and runtimes
//!
//! The [`super::AuditStorage`] trait is synchronous, whereas OxiSQL is
//! asynchronous. Each [`SqliteStorage`] owns one dedicated OS thread with its
//! own current-thread Tokio runtime; the connection is opened and used only
//! on that thread, and every operation is sent to it over a channel. The
//! calling thread waits for the answer without entering any runtime, so the
//! storage works from plain threads and from inside async code of any
//! runtime flavour (it never calls `block_on` on the caller's thread, which
//! panics inside a runtime), and dropping it inside async code is safe. In
//! async code a call occupies the calling worker thread while it waits; run
//! long batches through `spawn_blocking`. Operations are serialised in the
//! order they are submitted.
//!
//! # Schema, ordering and atomic appends
//!
//! See the shared SQL module: the schema is versioned
//! ([`super::AUDIT_SCHEMA_VERSION`]; databases written by 0.1.6 are upgraded
//! on open), every record carries a monotonic sequence number that
//! [`super::AuditStorage::get_all`] orders by, the exact timestamp is stored
//! next to the seconds column, and an append links the record onto the last
//! one and moves the chain head in one transaction.
//!
//! The engine does not coordinate several connections to one database file,
//! neither from several processes nor in one: open a file with one
//! [`SqliteStorage`] at a time and share that
//! ([`crate::async_batch::LockedStorage`]).

use crate::bridge::Worker;
use crate::storage::sql::{self, Dialect};
use crate::storage::{ChainScope, Link, StorageFault};
use crate::{AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use oxisql_sqlite_compat::SqliteConnection;
use std::path::Path;
use uuid::Uuid;

const DIALECT: Dialect = Dialect::Sqlite;

/// SQLite-based audit storage backed by OxiSQL (Pure Rust).
pub struct SqliteStorage {
    worker: Worker<SqliteConnection>,
}

impl std::fmt::Debug for SqliteStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStorage")
            .field("worker", &self.worker)
            .finish()
    }
}

impl SqliteStorage {
    /// Creates a new SQLite storage backend, creating the file if needed and
    /// upgrading its schema.
    ///
    /// # Arguments
    /// * `path` - Path to the SQLite database file
    ///
    /// # Example
    /// ```no_run
    /// use legalis_audit::storage::sqlite::SqliteStorage;
    ///
    /// let storage = SqliteStorage::new("audit.db")?;
    /// # Ok::<(), legalis_audit::AuditError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`crate::AuditError::DatabaseError`] / [`crate::AuditError::StorageError`]
    /// when the database cannot be opened or its schema is newer than this
    /// release supports.
    pub fn new<P: AsRef<Path>>(path: P) -> AuditResult<Self> {
        let path = path.as_ref().to_string_lossy().into_owned();
        Self::start(move || async move { Ok(SqliteConnection::open(&path).await?) })
    }

    /// Creates an in-memory SQLite database (useful for testing).
    ///
    /// # Errors
    ///
    /// As [`SqliteStorage::new`].
    pub fn in_memory() -> AuditResult<Self> {
        Self::start(|| async { Ok(SqliteConnection::open_memory().await?) })
    }

    fn start<I, F>(open: I) -> AuditResult<Self>
    where
        I: FnOnce() -> F + Send + 'static,
        F: std::future::Future<Output = AuditResult<SqliteConnection>> + 'static,
    {
        let worker = Worker::start("legalis-audit-sqlite", move || async move {
            let conn = open().await?;
            sql::migrate(&conn, DIALECT).await?;
            Ok(conn)
        })?;
        Ok(Self { worker })
    }

    /// The schema version recorded in the database.
    ///
    /// # Errors
    ///
    /// The database error.
    pub fn schema_version(&self) -> AuditResult<u32> {
        self.worker
            .call(|conn| Box::pin(sql::schema_version(conn, DIALECT)))
    }
}

impl super::AuditStorage for SqliteStorage {
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.worker
            .call(move |conn| Box::pin(sql::append(conn, DIALECT, record, Link::AsIs)))
            .map(|_| ())
    }

    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        self.worker
            .call(move |conn| Box::pin(sql::append(conn, DIALECT, record, Link::Last)))
    }

    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &ChainScope,
    ) -> AuditResult<AuditRecord> {
        let link = Link::Scope(scope.clone());
        self.worker
            .call(move |conn| Box::pin(sql::append(conn, DIALECT, record, link)))
    }

    fn scoped_head(&self, scope: &ChainScope) -> AuditResult<Option<String>> {
        let scope = scope.clone();
        self.worker.call(move |conn| {
            Box::pin(async move { sql::scoped_head(conn, DIALECT, &scope).await })
        })
    }

    /// A chain head that is not the hash of the last row: rows were removed
    /// or the head was changed.
    fn storage_faults(&self) -> AuditResult<Vec<StorageFault>> {
        self.worker
            .call(|conn| Box::pin(sql::faults(conn, DIALECT)))
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.worker
            .call(move |conn| Box::pin(sql::get(conn, DIALECT, id)))
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        self.worker.call(|conn| Box::pin(sql::all(conn, DIALECT)))
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let statute_id = statute_id.to_string();
        self.worker.call(move |conn| {
            Box::pin(async move { sql::by_statute(conn, DIALECT, &statute_id).await })
        })
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.worker
            .call(move |conn| Box::pin(sql::by_subject(conn, DIALECT, subject_id)))
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        self.worker
            .call(move |conn| Box::pin(sql::by_time_range(conn, DIALECT, start, end)))
    }

    fn count(&self) -> AuditResult<usize> {
        self.worker.call(|conn| Box::pin(sql::count(conn, DIALECT)))
    }

    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        self.worker.call(|conn| Box::pin(sql::head(conn, DIALECT)))
    }

    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        self.worker
            .call(move |conn| Box::pin(sql::set_head(conn, DIALECT, hash)))
    }
}

#[cfg(test)]
#[path = "sqlite_tests.rs"]
mod tests;
