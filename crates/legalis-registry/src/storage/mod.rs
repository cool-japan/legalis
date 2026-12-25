//! Storage backend implementations for persistent statute storage.
//!
//! Two Pure-Rust backends are provided:
//!
//! - [`SqliteBackend`] (feature `sqlite`) stores statutes in a SQLite database
//!   file through `oxisql-sqlite-compat`, a C-free SQLite-compatible engine.
//! - [`PostgresBackend`] (feature `postgres`) stores statutes in PostgreSQL
//!   through pooled `oxisql-postgres` / `tokio-postgres` connections,
//!   TLS-encrypted unless clear text is explicitly allowed
//!   ([`PostgresOptions`]).
//!
//! Both backends create and migrate their schema on open. The schema version
//! is recorded in the `registry_schema_version` table; opening a database
//! written by a newer release is refused rather than risking data loss. See
//! [`CURRENT_SCHEMA_VERSION`].
//!
//! Every database error is reported as [`RegistryError::InvalidOperation`]
//! with a message prefixed by the backend name; driver types never appear in
//! this module's public API.

use super::*;

mod codec;
mod ops;
mod schema;

#[cfg(feature = "postgres")]
mod pg_tls;
#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "sqlite")]
mod sqlite;

#[cfg(feature = "postgres")]
pub use pg_tls::{DEFAULT_MAX_CONNECTIONS, PostgresOptions, PostgresTls};
#[cfg(feature = "postgres")]
pub use postgres::PostgresBackend;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteBackend;

pub use schema::CURRENT_SCHEMA_VERSION;

/// Storage backend trait for statute persistence.
///
/// A statute is identified by its statute ID; every stored version is kept.
/// Methods that return "statutes" (as opposed to versions) consider each
/// statute once, at its highest stored version.
#[cfg(feature = "async")]
#[async_trait::async_trait]
pub trait StorageBackend: Send + Sync {
    /// Stores a statute entry.
    ///
    /// Storing an entry whose statute ID and version already exist replaces
    /// the stored version completely.
    async fn store(&self, entry: &StatuteEntry) -> RegistryResult<()>;

    /// Retrieves the latest version of a statute by ID.
    async fn get(&self, statute_id: &str) -> RegistryResult<Option<StatuteEntry>>;

    /// Retrieves a specific version of a statute.
    async fn get_version(
        &self,
        statute_id: &str,
        version: u32,
    ) -> RegistryResult<Option<StatuteEntry>>;

    /// Lists all statutes (latest version of each), ordered by statute ID.
    async fn list(&self) -> RegistryResult<Vec<StatuteEntry>>;

    /// Lists one page of statutes (latest version of each), ordered by
    /// statute ID: at most `limit` entries, skipping the first `offset`.
    ///
    /// The provided implementation pages over [`StorageBackend::list`];
    /// the bundled backends override it with a database-side query.
    async fn list_page(&self, offset: usize, limit: usize) -> RegistryResult<Vec<StatuteEntry>> {
        let mut all = self.list().await?;
        all.sort_by(|a, b| a.statute.id.cmp(&b.statute.id));
        Ok(all.into_iter().skip(offset).take(limit).collect())
    }

    /// Lists all versions of a statute in ascending order.
    async fn list_versions(&self, statute_id: &str) -> RegistryResult<Vec<u32>>;

    /// Deletes a statute with all of its versions.
    ///
    /// Deleting a statute that does not exist is not an error.
    async fn delete(&self, statute_id: &str) -> RegistryResult<()>;

    /// Searches statutes (latest version of each) by jurisdiction.
    async fn find_by_jurisdiction(&self, jurisdiction: &str) -> RegistryResult<Vec<StatuteEntry>>;

    /// Searches statutes (latest version of each) carrying exactly this tag.
    async fn find_by_tag(&self, tag: &str) -> RegistryResult<Vec<StatuteEntry>>;

    /// Counts distinct statutes.
    async fn count(&self) -> RegistryResult<usize>;
}
