//! Akoma Ntoso 3.0 documents (OASIS LegalDocML) of registry entries, written
//! and read back.
//!
//! The visible document holds the law as text: the title in `<preface>`, and
//! sections for the conditions, the effect, the exceptions, the discretion and
//! the validity of the statute. The exact entry is also carried as JSON in
//! `<meta><proprietary>`, the place the standard reserves for data of a
//! producer. Reading such a document checks that the visible text is the one
//! the carried entry renders to, so an edit of one without the other is
//! refused instead of being silently ignored. Documents without the carried
//! entry are read as text (`government_import`): their conditions are not
//! formalised.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use legalis_core::Statute;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};

use crate::government_import::akn;
use crate::{StatuteEntry, StatuteStatus};

/// The namespace of Akoma Ntoso 3.0.
pub(crate) const AKN_NAMESPACE: &str = "http://docs.oasis-open.org/legaldocml/ns/akn/3.0";
const PAYLOAD_NAMESPACE: &str = "https://legalis.rs/ns/registry";
const PAYLOAD_ELEMENT: &str = "legalis:statute";
const PAYLOAD_FORMAT: u32 = 1;
const MAX_DEPTH: usize = 128;

#[derive(Serialize, Deserialize)]
struct Payload {
    format: u32,
    statute: Statute,
    jurisdiction: String,
    status: StatuteStatus,
    effective_date: Option<DateTime<Utc>>,
    expiry_date: Option<DateTime<Utc>>,
    amends: Option<String>,
    supersedes: Vec<String>,
    references: Vec<String>,
    tags: Vec<String>,
    metadata: BTreeMap<String, String>,
}

/// Characters XML 1.0 cannot hold.
fn illegal(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}')
}

