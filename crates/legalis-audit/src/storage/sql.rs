//! Statements, schema migrations and row decoding shared by the SQLite and
//! PostgreSQL back ends.
//!
//! # Schema
//!
//! The applied schema version is recorded in `audit_schema_version` (one
//! row per applied migration). Opening a database runs every newer
//! migration inside one transaction; a database recorded as newer than
//! [`AUDIT_SCHEMA_VERSION`] is refused.
//!
//! * Version 1 is the schema of 0.1.6 (`audit_records`, `metadata`). A
//!   database written by 0.1.6 has no version table; it is recognised by its
//!   `audit_records` table and adopted as version 1.
//! * Version 2 adds `seq`, a monotonic sequence per record that gives the
//!   chain order (records written within the same second came back in an
//!   arbitrary order before, which made verification report a broken chain),
//!   and `timestamp_exact`, the record's timestamp in RFC 3339 with full
//!   precision (the hash covers it; the `timestamp` column keeps seconds in
//!   SQLite and microseconds in PostgreSQL). Existing rows get their `seq`
//!   by following each hash chain from its first record (tenants that share a
//!   database have one each); rows that are on no chain follow in timestamp
//!   order.
//!
//! # Appends
//!
//! [`append`] reads the last record, links the new one onto it, inserts it
//! with the next sequence number and moves the stored head in one
//! transaction (in PostgreSQL also under a transaction-scoped advisory
//! lock), so a crash or a concurrent writer can neither leave the head
//! behind nor link two records onto one predecessor. The stored head is
//! always the hash of the last row; an append that finds it to be anything
//! else is refused, because it would erase the evidence of removed rows.
//!
//! # Timestamps
//!
//! A record whose timestamp RFC 3339 cannot carry (years before 0 or after
//! 9999) is refused with [`AuditError::InvalidRecord`]: it could not be read
//! back.

use super::{ChainScope, HeadScan, Link, StorageFault};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, SecondsFormat, Utc};
use oxisql_core::{Connection, Row, Transaction, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The schema version written by this release.
pub const AUDIT_SCHEMA_VERSION: u32 = 2;

/// SQL dialect of a back end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    Sqlite,
    #[cfg(feature = "postgres")]
    Postgres,
}

/// Arbitrary constant key of the PostgreSQL advisory lock that serialises
/// migrations and appends of one database.
#[cfg(feature = "postgres")]
const PG_LOCK: &str = "SELECT pg_advisory_xact_lock(5271009384112771101)";

const VERSION_TABLE: &str = "CREATE TABLE IF NOT EXISTS audit_schema_version (\
     version INTEGER NOT NULL PRIMARY KEY, \
     applied_at TEXT NOT NULL)";

const SQLITE_V1: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS audit_records (
        id TEXT PRIMARY KEY,
        timestamp INTEGER NOT NULL,
        event_type TEXT NOT NULL,
        actor TEXT NOT NULL,
        statute_id TEXT NOT NULL,
        subject_id TEXT NOT NULL,
        context TEXT NOT NULL,
        result TEXT NOT NULL,
        previous_hash TEXT,
        record_hash TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_statute_id ON audit_records(statute_id)",
    "CREATE INDEX IF NOT EXISTS idx_subject_id ON audit_records(subject_id)",
    "CREATE INDEX IF NOT EXISTS idx_timestamp ON audit_records(timestamp)",
    "CREATE TABLE IF NOT EXISTS metadata (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
];

const SQLITE_V2: &[&str] = &[
    "ALTER TABLE audit_records ADD COLUMN seq INTEGER",
    "ALTER TABLE audit_records ADD COLUMN timestamp_exact TEXT",
];

const SQLITE_V2_INDEX: &str = "CREATE INDEX IF NOT EXISTS idx_seq ON audit_records(seq)";

#[cfg(feature = "postgres")]
const PG_V1: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS audit_records (
        id UUID PRIMARY KEY,
        timestamp TIMESTAMPTZ NOT NULL,
        event_type JSONB NOT NULL,
        actor JSONB NOT NULL,
        statute_id TEXT NOT NULL,
        subject_id UUID NOT NULL,
        context JSONB NOT NULL,
        result JSONB NOT NULL,
        previous_hash TEXT,
        record_hash TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_statute_id ON audit_records(statute_id)",
    "CREATE INDEX IF NOT EXISTS idx_subject_id ON audit_records(subject_id)",
    "CREATE INDEX IF NOT EXISTS idx_timestamp ON audit_records(timestamp)",
    "CREATE TABLE IF NOT EXISTS metadata (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
];

#[cfg(feature = "postgres")]
const PG_V2: &[&str] = &[
    "ALTER TABLE audit_records ADD COLUMN IF NOT EXISTS seq BIGINT",
    "ALTER TABLE audit_records ADD COLUMN IF NOT EXISTS timestamp_exact TEXT",
];

#[cfg(feature = "postgres")]
const PG_V2_INDEX: &str =
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_audit_records_seq ON audit_records(seq)";

