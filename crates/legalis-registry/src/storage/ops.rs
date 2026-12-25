//! Statement text and the read/delete operations shared by both backends.
//!
//! The latest version of each statute is tracked in `statute_heads`, so
//! "latest version" queries are plain joins (no correlated sub-queries) and
//! tag searches use the exact-match `statute_tags` index table.

use super::codec::{RowReader, db_error, decode_rows, usize_to_i64, version_from_i64};
use super::schema::Dialect;
use super::*;
use oxisql_core::{Connection, Transaction};

/// The column list matching [`super::codec::decode_row`] for a dialect.
fn columns(dialect: Dialect) -> &'static str {
    match dialect {
        #[cfg(feature = "sqlite")]
        Dialect::Sqlite => super::codec::SELECT_COLUMNS_SQLITE,
        #[cfg(feature = "postgres")]
        Dialect::Postgres => super::codec::SELECT_COLUMNS_POSTGRES,
    }
}

/// `SELECT … FROM statutes s` restricted to each statute's latest version.
fn select_latest(dialect: Dialect) -> String {
    format!(
        "SELECT {} FROM statutes s JOIN statute_heads h \
         ON s.statute_id = h.statute_id AND s.version = h.latest_version",
        columns(dialect)
    )
}

async fn query_entries(
    conn: &dyn Connection,
    dialect: Dialect,
    context: &str,
    sql: &str,
    params: &[&dyn oxisql_core::ToSqlValue],
) -> RegistryResult<Vec<StatuteEntry>> {
    let backend = dialect.backend_name();
    let rows = conn
        .query(sql, params)
        .await
        .map_err(|e| db_error(backend, context, e))?;
    decode_rows(backend, &rows)
}

pub(super) async fn get(
    conn: &dyn Connection,
    dialect: Dialect,
    statute_id: &str,
) -> RegistryResult<Option<StatuteEntry>> {
    let sql = format!("{} WHERE s.statute_id = $1", select_latest(dialect));
    let mut entries = query_entries(conn, dialect, "get", &sql, &[&statute_id]).await?;
    Ok(entries.pop())
}

pub(super) async fn get_version(
    conn: &dyn Connection,
    dialect: Dialect,
    statute_id: &str,
    version: u32,
) -> RegistryResult<Option<StatuteEntry>> {
    let sql = format!(
        "SELECT {} FROM statutes s WHERE s.statute_id = $1 AND s.version = $2",
        columns(dialect)
    );
    let mut entries = query_entries(
        conn,
        dialect,
        "get_version",
        &sql,
        &[&statute_id, &i64::from(version)],
    )
    .await?;
    Ok(entries.pop())
}

pub(super) async fn list(
    conn: &dyn Connection,
    dialect: Dialect,
) -> RegistryResult<Vec<StatuteEntry>> {
    let sql = format!("{} ORDER BY s.statute_id", select_latest(dialect));
    query_entries(conn, dialect, "list", &sql, &[]).await
}

pub(super) async fn list_page(
    conn: &dyn Connection,
    dialect: Dialect,
    offset: usize,
    limit: usize,
) -> RegistryResult<Vec<StatuteEntry>> {
    let backend = dialect.backend_name();
    if limit == 0 {
        return Ok(Vec::new());
    }
    // Both bounds are integers produced here, so they are inlined rather
    // than bound: the SQLite engine does not accept parameters in LIMIT.
    let limit = usize_to_i64(backend, "list_page limit", limit)?;
    let offset = usize_to_i64(backend, "list_page offset", offset)?;
    let sql = format!(
        "{} ORDER BY s.statute_id LIMIT {limit} OFFSET {offset}",
        select_latest(dialect)
    );
    query_entries(conn, dialect, "list_page", &sql, &[]).await
}

pub(super) async fn list_versions(
    conn: &dyn Connection,
    dialect: Dialect,
    statute_id: &str,
) -> RegistryResult<Vec<u32>> {
    let backend = dialect.backend_name();
    let rows = conn
        .query(
            "SELECT version FROM statutes WHERE statute_id = $1 ORDER BY version",
            &[&statute_id],
        )
        .await
        .map_err(|e| db_error(backend, "list_versions", e))?;
    rows.iter()
        .map(|row| version_from_i64(backend, RowReader::new(backend, row).i64(0)?))
        .collect()
}

pub(super) async fn find_by_jurisdiction(
    conn: &dyn Connection,
    dialect: Dialect,
    jurisdiction: &str,
) -> RegistryResult<Vec<StatuteEntry>> {
    let sql = format!(
        "{} WHERE s.jurisdiction = $1 ORDER BY s.statute_id",
        select_latest(dialect)
    );
    query_entries(
        conn,
        dialect,
        "find_by_jurisdiction",
        &sql,
        &[&jurisdiction],
    )
    .await
}

pub(super) async fn find_by_tag(
    conn: &dyn Connection,
    dialect: Dialect,
    tag: &str,
) -> RegistryResult<Vec<StatuteEntry>> {
    let sql = format!(
        "{} JOIN statute_tags t ON t.statute_id = s.statute_id AND t.version = s.version \
         WHERE t.tag = $1 ORDER BY s.statute_id",
        select_latest(dialect)
    );
    query_entries(conn, dialect, "find_by_tag", &sql, &[&tag]).await
}

