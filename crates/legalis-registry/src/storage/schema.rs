//! Schema definition and migrations for the SQL storage backends.
//!
//! The applied schema version is recorded in `registry_schema_version`
//! (one row per applied migration). Opening a database runs every migration
//! newer than the recorded version inside a single transaction; a database
//! whose recorded version is newer than [`CURRENT_SCHEMA_VERSION`] is
//! refused.
//!
//! History: releases up to 0.1.6 declared a column named `references`, a
//! reserved word in both SQLite and PostgreSQL, so their schema never parsed
//! and no database created by them can exist. Version 1 is therefore the
//! first schema that was ever written; it names the column
//! `statute_references`.
//!
//! Version 2 widens the statute version columns (`statutes.version`,
//! `statute_heads.latest_version`, `statute_tags.version`) to PostgreSQL
//! `BIGINT`: version 1 declared them `INTEGER` (int4), which cannot hold
//! `u32` versions above 2^31 - 1. SQLite's `INTEGER` storage class is
//! already 64-bit, so version 2 has no SQLite statements; it is still
//! recorded so both backends report the same schema version.

use super::codec::{db_error, format_timestamp};
use super::*;
use oxisql_core::{Connection, Transaction, Value};

/// The schema version written by this release.
pub const CURRENT_SCHEMA_VERSION: u32 = 2;

/// SQL dialect of a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    #[cfg(feature = "sqlite")]
    Sqlite,
    #[cfg(feature = "postgres")]
    Postgres,
}

impl Dialect {
    pub(super) fn backend_name(self) -> &'static str {
        match self {
            #[cfg(feature = "sqlite")]
            Dialect::Sqlite => "sqlite",
            #[cfg(feature = "postgres")]
            Dialect::Postgres => "postgres",
        }
    }
}

struct Migration {
    version: u32,
    #[cfg_attr(not(feature = "sqlite"), allow(dead_code))]
    sqlite: &'static [&'static str],
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    postgres: &'static [&'static str],
}

impl Migration {
    fn statements(&self, dialect: Dialect) -> &'static [&'static str] {
        match dialect {
            #[cfg(feature = "sqlite")]
            Dialect::Sqlite => self.sqlite,
            #[cfg(feature = "postgres")]
            Dialect::Postgres => self.postgres,
        }
    }
}

const VERSION_TABLE: &str = "CREATE TABLE IF NOT EXISTS registry_schema_version (\
     version INTEGER NOT NULL PRIMARY KEY, \
     applied_at TEXT NOT NULL)";

/// Arbitrary constant key for the PostgreSQL advisory lock that serialises
/// concurrent migrations of the same database.
#[cfg(feature = "postgres")]
const PG_MIGRATION_LOCK: &str = "SELECT pg_advisory_xact_lock(7305863541906042881)";

/// All migrations in ascending version order.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sqlite: &[
            "CREATE TABLE statutes (\
            statute_id TEXT NOT NULL, \
            version INTEGER NOT NULL, \
            registry_id TEXT NOT NULL, \
            etag TEXT NOT NULL, \
            status TEXT NOT NULL, \
            effective_date TEXT, \
            expiry_date TEXT, \
            amends TEXT, \
            jurisdiction TEXT NOT NULL, \
            created_at TEXT NOT NULL, \
            modified_at TEXT NOT NULL, \
            statute_data TEXT NOT NULL, \
            tags TEXT NOT NULL, \
            statute_references TEXT NOT NULL, \
            supersedes TEXT NOT NULL, \
            metadata TEXT NOT NULL, \
            PRIMARY KEY (statute_id, version))",
            "CREATE TABLE statute_heads (\
            statute_id TEXT NOT NULL PRIMARY KEY, \
            latest_version INTEGER NOT NULL)",
            "CREATE TABLE statute_tags (\
            statute_id TEXT NOT NULL, \
            version INTEGER NOT NULL, \
            tag TEXT NOT NULL, \
            PRIMARY KEY (statute_id, version, tag))",
            "CREATE INDEX legalis_registry_statutes_jurisdiction ON statutes (jurisdiction)",
            "CREATE INDEX legalis_registry_statute_tags_tag ON statute_tags (tag)",
        ],
        postgres: &[
            "CREATE TABLE statutes (\
            statute_id TEXT NOT NULL, \
            version INTEGER NOT NULL, \
            registry_id UUID NOT NULL, \
            etag TEXT NOT NULL, \
            status TEXT NOT NULL, \
            effective_date TIMESTAMPTZ, \
            expiry_date TIMESTAMPTZ, \
            amends TEXT, \
            jurisdiction TEXT NOT NULL, \
            created_at TIMESTAMPTZ NOT NULL, \
            modified_at TIMESTAMPTZ NOT NULL, \
            statute_data JSONB NOT NULL, \
            tags JSONB NOT NULL, \
            statute_references JSONB NOT NULL, \
            supersedes JSONB NOT NULL, \
            metadata JSONB NOT NULL, \
            PRIMARY KEY (statute_id, version))",
            "CREATE TABLE statute_heads (\
            statute_id TEXT NOT NULL PRIMARY KEY, \
            latest_version INTEGER NOT NULL)",
            "CREATE TABLE statute_tags (\
            statute_id TEXT NOT NULL, \
            version INTEGER NOT NULL, \
            tag TEXT NOT NULL, \
            PRIMARY KEY (statute_id, version, tag), \
            FOREIGN KEY (statute_id, version) \
                REFERENCES statutes (statute_id, version) ON DELETE CASCADE)",
            "CREATE INDEX legalis_registry_statutes_jurisdiction ON statutes (jurisdiction)",
            "CREATE INDEX legalis_registry_statutes_status ON statutes (status)",
            "CREATE INDEX legalis_registry_statute_tags_tag ON statute_tags (tag)",
        ],
    },
    Migration {
        version: 2,
        // SQLite INTEGER columns already store 64-bit values.
        sqlite: &[],
        postgres: &[
            "ALTER TABLE statute_tags ALTER COLUMN version TYPE BIGINT",
            "ALTER TABLE statutes ALTER COLUMN version TYPE BIGINT",
            "ALTER TABLE statute_heads ALTER COLUMN latest_version TYPE BIGINT",
        ],
    },
];

