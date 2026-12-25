//! One act or bill of an Akoma Ntoso 3.0 document (OASIS LegalDocML).
//!
//! The reader goes by local names, so any namespace prefix works, and takes
//! what a registry entry has a place for: the FRBR work identification, the
//! title and the text of the body.

use legalis_core::{Effect, EffectType, Statute};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::parse::{MAX_XML_DEPTH, NOT_FORMALISED};
use crate::StatuteEntry;

#[derive(Default)]
struct Document {
    kind: Option<String>,
    work_uri: Option<String>,
    work_this: Option<String>,
    country: Option<String>,
    date: Option<(String, String)>,
    short_title: String,
    doc_title: String,
    long_title: String,
    first_heading: String,
    body: String,
}

fn local(name: &[u8]) -> Result<String, String> {
    let name = std::str::from_utf8(name).map_err(|e| format!("element name: {e}"))?;
    Ok(name.rsplit(':').next().unwrap_or(name).to_string())
}

fn attribute(element: &BytesStart<'_>, wanted: &str) -> Result<Option<String>, String> {
    for attr in element.attributes() {
        let attr = attr.map_err(|e| format!("attribute: {e}"))?;
        if attr.key.as_ref() == wanted.as_bytes() {
            return attr
                .normalized_value(quick_xml::XmlVersion::Explicit1_0)
                .map(|v| Some(v.into_owned()))
                .map_err(|e| format!("attribute {wanted}: {e}"));
        }
    }
    Ok(None)
}

