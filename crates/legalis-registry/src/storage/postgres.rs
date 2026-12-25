//! PostgreSQL storage backend on the Pure-Rust `oxisql-postgres` /
//! `oxisql-pool` / `tokio-postgres` stack.
//!
//! Connections are encrypted unless the caller explicitly allows clear text
//! (see [`PostgresOptions`]): TLS connections go through `oxisql-postgres`
//! with rustls configured by [`legalis_net::TlsOptions`]; clear-text
//! connections use the `oxisql-pool` pool.
//!
//! Parameters are sent as text and cast on the server
//! (`$n::text::uuid`, `::timestamptz`, `::jsonb`), because the driver binds
//! UUID, timestamp and JSON values as text. Timestamps are stored as
//! `TIMESTAMPTZ`, which keeps microsecond precision: sub-microsecond digits
//! of a stored `DateTime<Utc>` are rounded by the server.

use super::codec::{EncodedEntry, db_error, encode};
use super::ops;
use super::pg_tls::{PostgresOptions, PostgresTls, TlsPool};
use super::schema::{self, Dialect};
use super::*;
use oxisql_core::{Connection, ConnectionPool, Transaction};
use oxisql_pool::postgres::OxidbPgPool;
use oxisql_postgres::PgConnection;
use std::future::Future;
use std::sync::Arc;

const DIALECT: Dialect = Dialect::Postgres;
const BACKEND: &str = "postgres";

/// PostgreSQL storage backend with connection pooling.
///
/// Connections are TLS-encrypted (`sslmode=require`, server certificate and
/// host name verified) unless the caller explicitly allowed clear text with
/// [`PostgresOptions::allow_clear_text`] or an `sslmode=disable` URL. Every
/// operation runs on its own Tokio task, so a caller that stops awaiting an
/// operation never returns a connection with an open transaction to the
/// pool.
///
/// Requires a Tokio runtime.
#[derive(Clone)]
pub struct PostgresBackend {
    pool: Pool,
}

/// The two pools: clear text through `oxisql-pool`, TLS through
/// `oxisql-postgres`.
#[derive(Clone)]
enum Pool {
    ClearText(OxidbPgPool),
    Tls(Arc<TlsPool>),
}

/// A connection lent to one operation.
enum Lent {
    Pooled(Box<dyn Connection + Send>),
    Tls(Arc<PgConnection>),
}

impl Lent {
    fn as_ref(&self) -> &(dyn Connection + Send) {
        match self {
            Lent::Pooled(conn) => conn.as_ref(),
            Lent::Tls(conn) => conn.as_ref(),
        }
    }
}

impl std::fmt::Debug for PostgresBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresBackend")
            .field("max_connections", &self.max_connections())
            .field("tls", &self.is_tls())
            .finish_non_exhaustive()
    }
}

impl PostgresBackend {
    /// Connects to the database named by `database_url`
    /// (`postgres://user:password@host:port/dbname`) and brings its schema up
    /// to date.
    ///
    /// The connection is TLS-encrypted with the Mozilla public roots
    /// trusted, unless the URL says `sslmode=disable` (clear text, chosen
    /// explicitly). Use [`PostgresBackend::connect`] for a private CA, client
    /// certificates or a pool size.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if the URL is invalid or
    /// asks for a TLS mode with a clear-text fall-back (`sslmode=prefer`),
    /// the server cannot be reached or refuses TLS, or the database schema
    /// is newer than [`CURRENT_SCHEMA_VERSION`].
    pub async fn new(database_url: &str) -> RegistryResult<Self> {
        Self::connect(PostgresOptions::from_url(database_url)?).await
    }

    /// Connects with explicit options and brings the schema up to date.
    ///
    /// # Errors
    ///
    /// As for [`PostgresBackend::new`].
    pub async fn connect(options: PostgresOptions) -> RegistryResult<Self> {
        let pool = match options.tls_mode() {
            PostgresTls::Required(tls) => Pool::Tls(Arc::new(TlsPool::new(&options, tls)?)),
            PostgresTls::AllowClearText => Pool::ClearText(
                OxidbPgPool::try_from_url(options.url())
                    .map_err(|e| db_error(BACKEND, "creating connection pool", e))?,
            ),
        };
        let backend = Self { pool };
        backend
            .run(|conn| async move { schema::migrate(conn.as_ref(), DIALECT).await.map(|_| ()) })
            .await?;
        Ok(backend)
    }