fn max_version(dialect: Dialect, rows: &[oxisql_core::Row]) -> RegistryResult<u32> {
    let backend = dialect.backend_name();
    match rows.first().and_then(|r| r.get_by_index(0)) {
        None | Some(Value::Null) => Ok(0),
        Some(Value::I64(v)) => u32::try_from(*v).map_err(|_| {
            db_error(
                backend,
                "reading schema version",
                format!("invalid schema version {v}"),
            )
        }),
        Some(other) => Err(db_error(
            backend,
            "reading schema version",
            format!("unexpected value {other:?}"),
        )),
    }
}

/// Applies the missing migrations; sets `writing` once
/// [`ops::start_writing`] was called.
async fn migrate_in(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    writing: &mut bool,
) -> RegistryResult<u32> {
    let backend = dialect.backend_name();
    let err = |ctx: &str, e: oxisql_core::OxiSqlError| db_error(backend, ctx, e);

    #[cfg(feature = "postgres")]
    if dialect == Dialect::Postgres {
        tx.execute(PG_MIGRATION_LOCK, &[])
            .await
            .map_err(|e| err("locking for migration", e))?;
    }
    tx.execute(VERSION_TABLE, &[])
        .await
        .map_err(|e| err("creating schema version table", e))?;
    let rows = tx
        .query("SELECT MAX(version) FROM registry_schema_version", &[])
        .await
        .map_err(|e| err("reading schema version", e))?;
    let current = max_version(dialect, &rows)?;
    if current > CURRENT_SCHEMA_VERSION {
        return Err(db_error(
            backend,
            "opening database",
            format!(
                "database schema version {current} is newer than schema version \
                 {CURRENT_SCHEMA_VERSION} supported by this release"
            ),
        ));
    }
    if current == CURRENT_SCHEMA_VERSION {
        return Ok(current);
    }
    ops::start_writing(tx, dialect, "migration").await?;
    *writing = true;
    for migration in MIGRATIONS.iter().filter(|m| m.version > current) {
        let ctx = format!("applying schema migration {}", migration.version);
        for statement in migration.statements(dialect) {
            tx.execute(statement, &[]).await.map_err(|e| err(&ctx, e))?;
        }
        let applied_at = format_timestamp(&Utc::now());
        tx.execute(
            "INSERT INTO registry_schema_version (version, applied_at) VALUES ($1, $2)",
            &[&i64::from(migration.version), &applied_at],
        )
        .await
        .map_err(|e| err(&ctx, e))?;
    }
    Ok(CURRENT_SCHEMA_VERSION)
}

/// Creates or upgrades the schema; returns the resulting schema version.
pub(super) async fn migrate(conn: &dyn Connection, dialect: Dialect) -> RegistryResult<u32> {
    let backend = dialect.backend_name();
    let mut tx = conn
        .transaction()
        .await
        .map_err(|e| db_error(backend, "starting migration transaction", e))?;
    let mut writing = false;
    match migrate_in(tx.as_mut(), dialect, &mut writing).await {
        Ok(version) => {
            tx.commit()
                .await
                .map_err(|e| db_error(backend, "committing migration", e))?;
            Ok(version)
        }
        Err(e) => {
            ops::undo(tx, dialect, writing).await;
            Err(e)
        }
    }
}

/// Reads the recorded schema version (0 when none is recorded).
pub(super) async fn read_version(conn: &dyn Connection, dialect: Dialect) -> RegistryResult<u32> {
    let rows = conn
        .query("SELECT MAX(version) FROM registry_schema_version", &[])
        .await
        .map_err(|e| db_error(dialect.backend_name(), "reading schema version", e))?;
    max_version(dialect, &rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_ascending_and_end_at_current() {
        let versions: Vec<u32> = MIGRATIONS.iter().map(|m| m.version).collect();
        let mut sorted = versions.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(versions, sorted);
        assert_eq!(versions.last().copied(), Some(CURRENT_SCHEMA_VERSION));
    }

    #[test]
    fn no_statement_uses_the_reserved_references_column() {
        for m in MIGRATIONS {
            for s in m.sqlite.iter().chain(m.postgres.iter()) {
                for part in s.split([',', '(']) {
                    let first = part.split_whitespace().next().unwrap_or("");
                    assert_ne!(first.to_ascii_lowercase(), "references", "{s}");
                }
            }
        }
    }
}