impl Dialect {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Dialect::Sqlite => "sqlite",
            #[cfg(feature = "postgres")]
            Dialect::Postgres => "postgres",
        }
    }

    /// The projection decoded by [`decode_row`].
    fn columns(self) -> &'static str {
        match self {
            Dialect::Sqlite => {
                "id, timestamp, event_type, actor, statute_id, subject_id, context, result, \
                 previous_hash, record_hash, timestamp_exact"
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                "id::text, to_char(timestamp AT TIME ZONE 'UTC', \
                 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), event_type::text, actor::text, \
                 statute_id, subject_id::text, context::text, result::text, previous_hash, \
                 record_hash, timestamp_exact"
            }
        }
    }

    fn uuid_param(self, n: usize) -> String {
        match self {
            Dialect::Sqlite => format!("${n}"),
            #[cfg(feature = "postgres")]
            Dialect::Postgres => format!("${n}::text::uuid"),
        }
    }

    fn select(self, filter: &str) -> String {
        format!(
            "SELECT {} FROM audit_records {filter} ORDER BY seq ASC",
            self.columns()
        )
    }
}

pub(crate) fn db_error(dialect: Dialect, what: &str, e: impl std::fmt::Display) -> AuditError {
    AuditError::StorageError(format!("{}: {what}: {e}", dialect.name()))
}

fn text(row: &Row, idx: usize, name: &str) -> AuditResult<String> {
    match row.get_by_index(idx) {
        Some(Value::Text(s)) => Ok(s.clone()),
        Some(other) => Err(AuditError::StorageError(format!(
            "column {name}: expected text, got {}",
            other.type_name()
        ))),
        None => Err(AuditError::StorageError(format!(
            "column {name} missing from result row"
        ))),
    }
}

fn opt_text(row: &Row, idx: usize, name: &str) -> AuditResult<Option<String>> {
    match row.get_by_index(idx) {
        Some(Value::Null) | None => Ok(None),
        Some(Value::Text(s)) => Ok(Some(s.clone())),
        Some(other) => Err(AuditError::StorageError(format!(
            "column {name}: expected text or null, got {}",
            other.type_name()
        ))),
    }
}

fn opt_int(row: &Row, idx: usize, name: &str) -> AuditResult<Option<i64>> {
    match row.get_by_index(idx) {
        Some(Value::Null) | None => Ok(None),
        Some(Value::I64(n)) => Ok(Some(*n)),
        Some(other) => Err(AuditError::StorageError(format!(
            "column {name}: expected integer, got {}",
            other.type_name()
        ))),
    }
}

fn parse_uuid(s: &str, name: &str) -> AuditResult<Uuid> {
    Uuid::parse_str(s)
        .map_err(|e| AuditError::StorageError(format!("invalid UUID in column {name}: {e}")))
}

fn parse_time(s: &str, name: &str) -> AuditResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| AuditError::StorageError(format!("invalid timestamp in column {name}: {e}")))
}

