//! The formats of [`FormatMigrator`](super::FormatMigrator), record by record.

use legalis_core::formats::XmlConverter;
use serde_json::{Value, json};

use super::MigrationFormat;
use crate::StatuteEntry;
use crate::government_import::{GovernmentDataFormat, ImportSource, NOT_FORMALISED, parse_source};

/// The CSV column saying that a row without discretion applies as stated,
/// instead of being text whose conditions are unknown.
const AS_STATED: &str = "legalis_conditions_complete";

pub(super) struct Source {
    pub(super) records: Vec<Result<StatuteEntry, String>>,
    /// What of the document is not migrated at all.
    pub(super) notes: Vec<String>,
}

fn entry_of(statute: legalis_core::Statute) -> StatuteEntry {
    let jurisdiction = statute.jurisdiction.clone().unwrap_or_default();
    StatuteEntry::new(statute, jurisdiction)
}

fn one_or_many(document: Value) -> Vec<Value> {
    match document {
        Value::Array(records) => records,
        single => vec![single],
    }
}

fn from_value<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|e| e.to_string())
}

fn tabular(format: GovernmentDataFormat, data: &str) -> Result<Source, String> {
    let source = ImportSource::new("migration", "", format);
    let parsed = parse_source(&source, data.as_bytes()).map_err(|e| e.to_string())?;
    let mut records: Vec<Result<StatuteEntry, String>> = parsed
        .entries
        .into_iter()
        .map(|mut entry| {
            if format == GovernmentDataFormat::Csv
                && entry.metadata.remove(AS_STATED).as_deref() == Some("true")
                && entry.statute.discretion_logic.as_deref() == Some(NOT_FORMALISED)
            {
                entry.statute.discretion_logic = None;
            }
            Ok(entry)
        })
        .collect();
    records.extend(parsed.errors.into_iter().map(Err));
    Ok(Source {
        records,
        notes: Vec::new(),
    })
}

pub(super) fn read(format: MigrationFormat, data: &str) -> Result<Source, String> {
    let json = || serde_json::from_str::<Value>(data).map_err(|e| format!("not JSON: {e}"));
    let plain = |records| Source {
        records,
        notes: Vec::new(),
    };
    Ok(match format {
        MigrationFormat::JsonV1 => plain(
            one_or_many(json()?)
                .into_iter()
                .map(|v| from_value(v).map(entry_of))
                .collect(),
        ),
        MigrationFormat::JsonCurrent => plain(
            one_or_many(json()?)
                .into_iter()
                .map(from_value::<StatuteEntry>)
                .collect(),
        ),
        MigrationFormat::JsonV2 => {
            let mut document = json()?;
            let Some(Value::Array(records)) = document.get_mut("statutes").map(Value::take) else {
                return Err("no array 'statutes'".to_string());
            };
            let notes = ["versions", "events"]
                .into_iter()
                .filter(|key| {
                    document.get(key).is_some_and(|v| {
                        v.as_array().is_some_and(|a| !a.is_empty())
                            || v.as_object().is_some_and(|o| !o.is_empty())
                    })
                })
                .map(|key| format!("the document's '{key}' are not migrated"))
                .collect();
            Source {
                records: records
                    .into_iter()
                    .map(from_value::<StatuteEntry>)
                    .collect(),
                notes,
            }
        }
        MigrationFormat::Csv => tabular(GovernmentDataFormat::Csv, data)?,
        MigrationFormat::XmlLegacy => tabular(GovernmentDataFormat::Xml, data)?,
        MigrationFormat::AkomaNtoso => plain(vec![Ok(crate::akn_doc::read(data, "")?)]),
    })
}

/// A statute that names no jurisdiction of its own takes the entry's, so that
/// formats without a registry envelope can say it.
fn enveloped(entry: &StatuteEntry) -> StatuteEntry {
    let mut entry = entry.clone();
    if entry.statute.jurisdiction.is_none() && !entry.jurisdiction.is_empty() {
        entry.statute.jurisdiction = Some(entry.jurisdiction.clone());
    }
    entry
}

/// What a migration must keep, by name.
fn content(entry: &StatuteEntry) -> Result<Vec<(&'static str, Value)>, String> {
    let statute = serde_json::to_value(&entry.statute).map_err(|e| e.to_string())?;
    Ok(vec![
        ("statute", statute),
        ("jurisdiction", json!(entry.jurisdiction)),
        ("status", json!(entry.status)),
        ("effective date", json!(entry.effective_date)),
        ("expiry date", json!(entry.expiry_date)),
        ("amends", json!(entry.amends)),
        ("supersedes", json!(entry.supersedes)),
        ("references", json!(entry.references)),
        ("tags", json!(entry.tags)),
        ("metadata", json!(entry.metadata)),
    ])
}