impl Document {
    fn open(&mut self, path: &[String], e: &BytesStart<'_>) -> Result<(), String> {
        let (Some(name), depth) = (path.last(), path.len()) else {
            return Ok(());
        };
        if depth == 1 && name != "akomaNtoso" {
            return Err(format!("the root element is <{name}>, not <akomaNtoso>"));
        }
        if depth == 2 {
            if !matches!(name.as_str(), "act" | "bill") {
                return Err(format!("<{name}> documents are not statutes"));
            }
            if self.kind.replace(name.clone()).is_some() {
                return Err("holds more than one document".to_string());
            }
        }
        if path.iter().any(|p| p == "FRBRWork") {
            match name.as_str() {
                "FRBRuri" => self.work_uri = attribute(e, "value")?,
                "FRBRthis" => self.work_this = attribute(e, "value")?,
                "FRBRcountry" => self.country = attribute(e, "value")?,
                "FRBRdate" if self.date.is_none() => {
                    let kind = attribute(e, "name")?.unwrap_or_default();
                    self.date = attribute(e, "date")?.map(|d| (kind, d));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn text(&mut self, path: &[String], text: &str) {
        let inside = |name: &str| path.iter().any(|p| p == name);
        if path.get(2).is_some_and(|p| p == "body") {
            if inside("heading") && !self.first_heading.ends_with('\n') {
                self.first_heading.push_str(text);
            }
            self.body.push_str(text);
        }
        if inside("shortTitle") {
            self.short_title.push_str(text);
        } else if inside("docTitle") {
            self.doc_title.push_str(text);
        } else if inside("longTitle") {
            self.long_title.push_str(text);
        }
    }

    fn close(&mut self, name: &str) {
        if name == "heading" && !self.first_heading.trim().is_empty() {
            self.first_heading.push('\n');
        }
        // Inline elements continue the line, all others end it.
        const INLINE: [&str; 14] = [
            "ref", "rref", "mref", "def", "term", "i", "b", "u", "sup", "sub", "span", "date",
            "num", "a",
        ];
        if name == "num" {
            self.body.push(' ');
        } else if !INLINE.contains(&name) {
            self.body.push('\n');
        }
    }
}

/// Collapses runs of blanks within lines and drops empty lines.
fn tidy(text: &str) -> String {
    text.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The id of a work URI. This crate's own export writes
/// `/akn/<jurisdiction>/act/<id>`, which gives `<id>`; the longer URIs of
/// published documents (`/akn/uk/act/2010-04-08/15`) are joined with `-`
/// without the `akn`, because the last segment alone is not unique.
fn id_of(uri: &str) -> Option<String> {
    let path = match uri.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        None => uri,
    };
    let mut segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.first() == Some(&"akn") {
        segments.remove(0);
    }
    match segments.as_slice() {
        [] => None,
        [_, "act" | "bill", id] => Some((*id).to_string()),
        all => Some(all.join("-")),
    }
}

/// Reads the act or bill in `xml`.
pub(crate) fn statute(xml: &str) -> Result<StatuteEntry, String> {
    let document = read(xml)?;
    let uri = document
        .work_uri
        .or(document.work_this)
        .ok_or("has no FRBRWork URI")?;
    let id = id_of(&uri).ok_or_else(|| format!("work URI '{uri}' names nothing"))?;
    let title = [
        &document.short_title,
        &document.doc_title,
        &document.long_title,
        &document.first_heading,
    ]
    .into_iter()
    .map(|t| {
        tidy(
            t.split('\n')
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default(),
        )
    })
    .find(|t| !t.is_empty())
    .ok_or("has no title")?;
    let body = tidy(&document.body);
    if body.is_empty() {
        return Err("has no text in its body".into());
    }
    let mut statute = Statute::new(id, title, Effect::new(EffectType::Custom, body));
    statute.discretion_logic = Some(NOT_FORMALISED.to_string());
    // FRBRcountry is an ISO 3166-1 alpha-2 code, usually in lower case.
    statute.jurisdiction = document
        .country
        .filter(|c| !c.trim().is_empty())
        .map(|c| c.to_uppercase());
    let mut entry = StatuteEntry::new(statute, "");
    entry.metadata.insert("akn_work_uri".into(), uri);
    if let Some(kind) = document.kind {
        entry.metadata.insert("akn_document_type".into(), kind);
    }
    if let Some((kind, date)) = document.date {
        entry.metadata.insert("akn_work_date".into(), date);
        if !kind.is_empty() {
            entry.metadata.insert("akn_work_date_kind".into(), kind);
        }
    }
    Ok(entry)
}

fn read(xml: &str) -> Result<Document, String> {
    let mut reader = Reader::from_str(xml);
    let mut path: Vec<String> = Vec::new();
    let mut document = Document::default();
    loop {
        let event = reader.read_event().map_err(|e| format!("XML: {e}"))?;
        match event {
            Event::Start(e) => {
                if path.len() >= MAX_XML_DEPTH {
                    return Err(format!("XML nested deeper than {MAX_XML_DEPTH}"));
                }
                path.push(local(e.name().as_ref())?);
                document.open(&path, &e)?;
            }
            Event::Empty(e) => {
                path.push(local(e.name().as_ref())?);
                document.open(&path, &e)?;
                if let Some(name) = path.pop() {
                    document.close(&name);
                }
            }
            Event::End(e) => {
                let name = local(e.name().as_ref())?;
                if path.pop().as_ref() != Some(&name) {
                    return Err(format!("XML: unexpected </{name}>"));
                }
                document.close(&name);
            }
            Event::Text(t) => {
                let text = t.decode().map_err(|e| format!("XML text: {e}"))?;
                document.text(&path, &text);
            }
            Event::CData(t) => {
                let text = t.decode().map_err(|e| format!("XML text: {e}"))?;
                document.text(&path, &text);
            }
            Event::GeneralRef(r) => {
                let resolved = match r.resolve_char_ref().map_err(|e| format!("XML: {e}"))? {
                    Some(c) => c.to_string(),
                    None => {
                        let name = r.decode().map_err(|e| format!("XML: {e}"))?;
                        quick_xml::escape::resolve_predefined_entity(&name)
                            .ok_or_else(|| format!("unknown XML entity &{name};"))?
                            .to_string()
                    }
                };
                document.text(&path, &resolved);
            }
            Event::DocType(_) => return Err("document type declarations are refused".into()),
            Event::Eof if path.is_empty() && document.kind.is_some() => return Ok(document),
            Event::Eof => return Err("XML: no complete akomaNtoso document".into()),
            _ => {}
        }
    }
}