    /// Returns the schema version recorded in the database.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] on a database error.
    pub async fn schema_version(&self) -> RegistryResult<u32> {
        self.run(|conn| async move { schema::read_version(conn.as_ref(), DIALECT).await })
            .await
    }

    /// Checks that a pooled connection answers queries.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if it does not.
    pub async fn health_check(&self) -> RegistryResult<()> {
        self.run(|conn| async move {
            conn.as_ref()
                .ping()
                .await
                .map_err(|e| db_error(BACKEND, "health check", e))
        })
        .await
    }

    /// Maximum number of pooled connections.
    pub fn max_connections(&self) -> usize {
        match &self.pool {
            Pool::ClearText(pool) => pool.max_size(),
            Pool::Tls(pool) => pool.max_size(),
        }
    }

    /// Whether connections are TLS-encrypted.
    pub fn is_tls(&self) -> bool {
        matches!(self.pool, Pool::Tls(_))
    }

    /// Runs `op` on its own task with a pooled connection.
    async fn run<T, F, Fut>(&self, op: F) -> RegistryResult<T>
    where
        F: FnOnce(Lent) -> Fut + Send + 'static,
        Fut: Future<Output = RegistryResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        let pool = self.pool.clone();
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|e| db_error(BACKEND, "storage operations require a Tokio runtime", e))?;
        let task = runtime.spawn(async move {
            match pool {
                Pool::ClearText(pool) => {
                    let conn = ConnectionPool::get(&pool)
                        .await
                        .map_err(|e| db_error(BACKEND, "acquiring connection", e))?;
                    op(Lent::Pooled(conn)).await
                }
                Pool::Tls(pool) => {
                    let (conn, _permit) = pool.get().await?;
                    let result = op(Lent::Tls(Arc::clone(&conn))).await;
                    if result.is_ok() {
                        pool.put_back(conn);
                    }
                    result
                }
            }
        });
        match task.await {
            Ok(result) => result,
            Err(e) => Err(db_error(BACKEND, "storage task failed", e)),
        }
    }
}

