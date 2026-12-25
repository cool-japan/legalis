//! The formats of an import source, record by record.

use chrono::{DateTime, NaiveDate, Utc};
use legalis_core::formats::XmlConverter;
use legalis_core::{Effect, EffectType, Statute};
use quick_xml::Reader;
use quick_xml::events::Event;

use super::{GovernmentDataFormat, ImportSource, akn};
use crate::error::{ServiceError, ServiceResult};
use crate::{StatuteEntry, StatuteStatus};

/// The [`ImportSource::metadata`] key naming the jurisdiction of records
/// that do not name their own.
pub const JURISDICTION_METADATA_KEY: &str = "jurisdiction";

/// The `discretion_logic` of a statute imported as text: whether it applies
/// needs a person, because the source states no computable conditions.
pub const NOT_FORMALISED: &str = "Imported as text: the source states no computable conditions, so whether it applies \
     must be judged from the text.";

/// Deepest element nesting read from an XML source.
pub(super) const MAX_XML_DEPTH: usize = 128;

/// What a source holds.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ParsedSource {
    /// The records that could be read, in order.
    pub entries: Vec<StatuteEntry>,
    /// One message per record that could not.
    pub errors: Vec<String>,
}

/// Parses the bytes of `source` in its declared format.
///
/// * [`Json`](GovernmentDataFormat::Json): one record, an array of them, or an
///   object with an array `statutes`. A record is a [`StatuteEntry`] (an
///   object with a `statute` member) or a [`Statute`].
/// * [`Xml`](GovernmentDataFormat::Xml): the statute XML of
///   [`XmlConverter`], one `<statute>` or several in a `<statutes>` element.
/// * [`Csv`](GovernmentDataFormat::Csv) and
///   [`Dsv`](GovernmentDataFormat::Dsv): RFC 4180 with a header row. Columns,
///   in any order and case: `id` (or `statute_id`) and `title` are required;
///   `effect_type` ([`EffectType`] name), `effect` (description),
///   `discretion`, `jurisdiction`, `status` ([`StatuteStatus`] name),
///   `effective_date`, `expiry_date` (`YYYY-MM-DD` or RFC 3339) and `tags`
///   (separated by `;`) are optional. `version`, `created_at`, `modified_at`
///   and `is_active`, which this crate's own export writes, are ignored; any
///   other column becomes metadata. A table cannot state conditions, so a
///   row without `discretion` gets [`NOT_FORMALISED`].
/// * [`AkomaNtoso`](GovernmentDataFormat::AkomaNtoso) and
///   [`LegalDocML`](GovernmentDataFormat::LegalDocML) (the OASIS name of the
///   same standard): one `act` or `bill` per document. Id from the work URI,
///   title from `shortTitle`, `docTitle`, `longTitle` or the first heading;
///   the text of the body becomes the effect's description and conditions
///   are [`NOT_FORMALISED`].
///
/// A record's registry bookkeeping (registry id, version, ETag, timestamps)
/// is not taken over. A record without a jurisdiction gets the source's
/// ([`JURISDICTION_METADATA_KEY`]) or is an error.
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] when the document as a whole cannot be
/// read; what is wrong with single records is in [`ParsedSource::errors`].
pub fn parse_source(source: &ImportSource, bytes: &[u8]) -> ServiceResult<ParsedSource> {
    let text = std::str::from_utf8(bytes)
        .map_err(|err| ServiceError::invalid(format!("import source is not UTF-8: {err}")))?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let records = match source.format {
        GovernmentDataFormat::Json => json(text)?,
        GovernmentDataFormat::Xml => xml(text)?,
        GovernmentDataFormat::Csv => table(text, b',')?,
        GovernmentDataFormat::Dsv { delimiter } => {
            let byte = u8::try_from(delimiter)
                .ok()
                .filter(|b| b.is_ascii() && !matches!(b, b'"' | b'\n' | b'\r' | 0));
            table(
                text,
                byte.ok_or_else(|| {
                    ServiceError::invalid(format!("{delimiter:?} cannot delimit values"))
                })?,
            )?
        }
        GovernmentDataFormat::AkomaNtoso | GovernmentDataFormat::LegalDocML => {
            vec![akn::statute(text)]
        }
    };
    let fallback = source.metadata.get(JURISDICTION_METADATA_KEY);
    let mut parsed = ParsedSource::default();
    for (index, record) in records.into_iter().enumerate() {
        match record.and_then(|r| finish(r, fallback)) {
            Ok(entry) => parsed.entries.push(entry),
            Err(err) => parsed.errors.push(format!("record {}: {err}", index + 1)),
        }
    }
    Ok(parsed)
}

