//! Conversion between [`StatuteEntry`] and database rows.
//!
//! Every column is bound as text or integer; the PostgreSQL statements cast
//! the text parameters to their typed columns. Rows are always selected with
//! the fixed column order of `SELECT_COLUMNS_SQLITE` /
//! `SELECT_COLUMNS_POSTGRES` and decoded by position.

use super::*;
use chrono::SecondsFormat;
use oxisql_core::{Row, Value};

/// Columns of a stored statute in the order expected by [`decode_row`].
#[cfg(feature = "sqlite")]
pub(super) const SELECT_COLUMNS_SQLITE: &str = "s.registry_id, s.statute_id, s.version, \
     s.etag, s.status, s.effective_date, s.expiry_date, s.amends, s.jurisdiction, \
     s.created_at, s.modified_at, s.statute_data, s.tags, s.statute_references, \
     s.supersedes, s.metadata";

/// PostgreSQL variant of `SELECT_COLUMNS_SQLITE`: UUID and JSONB columns
/// are converted to text on the server so they decode uniformly.
#[cfg(feature = "postgres")]
pub(super) const SELECT_COLUMNS_POSTGRES: &str = "s.registry_id::text, s.statute_id, s.version, \
     s.etag, s.status, s.effective_date, s.expiry_date, s.amends, s.jurisdiction, \
     s.created_at, s.modified_at, s.statute_data::text, s.tags::text, \
     s.statute_references::text, s.supersedes::text, s.metadata::text";

const COLUMN_NAMES: [&str; 16] = [
    "registry_id",
    "statute_id",
    "version",
    "etag",
    "status",
    "effective_date",
    "expiry_date",
    "amends",
    "jurisdiction",
    "created_at",
    "modified_at",
    "statute_data",
    "tags",
    "statute_references",
    "supersedes",
    "metadata",
];

/// Builds the error reported for every database failure of `backend`.
pub(super) fn db_error(backend: &str, context: &str, err: impl std::fmt::Display) -> RegistryError {
    RegistryError::InvalidOperation(format!("{backend} storage: {context}: {err}"))
}

/// A statute entry flattened into bindable column values.
pub(super) struct EncodedEntry {
    pub registry_id: String,
    pub statute_id: String,
    pub version: i64,
    pub etag: String,
    pub status: String,
    pub effective_date: Option<String>,
    pub expiry_date: Option<String>,
    pub amends: Option<String>,
    pub jurisdiction: String,
    pub created_at: String,
    pub modified_at: String,
    pub statute_data: String,
    pub tags: String,
    pub references: String,
    pub supersedes: String,
    pub metadata: String,
    /// The entry's tags without duplicates, for the tag index table.
    pub distinct_tags: Vec<String>,
}

fn to_json<T: Serialize>(backend: &str, field: &str, value: &T) -> RegistryResult<String> {
    serde_json::to_string(value).map_err(|e| db_error(backend, &format!("encoding {field}"), e))
}

/// Formats a timestamp as RFC 3339 in UTC with the precision it carries.
pub(super) fn format_timestamp(ts: &DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Encodes an entry for storage.
pub(super) fn encode(backend: &str, entry: &StatuteEntry) -> RegistryResult<EncodedEntry> {
    let mut distinct_tags: Vec<String> = Vec::with_capacity(entry.tags.len());
    for tag in &entry.tags {
        if !distinct_tags.contains(tag) {
            distinct_tags.push(tag.clone());
        }
    }
    Ok(EncodedEntry {
        registry_id: entry.registry_id.to_string(),
        statute_id: entry.statute.id.clone(),
        version: i64::from(entry.version),
        etag: entry.etag.clone(),
        status: status_to_str(entry.status).to_string(),
        effective_date: entry.effective_date.as_ref().map(format_timestamp),
        expiry_date: entry.expiry_date.as_ref().map(format_timestamp),
        amends: entry.amends.clone(),
        jurisdiction: entry.jurisdiction.clone(),
        created_at: format_timestamp(&entry.created_at),
        modified_at: format_timestamp(&entry.modified_at),
        statute_data: to_json(backend, "statute", &entry.statute)?,
        tags: to_json(backend, "tags", &entry.tags)?,
        references: to_json(backend, "references", &entry.references)?,
        supersedes: to_json(backend, "supersedes", &entry.supersedes)?,
        metadata: to_json(backend, "metadata", &entry.metadata)?,
        distinct_tags,
    })
}

/// The stored spelling of a status.
pub(super) fn status_to_str(status: StatuteStatus) -> &'static str {
    match status {
        StatuteStatus::Draft => "Draft",
        StatuteStatus::UnderReview => "UnderReview",
        StatuteStatus::Approved => "Approved",
        StatuteStatus::Active => "Active",
        StatuteStatus::Repealed => "Repealed",
        StatuteStatus::Superseded => "Superseded",
    }
}

