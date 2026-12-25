//! PostgreSQL-based storage backend for audit trails.
//!
//! Built on `oxisql-postgres` (Pure Rust, no libpq, no OpenSSL), with TLS
//! configured through [`legalis_net::TlsOptions`] (the Pure Rust rustls
//! provider, Mozilla roots plus any private CA, full certificate and host
//! name verification).
//!
//! # Transport security
//!
//! Audit data does not travel in clear text unless the caller says so:
//!
//! * [`PostgresStorage::connect_with`] with [`PostgresConnectOptions::new`]
//!   requires TLS (`sslmode=require`): a server that does not offer TLS, or
//!   whose certificate does not verify, is refused.
//! * [`PostgresConnectOptions::allow_cleartext_insecure`] uses TLS when the
//!   server offers it and clear text otherwise (`sslmode=prefer`).
//! * [`PostgresConnectOptions::cleartext_only_insecure`] never uses TLS
//!   (`sslmode=disable`), for a local socket or a trusted network.
//! * [`PostgresStorage::new`] (the 0.1.6 entry point) requires TLS too,
//!   unless the connection string itself says `sslmode=disable` or
//!   `sslmode=prefer`, which counts as the caller's explicit choice. (0.1.6
//!   always connected in clear text.)
//!
//! # Threads and runtimes
//!
//! The connection lives on a dedicated worker thread with its own Tokio
//! runtime, which also drives the connection's background task. The `async`
//! methods await that thread without blocking; the synchronous
//! [`super::AuditStorage`] methods block the calling thread until it
//! answers. Neither enters the caller's runtime, so both work outside any
//! runtime, inside a current-thread runtime and inside a multi-thread
//! runtime (0.1.6 used `block_in_place`, which panics in the first two).
//!
//! # Schema, ordering and atomic appends
//!
//! The schema is versioned ([`super::AUDIT_SCHEMA_VERSION`]; tables written
//! by 0.1.6 are upgraded on connect), records are ordered by a monotonic
//! sequence column, the exact timestamp is stored next to the
//! `TIMESTAMPTZ` column (which keeps microseconds), and an append links the
//! record onto the last one and moves the chain head in one transaction
//! under an advisory lock, so several processes can share one database.

use crate::bridge::Worker;
use crate::storage::sql::{self, Dialect};
use crate::storage::{ChainScope, Link, StorageFault};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use oxisql_postgres::{PgConnection, TlsMode};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const DIALECT: Dialect = Dialect::Postgres;

/// How a connection may be protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    /// TLS or nothing (`sslmode=require`).
    RequireTls,
    /// TLS when the server offers it, clear text otherwise.
    PreferTls,
    /// Clear text only.
    Cleartext,
}

impl Transport {
    fn ssl_mode(self) -> &'static str {
        match self {
            Transport::RequireTls => "require",
            Transport::PreferTls => "prefer",
            Transport::Cleartext => "disable",
        }
    }
}

/// Connection settings of [`PostgresStorage::connect_with`].
#[derive(Debug, Clone)]
pub struct PostgresConnectOptions {
    tls: legalis_net::TlsOptions,
    transport: Transport,
    connect_timeout: Duration,
}

impl Default for PostgresConnectOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl PostgresConnectOptions {
    /// TLS required, verified against the Mozilla roots; connect timeout of
    /// 10 seconds.
    pub fn new() -> Self {
        Self {
            tls: legalis_net::TlsOptions::new(),
            transport: Transport::RequireTls,
            connect_timeout: Duration::from_secs(10),
        }
    }

    /// The trust settings (private CA, client certificate, key exchange).
    #[must_use]
    pub fn tls(mut self, tls: legalis_net::TlsOptions) -> Self {
        self.tls = tls;
        self
    }

    /// INSECURE: use TLS when the server offers it, and clear text when it
    /// does not. Anyone on the network path can then read and change the
    /// audit records in transit.
    #[must_use]
    pub fn allow_cleartext_insecure(mut self) -> Self {
        self.transport = Transport::PreferTls;
        self
    }

    /// INSECURE: never use TLS (a local socket or a trusted network only).
    #[must_use]
    pub fn cleartext_only_insecure(mut self) -> Self {
        self.transport = Transport::Cleartext;
        self
    }

    /// How long to wait for the connection.
    #[must_use]
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Whether these options may connect without TLS.
    pub fn allows_cleartext(&self) -> bool {
        self.transport != Transport::RequireTls
    }
}