type Record = Result<StatuteEntry, String>;

/// The checks and defaults every format shares.
fn finish(mut entry: StatuteEntry, fallback: Option<&String>) -> Record {
    if entry.jurisdiction.trim().is_empty() {
        entry.jurisdiction = entry
            .statute
            .jurisdiction
            .clone()
            .filter(|j| !j.trim().is_empty())
            .or_else(|| fallback.cloned())
            .ok_or("names no jurisdiction, and the source has none either")?;
    }
    let conditions = entry.statute.preconditions.iter();
    for condition in conditions.chain(entry.statute.exceptions.iter().map(|e| &e.condition)) {
        condition.check_nesting().map_err(|e| e.to_string())?;
    }
    Ok(entry)
}

/// `entry` under this registry's bookkeeping instead of the source's.
fn rebased(entry: StatuteEntry) -> StatuteEntry {
    let fresh = StatuteEntry::new(entry.statute, entry.jurisdiction);
    StatuteEntry {
        status: entry.status,
        effective_date: entry.effective_date,
        expiry_date: entry.expiry_date,
        amends: entry.amends,
        supersedes: entry.supersedes,
        references: entry.references,
        tags: entry.tags,
        metadata: entry.metadata,
        ..fresh
    }
}

fn json(text: &str) -> ServiceResult<Vec<Record>> {
    use serde_json::Value;
    let document: Value = serde_json::from_str(text)
        .map_err(|err| ServiceError::invalid(format!("import source is not JSON: {err}")))?;
    let records = match document {
        Value::Array(records) => records,
        Value::Object(mut object) => match object.remove("statutes") {
            Some(Value::Array(records)) => records,
            Some(_) => return Err(ServiceError::invalid("'statutes' is not an array")),
            None => vec![Value::Object(object)],
        },
        _ => return Err(ServiceError::invalid("import source holds no JSON object")),
    };
    Ok(records
        .into_iter()
        .map(|record| {
            if record.get("statute").is_some() {
                serde_json::from_value::<StatuteEntry>(record).map(rebased)
            } else {
                serde_json::from_value::<Statute>(record).map(|s| StatuteEntry::new(s, ""))
            }
            .map_err(|err| err.to_string())
        })
        .collect())
}

fn xml(text: &str) -> ServiceResult<Vec<Record>> {
    Ok(split_statutes(text)?
        .into_iter()
        .map(|part| {
            XmlConverter::from_xml(part)
                .map(|s| StatuteEntry::new(s, ""))
                .map_err(|err| err.to_string())
        })
        .collect())
}

/// The child elements of a `<statutes>` root, or the whole document when the
/// root is something else.
fn split_statutes(text: &str) -> ServiceResult<Vec<&str>> {
    let bad = |err: String| ServiceError::invalid(format!("import source is not XML: {err}"));
    let mut reader = Reader::from_str(text);
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    loop {
        let before = usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX);
        let event = reader.read_event().map_err(|err| bad(err.to_string()))?;
        let after = usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX);
        match event {
            Event::Start(e) => {
                if depth == 0 && e.name().as_ref() != b"statutes" {
                    return Ok(vec![text]);
                }
                if depth == 1 {
                    start = before;
                }
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    return Err(bad(format!("nested deeper than {MAX_XML_DEPTH}")));
                }
            }
            Event::Empty(e) if depth == 0 => {
                let empty_list = e.name().as_ref() == b"statutes";
                return Ok(if empty_list { Vec::new() } else { vec![text] });
            }
            Event::Empty(_) if depth == 1 => parts.extend(text.get(before..after)),
            Event::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| bad("unexpected end tag".into()))?;
                match depth {
                    0 => return Ok(parts),
                    1 => parts.extend(text.get(start..after)),
                    _ => {}
                }
            }
            Event::Text(t) if depth == 1 => {
                let stray = t.decode().map_err(|err| bad(err.to_string()))?;
                if !stray.trim().is_empty() {
                    return Err(bad("text between the statutes".into()));
                }
            }
            Event::DocType(_) => return Err(bad("document type declarations are refused".into())),
            Event::Eof => return Err(bad("no complete root element".into())),
            _ => {}
        }
    }
}