/// The exact timestamp text stored in `timestamp_exact`.
fn exact_time(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Decodes a row of [`Dialect::columns`].
fn decode_row(dialect: Dialect, row: &Row) -> AuditResult<AuditRecord> {
    let timestamp = match opt_text(row, 10, "timestamp_exact")? {
        Some(exact) => parse_time(&exact, "timestamp_exact")?,
        None => match dialect {
            Dialect::Sqlite => {
                let secs = opt_int(row, 1, "timestamp")?.ok_or_else(|| {
                    AuditError::StorageError("column timestamp is null".to_string())
                })?;
                DateTime::from_timestamp(secs, 0).ok_or_else(|| {
                    AuditError::StorageError(format!("timestamp out of range: {secs}"))
                })?
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => parse_time(&text(row, 1, "timestamp")?, "timestamp")?,
        },
    };
    Ok(AuditRecord {
        id: parse_uuid(&text(row, 0, "id")?, "id")?,
        timestamp,
        event_type: serde_json::from_str(&text(row, 2, "event_type")?)?,
        actor: serde_json::from_str(&text(row, 3, "actor")?)?,
        statute_id: text(row, 4, "statute_id")?,
        subject_id: parse_uuid(&text(row, 5, "subject_id")?, "subject_id")?,
        context: serde_json::from_str(&text(row, 6, "context")?)?,
        result: serde_json::from_str(&text(row, 7, "result")?)?,
        previous_hash: opt_text(row, 8, "previous_hash")?,
        record_hash: text(row, 9, "record_hash")?,
    })
}

fn decode_rows(dialect: Dialect, rows: &[Row]) -> AuditResult<Vec<AuditRecord>> {
    rows.iter().map(|r| decode_row(dialect, r)).collect()
}

async fn table_exists(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    table: &str,
) -> AuditResult<bool> {
    let sql = match dialect {
        Dialect::Sqlite => "SELECT name FROM sqlite_master WHERE type = 'table' AND name = $1",
        #[cfg(feature = "postgres")]
        Dialect::Postgres => "SELECT to_regclass($1::text)::text",
    };
    let rows = tx
        .query(sql, &[&table])
        .await
        .map_err(|e| db_error(dialect, "inspecting the schema", e))?;
    Ok(rows
        .first()
        .and_then(|r| r.get_by_index(0))
        .is_some_and(|v| !matches!(v, Value::Null)))
}

async fn exec_all(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    what: &str,
    statements: &[&str],
) -> AuditResult<()> {
    for statement in statements {
        tx.execute(statement, &[])
            .await
            .map_err(|e| db_error(dialect, what, e))?;
    }
    Ok(())
}

async fn record_version(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    version: u32,
) -> AuditResult<()> {
    let applied_at = exact_time(&Utc::now());
    tx.execute(
        "INSERT INTO audit_schema_version (version, applied_at) VALUES ($1, $2)",
        &[&i64::from(version), &applied_at],
    )
    .await
    .map_err(|e| db_error(dialect, "recording the schema version", e))?;
    Ok(())
}

/// Gives every row a `seq` by following the hash chain from its first record.
async fn backfill_sequence(tx: &mut (dyn Transaction + '_), dialect: Dialect) -> AuditResult<()> {
    let id_col = match dialect {
        Dialect::Sqlite => "id",
        #[cfg(feature = "postgres")]
        Dialect::Postgres => "id::text",
    };
    let rows = tx
        .query(
            &format!(
                "SELECT {id_col}, previous_hash, record_hash FROM audit_records \
                 ORDER BY timestamp ASC, id ASC"
            ),
            &[],
        )
        .await
        .map_err(|e| db_error(dialect, "reading rows to number", e))?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in &rows {
        entries.push((
            text(row, 0, "id")?,
            opt_text(row, 1, "previous_hash")?,
            text(row, 2, "record_hash")?,
        ));
    }
    // successors[hash] = rows linking onto it, in timestamp order.
    let mut successors: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for (i, (_, previous, _)) in entries.iter().enumerate() {
        match previous {
            Some(p) => successors.entry(p.as_str()).or_default().push(i),
            None => roots.push(i),
        }
    }
    let mut order = Vec::with_capacity(entries.len());
    let mut placed = HashSet::new();
    // One chain per root: the tenants sharing a database have one each.
    for root in roots {
        let mut cursor = Some(root);
        while let Some(i) = cursor {
            if !placed.insert(i) {
                break;
            }
            order.push(i);
            cursor = entries
                .get(i)
                .and_then(|(_, _, hash)| successors.get(hash.as_str()))
                .and_then(|next| next.iter().copied().find(|n| !placed.contains(n)));
        }
    }
    for i in 0..entries.len() {
        if placed.insert(i) {
            order.push(i);
        }
    }
    let sql = format!(
        "UPDATE audit_records SET seq = $1 WHERE id = {}",
        dialect.uuid_param(2)
    );
    for (seq, &i) in order.iter().enumerate() {
        let Some((id, _, _)) = entries.get(i) else {
            continue;
        };
        let seq = i64::try_from(seq + 1)
            .map_err(|_| AuditError::StorageError("too many rows to number".to_string()))?;
        tx.execute(&sql, &[&seq, id])
            .await
            .map_err(|e| db_error(dialect, "numbering rows", e))?;
    }
    Ok(())
}

async fn migrate_in(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    writing: &mut bool,
) -> AuditResult<u32> {
    #[cfg(feature = "postgres")]
    if dialect == Dialect::Postgres {
        tx.execute(PG_LOCK, &[])
            .await
            .map_err(|e| db_error(dialect, "locking for migration", e))?;
    }
    tx.execute(VERSION_TABLE, &[])
        .await
        .map_err(|e| db_error(dialect, "creating the schema version table", e))?;
    let rows = tx
        .query("SELECT MAX(version) FROM audit_schema_version", &[])
        .await
        .map_err(|e| db_error(dialect, "reading the schema version", e))?;
    let recorded = rows
        .first()
        .map(|r| opt_int(r, 0, "version"))
        .transpose()?
        .flatten()
        .unwrap_or(0);
    let mut current = u32::try_from(recorded)
        .map_err(|_| db_error(dialect, "reading the schema version", recorded))?;
    if current > AUDIT_SCHEMA_VERSION {
        return Err(db_error(
            dialect,
            "opening the database",
            format!(
                "schema version {current} is newer than version {AUDIT_SCHEMA_VERSION} \
                 supported by this release"
            ),
        ));
    }
    if current == AUDIT_SCHEMA_VERSION {
        return Ok(current);
    }
    start_writing(
        tx,
        dialect,
        "UPDATE audit_schema_version SET version = version WHERE version < 0",
        writing,
    )
    .await?;
    if current == 0 && table_exists(tx, dialect, "audit_records").await? {
        // Written by 0.1.6, which kept no version.
        record_version(tx, dialect, 1).await?;
        current = 1;
    }
    let (v1, v2, v2_index): (&[&str], &[&str], &str) = match dialect {
        Dialect::Sqlite => (SQLITE_V1, SQLITE_V2, SQLITE_V2_INDEX),
        #[cfg(feature = "postgres")]
        Dialect::Postgres => (PG_V1, PG_V2, PG_V2_INDEX),
    };
    if current < 1 {
        exec_all(tx, dialect, "applying schema version 1", v1).await?;
        record_version(tx, dialect, 1).await?;
    }
    if current < 2 {
        exec_all(tx, dialect, "applying schema version 2", v2).await?;
        backfill_sequence(tx, dialect).await?;
        exec_all(tx, dialect, "indexing the sequence", &[v2_index]).await?;
        record_version(tx, dialect, 2).await?;
    }
    Ok(AUDIT_SCHEMA_VERSION)
}

/// Makes `tx` a writing transaction with an update that changes nothing, so
/// that everything it reads from now on stays true until it ends (in
/// PostgreSQL the advisory lock does that), and records it in `writing` for
/// [`finish`].
async fn start_writing(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    no_change: &str,
    writing: &mut bool,
) -> AuditResult<()> {
    if dialect == Dialect::Sqlite {
        tx.execute(no_change, &[])
            .await
            .map_err(|e| db_error(dialect, "starting to write", e))?;
        tx.execute("SAVEPOINT legalis_audit", &[])
            .await
            .map_err(|e| db_error(dialect, "opening a savepoint", e))?;
    }
    *writing = true;
    Ok(())
}

/// A [`start_writing`] statement for a database with the current schema.
const HEAD_UNCHANGED: &str = "UPDATE metadata SET value = value WHERE key = 'last_hash'";

/// Commits `tx` after `result` succeeded, undoes it otherwise.
///
/// SQLite transactions are never ended with `ROLLBACK`, because the engine
/// (oxisqlite-core 0.4.1) handles it wrongly in two ways: without a write in
/// the transaction it drops transactions committed before (it restores the
/// end of the log noted at the connection's last write), and after a write it
/// keeps the write lock, so that every later write on the connection is
/// ignored without an error. Instead, the changes are undone with `ROLLBACK
/// TO` the savepoint of [`start_writing`] and the then unchanged transaction
/// is committed; one that is not `writing` has nothing to undo.
async fn finish<T>(
    mut tx: Box<dyn Transaction + '_>,
    dialect: Dialect,
    what: &str,
    writing: bool,
    result: AuditResult<T>,
) -> AuditResult<T> {
    let error = match result {
        Ok(value) => {
            tx.commit()
                .await
                .map_err(|e| db_error(dialect, &format!("committing {what}"), e))?;
            return Ok(value);
        }
        Err(error) => error,
    };
    // The operation's error is the one worth reporting.
    let undone = match dialect {
        Dialect::Sqlite if !writing => tx.commit().await,
        Dialect::Sqlite => match tx.execute("ROLLBACK TO legalis_audit", &[]).await {
            Ok(_) => tx.commit().await,
            Err(e) => {
                let _ = tx.rollback().await;
                Err(e)
            }
        },
        #[cfg(feature = "postgres")]
        Dialect::Postgres => tx.rollback().await,
    };
    if let Err(e) = undone {
        tracing::error!(error = %e, "{}: {what} could not be undone", dialect.name());
    }
    Err(error)
}

/// Creates or upgrades the schema; returns the resulting schema version.
pub(crate) async fn migrate(conn: &dyn Connection, dialect: Dialect) -> AuditResult<u32> {
    let mut tx = conn
        .transaction()
        .await
        .map_err(|e| db_error(dialect, "starting the migration", e))?;
    let mut writing = false;
    let result = migrate_in(tx.as_mut(), dialect, &mut writing).await;
    finish(tx, dialect, "the migration", writing, result).await
}

/// Reads the recorded schema version.
pub(crate) async fn schema_version(conn: &dyn Connection, dialect: Dialect) -> AuditResult<u32> {
    let rows = conn
        .query("SELECT MAX(version) FROM audit_schema_version", &[])
        .await
        .map_err(|e| db_error(dialect, "reading the schema version", e))?;
    let v = rows
        .first()
        .map(|r| opt_int(r, 0, "version"))
        .transpose()?
        .flatten()
        .unwrap_or(0);
    u32::try_from(v).map_err(|_| db_error(dialect, "reading the schema version", v))
}

/// The encoded columns of a record.
struct Encoded {
    id: String,
    timestamp_secs: i64,
    timestamp_exact: String,
    event_type: String,
    actor: String,
    subject_id: String,
    context: String,
    result: String,
}

fn encode(record: &AuditRecord) -> AuditResult<Encoded> {
    let timestamp_exact = exact_time(&record.timestamp);
    if parse_time(&timestamp_exact, "timestamp_exact").ok() != Some(record.timestamp) {
        return Err(AuditError::InvalidRecord(format!(
            "record {}: the timestamp {} cannot be stored (RFC 3339 has years 0 to 9999)",
            record.id, record.timestamp
        )));
    }
    Ok(Encoded {
        id: record.id.to_string(),
        timestamp_secs: record.timestamp.timestamp(),
        timestamp_exact,
        event_type: serde_json::to_string(&record.event_type)?,
        actor: serde_json::to_string(&record.actor)?,
        subject_id: record.subject_id.to_string(),
        context: serde_json::to_string(&record.context)?,
        result: serde_json::to_string(&record.result)?,
    })
}

async fn insert(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    record: &AuditRecord,
    seq: i64,
) -> AuditResult<()> {
    let e = encode(record)?;
    match dialect {
        Dialect::Sqlite => {
            tx.execute(
                "INSERT INTO audit_records (id, timestamp, event_type, actor, statute_id, \
                 subject_id, context, result, previous_hash, record_hash, seq, timestamp_exact) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
                &[
                    &e.id,
                    &e.timestamp_secs,
                    &e.event_type,
                    &e.actor,
                    &record.statute_id,
                    &e.subject_id,
                    &e.context,
                    &e.result,
                    &record.previous_hash,
                    &record.record_hash,
                    &seq,
                    &e.timestamp_exact,
                ],
            )
            .await
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            tx.execute(
                "INSERT INTO audit_records (id, timestamp, event_type, actor, statute_id, \
                 subject_id, context, result, previous_hash, record_hash, seq, timestamp_exact) \
                 VALUES ($1::text::uuid, $2::text::timestamptz, $3::text::jsonb, \
                 $4::text::jsonb, $5::text, $6::text::uuid, $7::text::jsonb, $8::text::jsonb, \
                 $9::text, $10::text, $11::int8, $12::text)",
                &[
                    &e.id,
                    &e.timestamp_exact,
                    &e.event_type,
                    &e.actor,
                    &record.statute_id,
                    &e.subject_id,
                    &e.context,
                    &e.result,
                    &record.previous_hash,
                    &record.record_hash,
                    &seq,
                    &e.timestamp_exact,
                ],
            )
            .await
        }
    }
    .map_err(|err| db_error(dialect, "inserting a record", err))?;
    Ok(())
}

async fn write_head(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    head: Option<&str>,
) -> AuditResult<()> {
    // Limbo (behind oxisql-sqlite-compat) has no upsert; inside the
    // transaction DELETE-then-INSERT is one atomic change.
    tx.execute("DELETE FROM metadata WHERE key = 'last_hash'", &[])
        .await
        .map_err(|e| db_error(dialect, "clearing the chain head", e))?;
    if let Some(h) = head {
        tx.execute(
            "INSERT INTO metadata (key, value) VALUES ('last_hash', $1)",
            &[&h],
        )
        .await
        .map_err(|e| db_error(dialect, "writing the chain head", e))?;
    }
    Ok(())
}

/// The last row: its sequence number and hash.
async fn last_row(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
) -> AuditResult<Option<(i64, String)>> {
    let rows = tx
        .query(
            "SELECT seq, record_hash FROM audit_records WHERE seq IS NOT NULL \
             ORDER BY seq DESC LIMIT 1",
            &[],
        )
        .await
        .map_err(|e| db_error(dialect, "reading the last record", e))?;
    rows.first()
        .map(|row| {
            Ok((
                opt_int(row, 0, "seq")?.unwrap_or(0),
                text(row, 1, "record_hash")?,
            ))
        })
        .transpose()
}

/// Describes a stored head that is not the hash of the last row.
fn head_mismatch(stored: Option<&str>, last: Option<&str>) -> Option<String> {
    let stored = stored?;
    match last {
        Some(last) if last == stored => None,
        Some(last) => Some(format!(
            "the stored chain head {stored} is not the last row ({last})"
        )),
        None => Some(format!(
            "the stored chain head is {stored} but there are no rows"
        )),
    }
}

/// Rows read at a time while looking for the head of one of several chains.
const SCAN_PAGE: i64 = 64;

/// The sequence number and record of a page of rows below `below`, newest
/// first.
fn page_sql(dialect: Dialect) -> String {
    format!(
        "SELECT {}, seq FROM audit_records WHERE seq < $1 ORDER BY seq DESC LIMIT {SCAN_PAGE}",
        dialect.columns()
    )
}

/// Feeds a page to `scan`; returns the bound of the next page, or `None`
/// when no older row is needed.
fn scan_page(dialect: Dialect, rows: &[Row], scan: &mut HeadScan<'_>) -> AuditResult<Option<i64>> {
    let mut below = None;
    for row in rows {
        if scan.visit(&decode_row(dialect, row)?) {
            return Ok(None);
        }
        below = opt_int(row, 11, "seq")?;
    }
    Ok(below)
}

async fn append_in(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    mut record: AuditRecord,
    link: Link,
    writing: &mut bool,
) -> AuditResult<AuditRecord> {
    #[cfg(feature = "postgres")]
    if dialect == Dialect::Postgres {
        tx.execute(PG_LOCK, &[])
            .await
            .map_err(|e| db_error(dialect, "locking for an append", e))?;
    }
    start_writing(tx, dialect, HEAD_UNCHANGED, writing).await?;
    let last = last_row(tx, dialect).await?;
    let stored = tx
        .query("SELECT value FROM metadata WHERE key = 'last_hash'", &[])
        .await
        .map_err(|e| db_error(dialect, "reading the chain head", e))?
        .first()
        .map(|row| text(row, 0, "value"))
        .transpose()?;
    if let Some(what) = head_mismatch(
        stored.as_deref(),
        last.as_ref().map(|(_, hash)| hash.as_str()),
    ) {
        // Moving the head now would erase the only trace of removed rows.
        return Err(AuditError::TamperDetected(format!(
            "{}: {what}; nothing was appended",
            dialect.name()
        )));
    }
    let (last_seq, last_hash) = match last {
        Some((seq, hash)) => (seq, Some(hash)),
        None => (0, None),
    };
    let seq = last_seq
        .checked_add(1)
        .ok_or_else(|| AuditError::StorageError("sequence exhausted".to_string()))?;
    match link {
        Link::AsIs => {}
        Link::Last => record.try_relink(last_hash)?,
        Link::Scope(scope) => {
            let mut scan = HeadScan::new(&scope);
            let mut below = Some(seq);
            while let Some(bound) = below {
                let rows = tx
                    .query(&page_sql(dialect), &[&bound])
                    .await
                    .map_err(|e| db_error(dialect, "looking for the chain head", e))?;
                below = scan_page(dialect, &rows, &mut scan)?;
            }
            record.try_relink(scan.finish()?)?;
        }
    }
    insert(tx, dialect, &record, seq).await?;
    write_head(tx, dialect, Some(&record.record_hash)).await?;
    // The SQLite engine reports a write that it skipped because the database
    // was busy as done.
    if last_row(tx, dialect).await? != Some((seq, record.record_hash.clone())) {
        return Err(db_error(
            dialect,
            "inserting a record",
            "the database did not take the row (is it open elsewhere?)",
        ));
    }
    Ok(record)
}

/// Stores `record` with the next sequence number after linking it as `link`
/// says, and moves the stored head to it, all in one transaction.
///
/// The stored head is the hash of the last row, whatever chain that row
/// belongs to. A stored head that is anything else is evidence of removed
/// rows: the append is refused with [`AuditError::TamperDetected`] and the
/// head stays. After establishing what happened, [`set_head`] accepts the
/// rows as they are.
pub(crate) async fn append(
    conn: &dyn Connection,
    dialect: Dialect,
    record: AuditRecord,
    link: Link,
) -> AuditResult<AuditRecord> {
    let mut tx = conn
        .transaction()
        .await
        .map_err(|e| db_error(dialect, "starting an append", e))?;
    let mut writing = false;
    let result = append_in(tx.as_mut(), dialect, record, link, &mut writing).await;
    finish(tx, dialect, "an append", writing, result).await
}

/// The head of the chain that `scope` selects.
pub(crate) async fn scoped_head(
    conn: &dyn Connection,
    dialect: Dialect,
    scope: &ChainScope,
) -> AuditResult<Option<String>> {
    let mut scan = HeadScan::new(scope);
    let mut below = Some(i64::MAX);
    while let Some(bound) = below {
        let rows = conn
            .query(&page_sql(dialect), &[&bound])
            .await
            .map_err(|e| db_error(dialect, "looking for the chain head", e))?;
        below = scan_page(dialect, &rows, &mut scan)?;
    }
    scan.finish()
}

/// A stored head that is not the hash of the last row, as a fault.
pub(crate) async fn faults(
    conn: &dyn Connection,
    dialect: Dialect,
) -> AuditResult<Vec<StorageFault>> {
    let mut tx = conn
        .transaction()
        .await
        .map_err(|e| db_error(dialect, "starting a check", e))?;
    let result = async {
        let last = last_row(tx.as_mut(), dialect).await?;
        let rows = tx
            .query("SELECT value FROM metadata WHERE key = 'last_hash'", &[])
            .await
            .map_err(|e| db_error(dialect, "reading the chain head", e))?;
        let stored = rows.first().map(|r| text(r, 0, "value")).transpose()?;
        Ok(head_mismatch(
            stored.as_deref(),
            last.as_ref().map(|(_, hash)| hash.as_str()),
        )
        .map(|what| StorageFault::new("metadata last_hash", what))
        .into_iter()
        .collect())
    }
    .await;
    finish(tx, dialect, "a check", false, result).await
}

/// Replaces the stored head.
pub(crate) async fn set_head(
    conn: &dyn Connection,
    dialect: Dialect,
    head: Option<String>,
) -> AuditResult<()> {
    let mut tx = conn
        .transaction()
        .await
        .map_err(|e| db_error(dialect, "starting a head update", e))?;
    let mut writing = false;
    let result = async {
        start_writing(tx.as_mut(), dialect, HEAD_UNCHANGED, &mut writing).await?;
        write_head(tx.as_mut(), dialect, head.as_deref()).await
    }
    .await;
    finish(tx, dialect, "a head update", writing, result).await
}

/// The stored head; without one, the hash of the last record.
pub(crate) async fn head(conn: &dyn Connection, dialect: Dialect) -> AuditResult<Option<String>> {
    let rows = conn
        .query("SELECT value FROM metadata WHERE key = 'last_hash'", &[])
        .await
        .map_err(|e| db_error(dialect, "reading the chain head", e))?;
    if let Some(row) = rows.first() {
        return Ok(Some(text(row, 0, "value")?));
    }
    let rows = conn
        .query(
            "SELECT record_hash FROM audit_records ORDER BY seq DESC LIMIT 1",
            &[],
        )
        .await
        .map_err(|e| db_error(dialect, "reading the last record", e))?;
    rows.first().map(|r| text(r, 0, "record_hash")).transpose()
}

pub(crate) async fn count(conn: &dyn Connection, dialect: Dialect) -> AuditResult<usize> {
    let rows = conn
        .query("SELECT COUNT(*) FROM audit_records", &[])
        .await
        .map_err(|e| db_error(dialect, "counting records", e))?;
    let n = rows
        .first()
        .map(|r| opt_int(r, 0, "count"))
        .transpose()?
        .flatten()
        .unwrap_or(0);
    usize::try_from(n).map_err(|_| db_error(dialect, "counting records", n))
}

pub(crate) async fn get(
    conn: &dyn Connection,
    dialect: Dialect,
    id: Uuid,
) -> AuditResult<AuditRecord> {
    let sql = dialect.select(&format!("WHERE id = {}", dialect.uuid_param(1)));
    let rows = conn
        .query(&sql, &[&id.to_string()])
        .await
        .map_err(|e| db_error(dialect, "reading a record", e))?;
    match rows.first() {
        Some(row) => decode_row(dialect, row),
        None => Err(AuditError::RecordNotFound(id)),
    }
}

pub(crate) async fn all(conn: &dyn Connection, dialect: Dialect) -> AuditResult<Vec<AuditRecord>> {
    let rows = conn
        .query(&dialect.select(""), &[])
        .await
        .map_err(|e| db_error(dialect, "reading records", e))?;
    decode_rows(dialect, &rows)
}

pub(crate) async fn by_statute(
    conn: &dyn Connection,
    dialect: Dialect,
    statute_id: &str,
) -> AuditResult<Vec<AuditRecord>> {
    let rows = conn
        .query(&dialect.select("WHERE statute_id = $1"), &[&statute_id])
        .await
        .map_err(|e| db_error(dialect, "reading records by statute", e))?;
    decode_rows(dialect, &rows)
}

pub(crate) async fn by_subject(
    conn: &dyn Connection,
    dialect: Dialect,
    subject_id: Uuid,
) -> AuditResult<Vec<AuditRecord>> {
    let sql = dialect.select(&format!("WHERE subject_id = {}", dialect.uuid_param(1)));
    let rows = conn
        .query(&sql, &[&subject_id.to_string()])
        .await
        .map_err(|e| db_error(dialect, "reading records by subject", e))?;
    decode_rows(dialect, &rows)
}

/// The bounds widened by a microsecond each way (the `TIMESTAMPTZ` column
/// rounds to microseconds), kept within the years 1 to 9999: PostgreSQL reads
/// no other RFC 3339 text, and no record outside them can be stored.
#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
fn padded_bounds(start: DateTime<Utc>, end: DateTime<Utc>) -> (String, String) {
    let pad = chrono::Duration::microseconds(1);
    let first = DateTime::from_timestamp(-62_135_596_800, 0).unwrap_or(DateTime::<Utc>::MIN_UTC);
    let last =
        DateTime::from_timestamp(253_402_300_799, 999_999_000).unwrap_or(DateTime::<Utc>::MAX_UTC);
    let lower = start.checked_sub_signed(pad).unwrap_or(start);
    let upper = end.checked_add_signed(pad).unwrap_or(end);
    let (lower, upper) = (lower.clamp(first, last), upper.clamp(first, last));
    (exact_time(&lower), exact_time(&upper))
}

pub(crate) async fn by_time_range(
    conn: &dyn Connection,
    dialect: Dialect,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AuditResult<Vec<AuditRecord>> {
    // The column is coarser than the record (seconds / microseconds): select
    // a superset in SQL, then filter on the exact timestamps.
    let rows = match dialect {
        Dialect::Sqlite => {
            conn.query(
                &dialect.select("WHERE timestamp >= $1 AND timestamp <= $2"),
                &[&start.timestamp(), &end.timestamp()],
            )
            .await
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            let (lower, upper) = padded_bounds(start, end);
            conn.query(
                &dialect.select(
                    "WHERE timestamp >= $1::text::timestamptz AND timestamp <= $2::text::timestamptz",
                ),
                &[&lower, &upper],
            )
            .await
        }
    }
    .map_err(|e| db_error(dialect, "reading records by time", e))?;
    Ok(decode_rows(dialect, &rows)?
        .into_iter()
        .filter(|r| r.timestamp >= start && r.timestamp <= end)
        .collect())
}

/// Shared round-trip assertions for both back ends.
#[cfg(test)]
pub(crate) mod conformance {
    use super::super::AuditStorage;
    use crate::{Actor, AuditRecord, AuditTrail, DecisionContext, DecisionResult, EventType};
    use chrono::TimeZone;
    use std::collections::HashMap;
    use uuid::Uuid;

    pub(crate) fn record(n: u32) -> AuditRecord {
        let mut ctx = DecisionContext::default();
        ctx.attributes.insert("n".into(), n.to_string());
        ctx.metadata.insert("source".into(), "conformance".into());
        let mut params = HashMap::new();
        params.insert("amount".to_string(), format!("{n}"));
        params.insert("currency".to_string(), "JPY".to_string());
        AuditRecord::new(
            EventType::HumanOverride,
            Actor::User {
                user_id: format!("u{n}"),
                role: "clerk".into(),
            },
            format!("statute-{}", n % 2),
            Uuid::from_u128(u128::from(n % 3) + 7),
            ctx,
            DecisionResult::Deterministic {
                effect_applied: "grant".into(),
                parameters: params,
            },
            None,
        )
    }

    /// Records with the same second (and one going backwards) come back in
    /// chain order, with exact timestamps, and the chain verifies.
    pub(crate) fn round_trip(mut trail: AuditTrail, statute_query: &dyn Fn(&AuditTrail) -> usize) {
        let base = chrono::Utc
            .with_ymd_and_hms(2026, 12, 24, 9, 0, 0)
            .single()
            .expect("time");
        let offsets_ns = [123_456_789i64, 5, 999_999_999, 1, 500];
        let mut ids = Vec::new();
        for (i, ns) in offsets_ns.iter().enumerate() {
            let mut r = record(u32::try_from(i).unwrap_or(0));
            r.timestamp = base + chrono::Duration::nanoseconds(*ns);
            ids.push(trail.record(r).expect("record"));
        }
        // A clock that went backwards by an hour.
        let mut late = record(9);
        late.timestamp = base - chrono::Duration::hours(1);
        ids.push(trail.record(late).expect("record"));

        assert!(trail.verify_integrity().expect("chain verifies"));
        let all = trail
            .query(&crate::query::QueryBuilder::new())
            .expect("all");
        assert_eq!(all.iter().map(|r| r.id).collect::<Vec<_>>(), ids);
        for r in &all {
            assert!(r.verify(), "exact timestamp kept for {}", r.id);
        }
        let one = trail.get(ids[2]).expect("get");
        assert_eq!(
            one.timestamp,
            base + chrono::Duration::nanoseconds(999_999_999)
        );
        let missing = Uuid::from_u128(1);
        assert!(matches!(
            trail.get(missing),
            Err(crate::AuditError::RecordNotFound(id)) if id == missing
        ));
        assert_eq!(statute_query(&trail), 3);
        let window = trail
            .query_by_time_range(
                base + chrono::Duration::nanoseconds(2),
                base + chrono::Duration::nanoseconds(600),
            )
            .expect("range");
        assert_eq!(window.len(), 2, "only the 5 ns and 500 ns records");
        assert_eq!(trail.try_count().expect("count"), 6);
    }

    #[test]
    fn padded_bounds_saturate_at_the_representable_range() {
        let (lower, upper) = super::padded_bounds(
            chrono::DateTime::<chrono::Utc>::MIN_UTC,
            chrono::DateTime::<chrono::Utc>::MAX_UTC,
        );
        assert_eq!(lower, "0001-01-01T00:00:00Z");
        assert_eq!(upper, "9999-12-31T23:59:59.999999Z");
        let t = chrono::DateTime::<chrono::Utc>::from_timestamp(10, 0).expect("time");
        let (lower, upper) = super::padded_bounds(t, t);
        assert!(lower.ends_with("09.999999Z"), "{lower}");
        assert!(upper.ends_with("10.000001Z"), "{upper}");
    }

    /// The default trait methods behave on the back end.
    pub(crate) fn head_round_trip(storage: &mut dyn AuditStorage) {
        assert_eq!(storage.get_last_hash().expect("head"), None);
        storage
            .set_last_hash(Some("sha256:00".into()))
            .expect("set");
        assert_eq!(
            storage.get_last_hash().expect("head"),
            Some("sha256:00".into())
        );
        storage.set_last_hash(None).expect("clear");
        assert_eq!(storage.get_last_hash().expect("head"), None);
    }
}