/// The `sslmode` a connection string states, if any (key-value or URL
/// form).
fn stated_ssl_mode(conn: &str) -> Option<String> {
    let trimmed = conn.trim_start();
    if trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://") {
        let query = trimmed.split_once('?').map(|(_, q)| q)?;
        return query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .filter(|(k, _)| *k == "sslmode")
            .map(|(_, v)| v.to_string())
            .next_back();
    }
    let mut found = None;
    let mut chars = trimmed.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c.is_whitespace() {
                break;
            }
            key.push(c);
            chars.next();
        }
        if key.is_empty() && chars.peek().is_none() {
            return found;
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.next() != Some('=') {
            return found;
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let mut value = String::new();
        if chars.peek() == Some(&'\'') {
            chars.next();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        if let Some(escaped) = chars.next() {
                            value.push(escaped);
                        }
                    }
                    '\'' => break,
                    other => value.push(other),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                value.push(c);
                chars.next();
            }
        }
        if key == "sslmode" {
            found = Some(value);
        }
    }
}

/// `conn` with `sslmode` and `connect_timeout` set (appended settings win
/// over earlier ones in both connection-string forms).
fn with_settings(conn: &str, ssl_mode: &str, timeout: Duration) -> String {
    let secs = timeout.as_secs().max(1);
    let trimmed = conn.trim();
    if trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://") {
        let separator = if trimmed.contains('?') { '&' } else { '?' };
        format!("{trimmed}{separator}sslmode={ssl_mode}&connect_timeout={secs}")
    } else {
        format!("{trimmed} sslmode={ssl_mode} connect_timeout={secs}")
    }
}

/// PostgreSQL-based audit storage.
pub struct PostgresStorage {
    worker: Arc<Worker<PgConnection>>,
}

impl std::fmt::Debug for PostgresStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresStorage")
            .field("worker", &self.worker)
            .finish()
    }
}

impl PostgresStorage {
    /// Creates a new PostgreSQL storage backend.
    ///
    /// TLS is required unless `connection_string` states `sslmode=disable`
    /// or `sslmode=prefer` (see the module documentation); use
    /// [`PostgresStorage::connect_with`] for a private CA or a client
    /// certificate.
    ///
    /// # Arguments
    /// * `connection_string` - PostgreSQL connection string (e.g., "host=localhost user=postgres")
    ///
    /// # Example
    /// ```no_run
    /// use legalis_audit::storage::postgres::PostgresStorage;
    ///
    /// # async fn example() -> Result<(), legalis_audit::AuditError> {
    /// let storage = PostgresStorage::new("host=db.example user=audit dbname=audit").await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when the server cannot be reached, TLS
    /// is required but not offered or not verified, or the schema is newer
    /// than this release supports.
    pub async fn new(connection_string: &str) -> AuditResult<Self> {
        let options = match stated_ssl_mode(connection_string).as_deref() {
            Some("disable") => PostgresConnectOptions::new().cleartext_only_insecure(),
            Some("prefer") | Some("allow") => {
                PostgresConnectOptions::new().allow_cleartext_insecure()
            }
            _ => PostgresConnectOptions::new(),
        };
        Self::connect_with(connection_string, options).await
    }

    /// Connects with explicit transport settings and brings the schema up to
    /// date.
    ///
    /// # Errors
    ///
    /// As [`PostgresStorage::new`].
    pub async fn connect_with(
        connection_string: &str,
        options: PostgresConnectOptions,
    ) -> AuditResult<Self> {
        let tls = match options.transport {
            Transport::Cleartext => TlsMode::Disabled,
            Transport::RequireTls | Transport::PreferTls => {
                let config = options.tls.client_config(&[]).map_err(|e| {
                    AuditError::StorageError(format!("postgres: TLS configuration: {e}"))
                })?;
                TlsMode::Rustls(Arc::new(config))
            }
        };
        let conn = with_settings(
            connection_string,
            options.transport.ssl_mode(),
            options.connect_timeout,
        );
        let worker = Worker::start_async("legalis-audit-postgres", move || async move {
            let connection = PgConnection::connect(&conn, tls)
                .await
                .map_err(|e| sql::db_error(DIALECT, "connecting", e))?;
            sql::migrate(&connection, DIALECT).await?;
            Ok(connection)
        })
        .await?;
        Ok(Self {
            worker: Arc::new(worker),
        })
    }

    /// The schema version recorded in the database.
    ///
    /// # Errors
    ///
    /// The database error.
    pub async fn schema_version(&self) -> AuditResult<u32> {
        self.worker
            .call_async(|c| Box::pin(sql::schema_version(c, DIALECT)))
            .await
    }