/// Upserts one statute version, replaces its tag rows and advances the head.
async fn store_in(tx: &mut (dyn Transaction + '_), enc: &EncodedEntry) -> RegistryResult<()> {
    let err = |ctx: &str, e: oxisql_core::OxiSqlError| db_error(BACKEND, ctx, e);
    tx.execute(
        "INSERT INTO statutes (registry_id, statute_id, version, etag, status, \
         effective_date, expiry_date, amends, jurisdiction, created_at, modified_at, \
         statute_data, tags, statute_references, supersedes, metadata) \
         VALUES ($1::text::uuid, $2::text, $3::int8, $4::text, $5::text, \
         $6::text::timestamptz, $7::text::timestamptz, $8::text, $9::text, \
         $10::text::timestamptz, $11::text::timestamptz, $12::text::jsonb, \
         $13::text::jsonb, $14::text::jsonb, $15::text::jsonb, $16::text::jsonb) \
         ON CONFLICT (statute_id, version) DO UPDATE SET \
         registry_id = EXCLUDED.registry_id, etag = EXCLUDED.etag, \
         status = EXCLUDED.status, effective_date = EXCLUDED.effective_date, \
         expiry_date = EXCLUDED.expiry_date, amends = EXCLUDED.amends, \
         jurisdiction = EXCLUDED.jurisdiction, created_at = EXCLUDED.created_at, \
         modified_at = EXCLUDED.modified_at, statute_data = EXCLUDED.statute_data, \
         tags = EXCLUDED.tags, statute_references = EXCLUDED.statute_references, \
         supersedes = EXCLUDED.supersedes, metadata = EXCLUDED.metadata",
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
    .map_err(|e| err("store: upserting version", e))?;
    tx.execute(
        "DELETE FROM statute_tags WHERE statute_id = $1::text AND version = $2::int8",
        &[&enc.statute_id, &enc.version],
    )
    .await
    .map_err(|e| err("store: clearing tags", e))?;
    for tag in &enc.distinct_tags {
        tx.execute(
            "INSERT INTO statute_tags (statute_id, version, tag) \
             VALUES ($1::text, $2::int8, $3::text) ON CONFLICT DO NOTHING",
            &[&enc.statute_id, &enc.version, tag],
        )
        .await
        .map_err(|e| err("store: inserting tag", e))?;
    }
    tx.execute(
        "INSERT INTO statute_heads (statute_id, latest_version) VALUES ($1::text, $2::int8) \
         ON CONFLICT (statute_id) DO UPDATE SET \
         latest_version = GREATEST(statute_heads.latest_version, EXCLUDED.latest_version)",
        &[&enc.statute_id, &enc.version],
    )
    .await
    .map_err(|e| err("store: advancing head", e))?;
    Ok(())
}

#[async_trait::async_trait]
impl StorageBackend for PostgresBackend {
    async fn store(&self, entry: &StatuteEntry) -> RegistryResult<()> {
        let enc = encode(BACKEND, entry)?;
        self.run(move |conn| async move {
            let mut tx = ops::begin(conn.as_ref(), DIALECT, "store").await?;
            let result = store_in(tx.as_mut(), &enc).await;
            ops::finish(tx, DIALECT, "store", result).await
        })
        .await
    }

    async fn get(&self, statute_id: &str) -> RegistryResult<Option<StatuteEntry>> {
        let id = statute_id.to_string();
        self.run(move |conn| async move { ops::get(conn.as_ref(), DIALECT, &id).await })
            .await
    }

    async fn get_version(
        &self,
        statute_id: &str,
        version: u32,
    ) -> RegistryResult<Option<StatuteEntry>> {
        let id = statute_id.to_string();
        self.run(
            move |conn| async move { ops::get_version(conn.as_ref(), DIALECT, &id, version).await },
        )
        .await
    }

    async fn list(&self) -> RegistryResult<Vec<StatuteEntry>> {
        self.run(|conn| async move { ops::list(conn.as_ref(), DIALECT).await })
            .await
    }

    async fn list_page(&self, offset: usize, limit: usize) -> RegistryResult<Vec<StatuteEntry>> {
        self.run(
            move |conn| async move { ops::list_page(conn.as_ref(), DIALECT, offset, limit).await },
        )
        .await
    }

    async fn list_versions(&self, statute_id: &str) -> RegistryResult<Vec<u32>> {
        let id = statute_id.to_string();
        self.run(move |conn| async move { ops::list_versions(conn.as_ref(), DIALECT, &id).await })
            .await
    }

    async fn delete(&self, statute_id: &str) -> RegistryResult<()> {
        let id = statute_id.to_string();
        self.run(move |conn| async move {
            let mut tx = ops::begin(conn.as_ref(), DIALECT, "delete").await?;
            let result = ops::delete_in(tx.as_mut(), DIALECT, &id).await;
            ops::finish(tx, DIALECT, "delete", result).await
        })
        .await
    }

    async fn find_by_jurisdiction(&self, jurisdiction: &str) -> RegistryResult<Vec<StatuteEntry>> {
        let j = jurisdiction.to_string();
        self.run(
            move |conn| async move { ops::find_by_jurisdiction(conn.as_ref(), DIALECT, &j).await },
        )
        .await
    }

    async fn find_by_tag(&self, tag: &str) -> RegistryResult<Vec<StatuteEntry>> {
        let tag = tag.to_string();
        self.run(move |conn| async move { ops::find_by_tag(conn.as_ref(), DIALECT, &tag).await })
            .await
    }

    async fn count(&self) -> RegistryResult<usize> {
        self.run(|conn| async move { ops::count(conn.as_ref(), DIALECT).await })
            .await
    }
}