/// Parses a stored status; unknown spellings are an error, never a default.
pub(super) fn status_from_str(backend: &str, s: &str) -> RegistryResult<StatuteStatus> {
    match s {
        "Draft" => Ok(StatuteStatus::Draft),
        "UnderReview" => Ok(StatuteStatus::UnderReview),
        "Approved" => Ok(StatuteStatus::Approved),
        "Active" => Ok(StatuteStatus::Active),
        "Repealed" => Ok(StatuteStatus::Repealed),
        "Superseded" => Ok(StatuteStatus::Superseded),
        other => Err(db_error(
            backend,
            "decoding status",
            format!("unknown statute status {other:?}"),
        )),
    }
}

/// Converts a stored version number back to `u32`.
pub(super) fn version_from_i64(backend: &str, v: i64) -> RegistryResult<u32> {
    u32::try_from(v).map_err(|_| {
        db_error(
            backend,
            "decoding version",
            format!("stored version {v} is out of range"),
        )
    })
}

/// Converts a count or page bound to the SQL integer type.
pub(super) fn usize_to_i64(backend: &str, what: &str, v: usize) -> RegistryResult<i64> {
    i64::try_from(v).map_err(|_| db_error(backend, what, format!("{v} is too large")))
}

/// Positional row access with typed, error-returning getters.
pub(super) struct RowReader<'a> {
    backend: &'a str,
    row: &'a Row,
}

impl<'a> RowReader<'a> {
    pub(super) fn new(backend: &'a str, row: &'a Row) -> Self {
        Self { backend, row }
    }

    fn name(idx: usize) -> &'static str {
        COLUMN_NAMES.get(idx).copied().unwrap_or("column")
    }

    fn value(&self, idx: usize) -> RegistryResult<&'a Value> {
        self.row.get_by_index(idx).ok_or_else(|| {
            db_error(
                self.backend,
                "decoding row",
                format!("missing column {idx} ({})", Self::name(idx)),
            )
        })
    }

    fn unexpected(&self, idx: usize, expected: &str, got: &Value) -> RegistryError {
        db_error(
            self.backend,
            "decoding row",
            format!(
                "column {} has unexpected value {got:?} (expected {expected})",
                Self::name(idx)
            ),
        )
    }

    pub(super) fn opt_text(&self, idx: usize) -> RegistryResult<Option<String>> {
        match self.value(idx)? {
            Value::Null => Ok(None),
            Value::Text(s) | Value::Json(s) | Value::Decimal(s) => Ok(Some(s.clone())),
            Value::Uuid(u) => Ok(Some(Uuid::from_u128(*u).to_string())),
            other => Err(self.unexpected(idx, "text", other)),
        }
    }

    pub(super) fn text(&self, idx: usize) -> RegistryResult<String> {
        match self.opt_text(idx)? {
            Some(s) => Ok(s),
            None => Err(db_error(
                self.backend,
                "decoding row",
                format!("column {} is NULL", Self::name(idx)),
            )),
        }
    }

    pub(super) fn opt_i64(&self, idx: usize) -> RegistryResult<Option<i64>> {
        match self.value(idx)? {
            Value::Null => Ok(None),
            Value::I64(n) => Ok(Some(*n)),
            other => Err(self.unexpected(idx, "integer", other)),
        }
    }

    pub(super) fn i64(&self, idx: usize) -> RegistryResult<i64> {
        match self.opt_i64(idx)? {
            Some(n) => Ok(n),
            None => Err(db_error(
                self.backend,
                "decoding row",
                format!("column {} is NULL", Self::name(idx)),
            )),
        }
    }

    pub(super) fn opt_timestamp(&self, idx: usize) -> RegistryResult<Option<DateTime<Utc>>> {
        match self.value(idx)? {
            Value::Null => Ok(None),
            Value::Timestamp(micros) => DateTime::from_timestamp_micros(*micros)
                .map(Some)
                .ok_or_else(|| self.unexpected(idx, "timestamp in range", &Value::I64(*micros))),
            Value::Text(s) => DateTime::parse_from_rfc3339(s)
                .map(|dt| Some(dt.with_timezone(&Utc)))
                .map_err(|e| {
                    db_error(
                        self.backend,
                        "decoding row",
                        format!("column {} is not RFC 3339 ({s:?}): {e}", Self::name(idx)),
                    )
                }),
            other => Err(self.unexpected(idx, "timestamp", other)),
        }
    }

    pub(super) fn timestamp(&self, idx: usize) -> RegistryResult<DateTime<Utc>> {
        match self.opt_timestamp(idx)? {
            Some(t) => Ok(t),
            None => Err(db_error(
                self.backend,
                "decoding row",
                format!("column {} is NULL", Self::name(idx)),
            )),
        }
    }

    fn json<T: serde::de::DeserializeOwned>(&self, idx: usize) -> RegistryResult<T> {
        let raw = self.text(idx)?;
        serde_json::from_str(&raw).map_err(|e| {
            db_error(
                self.backend,
                "decoding row",
                format!("column {} is not valid JSON: {e}", Self::name(idx)),
            )
        })
    }
}