fn table(text: &str, delimiter: u8) -> ServiceResult<Vec<Record>> {
    let bad = |err: String| ServiceError::invalid(format!("import table: {err}"));
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let header: Vec<String> = reader
        .headers()
        .map_err(|err| bad(err.to_string()))?
        .iter()
        .map(str::to_string)
        .collect();
    let columns: Vec<String> = header.iter().map(|h| h.to_ascii_lowercase()).collect();
    if let Some(twice) = columns
        .iter()
        .enumerate()
        .find_map(|(i, c)| columns[..i].contains(c).then_some(c))
    {
        return Err(bad(format!("two columns are named '{twice}'")));
    }
    let has = |name: &str| columns.iter().any(|c| c == name);
    if !(has("id") || has("statute_id")) || !has("title") {
        return Err(bad("the header names no 'id' or no 'title' column".into()));
    }
    Ok(reader
        .records()
        .map(|row| {
            let row = row.map_err(|err| err.to_string())?;
            row_to_entry(&header, &columns, &row)
        })
        .collect())
}

fn row_to_entry(header: &[String], columns: &[String], row: &csv::StringRecord) -> Record {
    let get = |name: &str| {
        columns
            .iter()
            .position(|c| c == name)
            .and_then(|i| row.get(i))
            .filter(|v| !v.is_empty())
    };
    let id = get("id").or_else(|| get("statute_id")).ok_or("has no id")?;
    let title = get("title").ok_or("has no title")?;
    let effect_type = get("effect_type").map_or(Ok(EffectType::Custom), effect_type)?;
    let effect = Effect::new(effect_type, get("effect").unwrap_or(title));
    let mut statute = Statute::new(id, title, effect);
    statute.discretion_logic = Some(get("discretion").unwrap_or(NOT_FORMALISED).to_string());
    let effective = get("effective_date").map(date).transpose()?;
    let expiry = get("expiry_date").map(date).transpose()?;
    statute.temporal_validity.effective_date = effective.map(|d| d.date_naive());
    statute.temporal_validity.expiry_date = expiry.map(|d| d.date_naive());

    let jurisdiction = get("jurisdiction").unwrap_or_default();
    statute.jurisdiction = Some(jurisdiction.to_string()).filter(|j| !j.is_empty());
    let mut entry = StatuteEntry::new(statute, jurisdiction);
    entry.effective_date = effective;
    entry.expiry_date = expiry;
    if let Some(name) = get("status") {
        entry.status = status(name)?;
    }
    for tag in get("tags").unwrap_or_default().split(';').map(str::trim) {
        if !tag.is_empty() && !entry.tags.iter().any(|t| t == tag) {
            entry.tags.push(tag.to_string());
        }
    }
    const KNOWN: [&str; 15] = [
        "id",
        "statute_id",
        "title",
        "effect_type",
        "effect",
        "discretion",
        "jurisdiction",
        "status",
        "effective_date",
        "expiry_date",
        "tags",
        "version",
        "created_at",
        "modified_at",
        "is_active",
    ];
    for ((name, column), value) in header.iter().zip(columns).zip(row.iter()) {
        if !name.is_empty() && !value.is_empty() && !KNOWN.contains(&column.as_str()) {
            entry.metadata.insert(name.clone(), value.to_string());
        }
    }
    Ok(entry)
}

/// A date as midnight UTC, or an RFC 3339 instant.
fn date(text: &str) -> Result<DateTime<Utc>, String> {
    if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Ok(day.and_time(chrono::NaiveTime::MIN).and_utc());
    }
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| format!("'{text}' is not a date (YYYY-MM-DD)"))
}

fn effect_type(name: &str) -> Result<EffectType, String> {
    [
        EffectType::Grant,
        EffectType::Revoke,
        EffectType::Obligation,
        EffectType::Prohibition,
        EffectType::MonetaryTransfer,
        EffectType::StatusChange,
        EffectType::Custom,
    ]
    .into_iter()
    .find(|t| format!("{t:?}").eq_ignore_ascii_case(name))
    .ok_or_else(|| format!("'{name}' is not an effect type"))
}

fn status(name: &str) -> Result<StatuteStatus, String> {
    [
        StatuteStatus::Draft,
        StatuteStatus::UnderReview,
        StatuteStatus::Approved,
        StatuteStatus::Active,
        StatuteStatus::Repealed,
        StatuteStatus::Superseded,
    ]
    .into_iter()
    .find(|s| format!("{s:?}").eq_ignore_ascii_case(name))
    .ok_or_else(|| format!("'{name}' is not a status"))
}