    /// Stores a record (async version).
    pub async fn store_async(&self, record: AuditRecord) -> AuditResult<()> {
        self.worker
            .call_async(move |c| Box::pin(sql::append(c, DIALECT, record, Link::AsIs)))
            .await
            .map(|_| ())
    }

    /// Links a record onto the chain head, stores it and moves the head in
    /// one transaction (async version of
    /// [`super::AuditStorage::append_linked`]).
    pub async fn append_linked_async(&self, record: AuditRecord) -> AuditResult<AuditRecord> {
        self.worker
            .call_async(move |c| Box::pin(sql::append(c, DIALECT, record, Link::Last)))
            .await
    }

    /// Retrieves a record by ID (async version); a missing record is
    /// [`AuditError::RecordNotFound`].
    pub async fn get_async(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.worker
            .call_async(move |c| Box::pin(sql::get(c, DIALECT, id)))
            .await
    }

    /// Retrieves all records in chain order (async version).
    pub async fn get_all_async(&self) -> AuditResult<Vec<AuditRecord>> {
        self.worker
            .call_async(|c| Box::pin(sql::all(c, DIALECT)))
            .await
    }

    /// Retrieves records by statute ID (async version).
    pub async fn get_by_statute_async(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let statute_id = statute_id.to_string();
        self.worker
            .call_async(move |c| {
                Box::pin(async move { sql::by_statute(c, DIALECT, &statute_id).await })
            })
            .await
    }

    /// Retrieves records by subject ID (async version).
    pub async fn get_by_subject_async(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.worker
            .call_async(move |c| Box::pin(sql::by_subject(c, DIALECT, subject_id)))
            .await
    }

    /// Retrieves records within a time range (async version).
    pub async fn get_by_time_range_async(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        self.worker
            .call_async(move |c| Box::pin(sql::by_time_range(c, DIALECT, start, end)))
            .await
    }

    /// Returns the total number of records (async version).
    pub async fn count_async(&self) -> AuditResult<usize> {
        self.worker
            .call_async(|c| Box::pin(sql::count(c, DIALECT)))
            .await
    }

    /// Gets the hash of the last record in the chain (async version).
    pub async fn get_last_hash_async(&self) -> AuditResult<Option<String>> {
        self.worker
            .call_async(|c| Box::pin(sql::head(c, DIALECT)))
            .await
    }

    /// Updates the last hash (async version).
    pub async fn set_last_hash_async(&self, hash: Option<String>) -> AuditResult<()> {
        self.worker
            .call_async(move |c| Box::pin(sql::set_head(c, DIALECT, hash)))
            .await
    }
}

impl super::AuditStorage for PostgresStorage {
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.worker
            .call(move |c| Box::pin(sql::append(c, DIALECT, record, Link::AsIs)))
            .map(|_| ())
    }

    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        self.worker
            .call(move |c| Box::pin(sql::append(c, DIALECT, record, Link::Last)))
    }

    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &ChainScope,
    ) -> AuditResult<AuditRecord> {
        let link = Link::Scope(scope.clone());
        self.worker
            .call(move |c| Box::pin(sql::append(c, DIALECT, record, link)))
    }

    fn scoped_head(&self, scope: &ChainScope) -> AuditResult<Option<String>> {
        let scope = scope.clone();
        self.worker
            .call(move |c| Box::pin(async move { sql::scoped_head(c, DIALECT, &scope).await }))
    }

    /// A chain head that is not the hash of the last row: rows were removed
    /// or the head was changed.
    fn storage_faults(&self) -> AuditResult<Vec<StorageFault>> {
        self.worker.call(|c| Box::pin(sql::faults(c, DIALECT)))
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.worker
            .call(move |c| Box::pin(sql::get(c, DIALECT, id)))
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        self.worker.call(|c| Box::pin(sql::all(c, DIALECT)))
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let statute_id = statute_id.to_string();
        self.worker
            .call(move |c| Box::pin(async move { sql::by_statute(c, DIALECT, &statute_id).await }))
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.worker
            .call(move |c| Box::pin(sql::by_subject(c, DIALECT, subject_id)))
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        self.worker
            .call(move |c| Box::pin(sql::by_time_range(c, DIALECT, start, end)))
    }

    fn count(&self) -> AuditResult<usize> {
        self.worker.call(|c| Box::pin(sql::count(c, DIALECT)))
    }

    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        self.worker.call(|c| Box::pin(sql::head(c, DIALECT)))
    }

    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        self.worker
            .call(move |c| Box::pin(sql::set_head(c, DIALECT, hash)))
    }
}

#[cfg(test)]
#[path = "postgres_tests.rs"]
mod tests;