/// Decodes a row selected with the backend's `SELECT_COLUMNS_*` list.
pub(super) fn decode_row(backend: &str, row: &Row) -> RegistryResult<StatuteEntry> {
    let r = RowReader::new(backend, row);
    let registry_id_text = r.text(0)?;
    let registry_id = Uuid::parse_str(&registry_id_text).map_err(|e| {
        db_error(
            backend,
            "decoding row",
            format!("registry_id {registry_id_text:?} is not a UUID: {e}"),
        )
    })?;
    let statute: Statute = r.json(11)?;
    let statute_id = r.text(1)?;
    if statute.id != statute_id {
        return Err(db_error(
            backend,
            "decoding row",
            format!(
                "statute_id column {statute_id:?} does not match the stored statute {:?}",
                statute.id
            ),
        ));
    }
    Ok(StatuteEntry {
        registry_id,
        statute,
        version: version_from_i64(backend, r.i64(2)?)?,
        etag: r.text(3)?,
        status: status_from_str(backend, &r.text(4)?)?,
        effective_date: r.opt_timestamp(5)?,
        expiry_date: r.opt_timestamp(6)?,
        amends: r.opt_text(7)?,
        jurisdiction: r.text(8)?,
        created_at: r.timestamp(9)?,
        modified_at: r.timestamp(10)?,
        tags: r.json(12)?,
        references: r.json(13)?,
        supersedes: r.json(14)?,
        metadata: r.json(15)?,
    })
}

/// Decodes every row.
pub(super) fn decode_rows(backend: &str, rows: &[Row]) -> RegistryResult<Vec<StatuteEntry>> {
    rows.iter().map(|row| decode_row(backend, row)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    fn sample() -> StatuteEntry {
        let statute = Statute::new("s-1", "Title", Effect::new(EffectType::Grant, "effect"));
        StatuteEntry::new(statute, "JP")
            .with_tag("a")
            .with_tag("b")
            .with_tag("a")
    }

    fn row_from(enc: &EncodedEntry) -> Row {
        let opt = |v: &Option<String>| v.clone().map(Value::Text).unwrap_or(Value::Null);
        Row::new(
            COLUMN_NAMES.iter().map(|c| c.to_string()).collect(),
            vec![
                Value::Text(enc.registry_id.clone()),
                Value::Text(enc.statute_id.clone()),
                Value::I64(enc.version),
                Value::Text(enc.etag.clone()),
                Value::Text(enc.status.clone()),
                opt(&enc.effective_date),
                opt(&enc.expiry_date),
                opt(&enc.amends),
                Value::Text(enc.jurisdiction.clone()),
                Value::Text(enc.created_at.clone()),
                Value::Text(enc.modified_at.clone()),
                Value::Json(enc.statute_data.clone()),
                Value::Text(enc.tags.clone()),
                Value::Text(enc.references.clone()),
                Value::Text(enc.supersedes.clone()),
                Value::Text(enc.metadata.clone()),
            ],
        )
    }

    #[test]
    fn encode_then_decode_round_trips() -> RegistryResult<()> {
        let entry = sample();
        let enc = encode("test", &entry)?;
        assert_eq!(enc.distinct_tags, vec!["a".to_string(), "b".to_string()]);
        let back = decode_row("test", &row_from(&enc))?;
        assert_eq!(back.tags, entry.tags, "tag order and duplicates are kept");
        assert_eq!(back.registry_id, entry.registry_id);
        assert_eq!(back.created_at, entry.created_at);
        Ok(())
    }

    #[test]
    fn unknown_status_is_an_error_not_a_default() -> RegistryResult<()> {
        let mut enc = encode("test", &sample())?;
        enc.status = "Abolished".to_string();
        let err = decode_row("test", &row_from(&enc));
        assert!(
            matches!(err, Err(RegistryError::InvalidOperation(ref m)) if m.contains("Abolished"))
        );
        Ok(())
    }

    #[test]
    fn malformed_timestamps_and_versions_are_errors() -> RegistryResult<()> {
        let mut enc = encode("test", &sample())?;
        enc.created_at = "yesterday".to_string();
        assert!(decode_row("test", &row_from(&enc)).is_err());

        let mut enc = encode("test", &sample())?;
        enc.version = -1;
        assert!(decode_row("test", &row_from(&enc)).is_err());
        Ok(())
    }

    #[test]
    fn postgres_typed_values_decode() -> RegistryResult<()> {
        let entry = sample();
        let enc = encode("test", &entry)?;
        let mut values = row_from(&enc).into_values();
        values[0] = Value::Uuid(entry.registry_id.as_u128());
        values[9] = Value::Timestamp(entry.created_at.timestamp_micros());
        let row = Row::new(COLUMN_NAMES.iter().map(|c| c.to_string()).collect(), values);
        let back = decode_row("test", &row)?;
        assert_eq!(back.registry_id, entry.registry_id);
        assert_eq!(
            back.created_at.timestamp_micros(),
            entry.created_at.timestamp_micros()
        );
        Ok(())
    }

    #[test]
    fn mismatched_statute_id_is_detected() -> RegistryResult<()> {
        let mut enc = encode("test", &sample())?;
        enc.statute_id = "other".to_string();
        assert!(decode_row("test", &row_from(&enc)).is_err());
        Ok(())
    }
}