/// Element or attribute content; characters XML cannot hold become U+FFFD.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            c if illegal(c) => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// One URI path segment: everything but `A-Z a-z 0-9 . _ -` percent-encoded.
fn segment(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"._-".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The visible sections of the body: heading and paragraphs.
fn sections(statute: &Statute) -> Vec<(&'static str, Vec<String>)> {
    let mut sections = Vec::new();
    if !statute.applies_to.is_empty() {
        sections.push(("Applies to", statute.applies_to.clone()));
    }
    if !statute.preconditions.is_empty() {
        let conditions = statute.preconditions.iter().map(ToString::to_string);
        sections.push(("Conditions", conditions.collect()));
    }
    let effect = &statute.effect;
    let mut text = vec![format!("{:?}: {}", effect.effect_type, effect.description)];
    let parameters: BTreeMap<_, _> = effect.parameters.iter().collect();
    text.extend(parameters.iter().map(|(k, v)| format!("{k} = {v}")));
    sections.push(("Effect", text));
    if !statute.exceptions.is_empty() {
        let exceptions = statute
            .exceptions
            .iter()
            .map(|e| format!("{}: {} (when {})", e.id, e.description, e.condition));
        sections.push(("Exceptions", exceptions.collect()));
    }
    if let Some(logic) = &statute.discretion_logic {
        sections.push(("Discretion", vec![logic.clone()]));
    }
    let validity = &statute.temporal_validity;
    let mut dates = Vec::new();
    if let Some(date) = validity.effective_date {
        dates.push(format!("In force from {date}"));
    }
    if let Some(date) = validity.expiry_date {
        dates.push(format!("Expires {date}"));
    }
    if !dates.is_empty() {
        sections.push(("Validity", dates));
    }
    if !statute.derives_from.is_empty() {
        sections.push(("Derived from", statute.derives_from.clone()));
    }
    sections
}

/// Writes `entry` as an Akoma Ntoso act.
///
/// The work date is the enactment date when the statute states one, else the
/// creation of the registry record (named as such). The expression language is
/// the `language` metadata value when it is a three-letter ISO 639-2 code,
/// else `und` (undetermined).
pub(crate) fn write(entry: &StatuteEntry) -> Result<String, String> {
    let statute = &entry.statute;
    if statute.id.is_empty() || entry.jurisdiction.trim().is_empty() {
        return Err("an Akoma Ntoso document needs a statute id and a jurisdiction".into());
    }
    let payload = Payload {
        format: PAYLOAD_FORMAT,
        statute: statute.clone(),
        jurisdiction: entry.jurisdiction.clone(),
        status: entry.status,
        effective_date: entry.effective_date,
        expiry_date: entry.expiry_date,
        amends: entry.amends.clone(),
        supersedes: entry.supersedes.clone(),
        references: entry.references.clone(),
        tags: entry.tags.clone(),
        metadata: entry.metadata.clone().into_iter().collect(),
    };
    // serde_json escapes control characters itself; U+FFFE and U+FFFF can
    // only occur inside its strings, where `\u` escapes mean the same.
    let payload = serde_json::to_string(&payload)
        .map_err(|e| format!("statute {}: {e}", statute.id))?
        .replace('\u{FFFE}', "\\ufffe")
        .replace('\u{FFFF}', "\\uffff");

    let country = segment(&entry.jurisdiction.to_lowercase());
    let work = format!("/akn/{country}/act/{}", segment(&statute.id));
    let language = entry
        .metadata
        .get("language")
        .filter(|l| l.len() == 3 && l.bytes().all(|b| b.is_ascii_lowercase()))
        .map_or("und", String::as_str);
    let (work_date, work_kind) = match statute.temporal_validity.enacted_at {
        Some(date) => (date, "enactment"),
        None => (entry.created_at, "registryRecordCreation"),
    };
    let work_date = work_date.format("%Y-%m-%d");
    let version_date = entry.modified_at.format("%Y-%m-%d");
    let expression = format!("{work}/{language}@{version_date}");
    let level = |name: &str, this: String, uri: &str, date: String, kind: &str, rest: String| {
        format!(
            "<FRBR{name}><FRBRthis value=\"{this}\"/><FRBRuri value=\"{uri}\"/>\
             <FRBRdate date=\"{date}\" name=\"{kind}\"/><FRBRauthor href=\"#legalis\"/>{rest}</FRBR{name}>"
        )
    };

    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <akomaNtoso xmlns=\"{AKN_NAMESPACE}\"><act name=\"act\"><meta>\
         <identification source=\"#legalis\">"
    );
    out.push_str(&level(
        "Work",
        format!("{work}/!main"),
        &work,
        work_date.to_string(),
        work_kind,
        format!("<FRBRcountry value=\"{country}\"/>"),
    ));
    out.push_str(&level(
        "Expression",
        format!("{expression}/!main"),
        &expression,
        version_date.to_string(),
        "registryRecordModification",
        format!("<FRBRlanguage language=\"{language}\"/>"),
    ));
    out.push_str(&level(
        "Manifestation",
        format!("{expression}/!main.xml"),
        &format!("{expression}.akn"),
        version_date.to_string(),
        "registryRecordModification",
        String::new(),
    ));
    out.push_str(&format!(
        "</identification><references source=\"#legalis\">\
         <TLCOrganization eId=\"legalis\" href=\"/akn/ontology/organization/legalis\" showAs=\"Legalis registry\"/>\
         </references><proprietary source=\"#legalis\">\
         <{PAYLOAD_ELEMENT} xmlns:legalis=\"{PAYLOAD_NAMESPACE}\">{}</{PAYLOAD_ELEMENT}>\
         </proprietary></meta>",
        escape(&payload)
    ));
    out.push_str(&format!(
        "<preface><p><docTitle>{}</docTitle></p></preface><body>",
        escape(&statute.title)
    ));
    for (index, (heading, paragraphs)) in sections(statute).into_iter().enumerate() {
        let number = index + 1;
        out.push_str(&format!(
            "<section eId=\"sec_{number}\"><num>{number}</num><heading>{heading}</heading><content>"
        ));
        for paragraph in paragraphs {
            out.push_str(&format!("<p>{}</p>", escape(&paragraph)));
        }
        out.push_str("</content></section>");
    }
    out.push_str("</body></act></akomaNtoso>\n");
    Ok(out)
}