/// Refuses a record that `format` would not give back as it is.
pub(super) fn check_fidelity(format: MigrationFormat, entry: &StatuteEntry) -> Result<(), String> {
    let id = &entry.statute.id;
    let lost = |why: String| format!("{id}: {format:?} cannot hold it: {why}");
    let entry = enveloped(entry);
    let written = write(format, std::slice::from_ref(&entry)).map_err(lost)?;
    let mut back = read(format, &written).map_err(lost)?.records;
    let back = match (back.pop(), back.is_empty()) {
        (Some(Ok(back)), true) => enveloped(&back),
        (Some(Err(why)), _) => return Err(lost(why)),
        _ => return Err(lost("not read back as one record".to_string())),
    };
    let differing: Vec<&str> = content(&entry)?
        .into_iter()
        .zip(content(&back)?)
        .filter(|(a, b)| a.1 != b.1)
        .map(|(a, _)| a.0)
        .collect();
    if differing.is_empty() {
        Ok(())
    } else {
        Err(lost(format!("{} would change", differing.join(", "))))
    }
}

/// Checks that `output` reads back as exactly `entries`.
pub(super) fn verify(
    format: MigrationFormat,
    output: &str,
    entries: &[StatuteEntry],
) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    let back = read(format, output)
        .map_err(|e| format!("the {format:?} output does not read back: {e}"))?
        .records;
    if back.len() != entries.len() {
        return Err(format!(
            "the {format:?} output does not read back: {} records, not {}",
            back.len(),
            entries.len()
        ));
    }
    for (entry, back) in entries.iter().zip(back) {
        if content(&enveloped(entry))? != content(&enveloped(&back?))? {
            return Err(format!(
                "{}: the {format:?} output would change it",
                entry.statute.id
            ));
        }
    }
    Ok(())
}

pub(super) fn write(format: MigrationFormat, entries: &[StatuteEntry]) -> Result<String, String> {
    let entries: Vec<StatuteEntry> = entries.iter().map(enveloped).collect();
    let pretty = |value: Value| serde_json::to_string_pretty(&value).map_err(|e| e.to_string());
    match format {
        MigrationFormat::JsonCurrent => {
            pretty(serde_json::to_value(&entries).map_err(|e| e.to_string())?)
        }
        MigrationFormat::JsonV2 => pretty(json!({ "statutes": entries })),
        MigrationFormat::JsonV1 => {
            let statutes: Vec<_> = entries.iter().map(|e| &e.statute).collect();
            pretty(serde_json::to_value(statutes).map_err(|e| e.to_string())?)
        }
        MigrationFormat::XmlLegacy => {
            let mut documents = Vec::new();
            for entry in &entries {
                let xml = XmlConverter::to_xml(&entry.statute).map_err(|e| e.to_string())?;
                let body = match xml.trim_start().strip_prefix("<?xml") {
                    Some(rest) => rest.split_once("?>").map_or("", |(_, body)| body),
                    None => &xml,
                };
                documents.push(body.trim().to_string());
            }
            Ok(format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<statutes>\n{}\n</statutes>\n",
                documents.join("\n")
            ))
        }
        MigrationFormat::AkomaNtoso => match entries.as_slice() {
            [entry] => crate::akn_doc::write(entry),
            _ => Err(format!(
                "an Akoma Ntoso act holds one statute, not {}",
                entries.len()
            )),
        },
        MigrationFormat::Csv => table(&entries),
    }
}

fn table(entries: &[StatuteEntry]) -> Result<String, String> {
    let fail = |e: csv::Error| e.to_string();
    let mut keys: Vec<&String> = entries.iter().flat_map(|e| e.metadata.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut header = vec![
        "id",
        "title",
        "effect_type",
        "effect",
        "discretion",
        "jurisdiction",
        "status",
        "effective_date",
        "expiry_date",
        "tags",
        AS_STATED,
    ];
    header.extend(keys.iter().map(|k| k.as_str()));
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record(&header).map_err(fail)?;
    for entry in entries {
        let statute = &entry.statute;
        let date = |d: Option<chrono::DateTime<chrono::Utc>>| d.map(|d| d.to_rfc3339());
        let mut row = vec![
            statute.id.clone(),
            statute.title.clone(),
            format!("{:?}", statute.effect.effect_type),
            statute.effect.description.clone(),
            statute.discretion_logic.clone().unwrap_or_default(),
            entry.jurisdiction.clone(),
            format!("{:?}", entry.status),
            date(entry.effective_date).unwrap_or_default(),
            date(entry.expiry_date).unwrap_or_default(),
            entry.tags.join(";"),
            statute.discretion_logic.is_none().to_string(),
        ];
        row.extend(
            keys.iter()
                .map(|k| entry.metadata.get(*k).cloned().unwrap_or_default()),
        );
        writer.write_record(&row).map_err(fail)?;
    }
    let bytes = writer.into_inner().map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}