pub(super) async fn count(conn: &dyn Connection, dialect: Dialect) -> RegistryResult<usize> {
    let backend = dialect.backend_name();
    let rows = conn
        .query("SELECT COUNT(*) FROM statute_heads", &[])
        .await
        .map_err(|e| db_error(backend, "count", e))?;
    let row = rows
        .first()
        .ok_or_else(|| db_error(backend, "count", "no result row"))?;
    let n = RowReader::new(backend, row).i64(0)?;
    usize::try_from(n).map_err(|_| db_error(backend, "count", format!("invalid count {n}")))
}

/// Deletes every version of a statute inside `tx`.
pub(super) async fn delete_in(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    statute_id: &str,
) -> RegistryResult<()> {
    let backend = dialect.backend_name();
    for sql in [
        "DELETE FROM statute_tags WHERE statute_id = $1",
        "DELETE FROM statutes WHERE statute_id = $1",
        "DELETE FROM statute_heads WHERE statute_id = $1",
    ] {
        tx.execute(sql, &[&statute_id])
            .await
            .map_err(|e| db_error(backend, "delete", e))?;
    }
    Ok(())
}

/// The savepoint an SQLite transaction is undone to (see [`finish`]).
#[cfg(feature = "sqlite")]
const SAVEPOINT: &str = "legalis_registry";

/// Makes an SQLite transaction a writing one, with an update that changes
/// nothing, and sets the savepoint [`finish`] returns to. PostgreSQL needs
/// neither.
pub(super) async fn start_writing(
    tx: &mut (dyn Transaction + '_),
    dialect: Dialect,
    context: &str,
) -> RegistryResult<()> {
    match dialect {
        #[cfg(feature = "sqlite")]
        Dialect::Sqlite => {
            for sql in [
                "UPDATE registry_schema_version SET version = version WHERE version < 0",
                &format!("SAVEPOINT {SAVEPOINT}"),
            ] {
                tx.execute(sql, &[]).await.map_err(|e| {
                    db_error(dialect.backend_name(), &format!("{context}: begin"), e)
                })?;
            }
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {}
    }
    Ok(())
}

/// Starts a writing transaction on `conn`; end it with [`finish`].
pub(super) async fn begin<'c>(
    conn: &'c dyn Connection,
    dialect: Dialect,
    context: &str,
) -> RegistryResult<Box<dyn Transaction + 'c>> {
    let mut tx = conn
        .transaction()
        .await
        .map_err(|e| db_error(dialect.backend_name(), &format!("{context}: begin"), e))?;
    match start_writing(tx.as_mut(), dialect, context).await {
        Ok(()) => Ok(tx),
        Err(e) => {
            undo(tx, dialect, false).await;
            Err(e)
        }
    }
}

/// Ends `tx` without its changes; a failure is logged, because the caller
/// reports the error that led here.
///
/// SQLite transactions are never ended with `ROLLBACK`: the engine
/// (oxisqlite-core 0.4.1) drops transactions committed before when the one
/// rolled back wrote nothing, and keeps the write lock when it did write, so
/// that later writes on the connection are ignored without an error.
/// Instead the changes are undone with `ROLLBACK TO` the savepoint of
/// [`start_writing`] and the then unchanged transaction is committed; one
/// that is not `writing` has nothing to undo.
pub(super) async fn undo(
    #[cfg_attr(not(feature = "sqlite"), allow(unused_mut))] mut tx: Box<dyn Transaction + '_>,
    dialect: Dialect,
    #[cfg_attr(not(feature = "sqlite"), allow(unused_variables))] writing: bool,
) {
    let undone = match dialect {
        #[cfg(feature = "sqlite")]
        Dialect::Sqlite if !writing => tx.commit().await,
        #[cfg(feature = "sqlite")]
        Dialect::Sqlite => match tx.execute(&format!("ROLLBACK TO {SAVEPOINT}"), &[]).await {
            Ok(_) => tx.commit().await,
            Err(e) => {
                let _ = tx.rollback().await;
                Err(e)
            }
        },
        #[cfg(feature = "postgres")]
        Dialect::Postgres => tx.rollback().await,
    };
    if let Err(error) = undone {
        tracing::error!(
            %error,
            backend = dialect.backend_name(),
            "a failed operation could not be undone"
        );
    }
}

/// Commits `tx` (from [`begin`]) when `result` is a success, undoes it
/// otherwise.
pub(super) async fn finish<T>(
    tx: Box<dyn Transaction + '_>,
    dialect: Dialect,
    context: &str,
    result: RegistryResult<T>,
) -> RegistryResult<T> {
    match result {
        Ok(value) => {
            tx.commit()
                .await
                .map_err(|e| db_error(dialect.backend_name(), &format!("{context}: commit"), e))?;
            Ok(value)
        }
        Err(e) => {
            undo(tx, dialect, true).await;
            Err(e)
        }
    }
}