/// The text of the carried entry, if the document has one.
fn carried(xml: &str) -> Result<Option<String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut depth = 0usize;
    let mut text: Option<String> = None;
    let mut inside = false;
    loop {
        match reader.read_event().map_err(|e| format!("XML: {e}"))? {
            Event::Start(e) => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(format!("XML nested deeper than {MAX_DEPTH}"));
                }
                if inside {
                    return Err("the carried entry holds markup".into());
                }
                if e.name().as_ref() == PAYLOAD_ELEMENT.as_bytes() {
                    if text.is_some() {
                        return Err("the document carries two entries".into());
                    }
                    text = Some(String::new());
                    inside = true;
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                inside = false;
            }
            Event::Text(t) if inside => {
                let decoded = t.decode().map_err(|e| format!("XML text: {e}"))?;
                text.get_or_insert_default().push_str(&decoded);
            }
            Event::GeneralRef(r) if inside => {
                let resolved = match r.resolve_char_ref().map_err(|e| format!("XML: {e}"))? {
                    Some(c) => c.to_string(),
                    None => {
                        let name = r.decode().map_err(|e| format!("XML: {e}"))?;
                        quick_xml::escape::resolve_predefined_entity(&name)
                            .ok_or_else(|| format!("unknown XML entity &{name};"))?
                            .to_string()
                    }
                };
                text.get_or_insert_default().push_str(&resolved);
            }
            Event::Eof => return Ok(text),
            _ => {}
        }
    }
}

/// Reads an act or bill. `jurisdiction`, when given and not empty, is the
/// entry's; otherwise the document's is.
pub(crate) fn read(xml: &str, jurisdiction: &str) -> Result<StatuteEntry, String> {
    // This also refuses malformed documents and document type declarations.
    let visible = akn::statute(xml)?;
    let Some(text) = carried(xml)? else {
        let mut entry = visible;
        entry.jurisdiction = if jurisdiction.is_empty() {
            entry.statute.jurisdiction.clone().unwrap_or_default()
        } else {
            jurisdiction.to_string()
        };
        return Ok(entry);
    };
    let payload: Payload =
        serde_json::from_str(&text).map_err(|e| format!("carried entry: {e}"))?;
    if payload.format != PAYLOAD_FORMAT {
        return Err(format!("carried entry: unknown format {}", payload.format));
    }
    let conditions = payload.statute.preconditions.iter();
    for condition in conditions.chain(payload.statute.exceptions.iter().map(|e| &e.condition)) {
        condition.check_nesting().map_err(|e| e.to_string())?;
    }
    let mut entry = StatuteEntry::new(payload.statute, payload.jurisdiction);
    entry.status = payload.status;
    entry.effective_date = payload.effective_date;
    entry.expiry_date = payload.expiry_date;
    entry.amends = payload.amends;
    entry.supersedes = payload.supersedes;
    entry.references = payload.references;
    entry.tags = payload.tags;
    entry.metadata = payload.metadata.into_iter().collect();

    let expected = akn::statute(&write(&entry)?)?;
    // The work URI states the id and the jurisdiction.
    if expected.metadata.get("akn_work_uri") != visible.metadata.get("akn_work_uri")
        || expected.statute.title != visible.statute.title
        || expected.statute.effect.description != visible.statute.effect.description
    {
        return Err(
            "the visible text of the document differs from the entry it carries".to_string(),
        );
    }
    if !jurisdiction.is_empty() {
        entry.jurisdiction = jurisdiction.to_string();
    }
    Ok(entry)
}

#[cfg(test)]
mod tests;
