//! Reading a document a few records at a time, from a reader.
//!
//! A document is taken apart into smaller documents of the same format, its
//! parts, which are imported one after the other. The statutes are those of
//! the whole document: `tests` compares the two for every format here.
//!
//! * XML ([`xml`]) and L4 ([`l4`]) are read once. A part of an XML document
//!   has the start tags of the elements around its records.
//! * JSON ([`json`]) is read twice, because what is outside the records may
//!   come after them. That needs a file.
//!
//! How much of the text is in memory depends on the chunk size and on the
//! longest record.

pub(crate) mod json;
pub(crate) mod l4;
pub(crate) mod xml;

use crate::condition_expr::excerpt;
use crate::records::{Layout, layout};
use crate::{ConversionReport, InteropError, InteropResult, LegalConverter, LegalFormat};
use legalis_core::Statute;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// When a part is full: at whichever limit is reached first. It has at least
/// one record.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) records: usize,
    pub(crate) bytes: usize,
}

/// A document with some of the records.
#[derive(Debug)]
pub(crate) struct Part {
    pub(crate) text: String,
    pub(crate) records: usize,
    /// The lines of the source before this part, where they are known.
    pub(crate) lines: usize,
}

/// A document in parts.
pub(crate) trait Parts {
    /// The next part; `None` at the end.
    fn next_part(&mut self) -> InteropResult<Option<Part>>;

    /// The most text that was held at a time, in bytes.
    fn peak(&self) -> usize;
}

/// What was read before a part, for the importers that number what has no
/// name of its own.
#[derive(Debug, Default)]
pub(crate) struct Position {
    pub(crate) records: usize,
    pub(crate) statutes: usize,
    pub(crate) lines: usize,
    /// The ids that are taken, where an importer keeps them distinct.
    pub(crate) ids: HashSet<String>,
}

/// Whether documents of `format` are read in parts from any reader.
pub(crate) fn from_reader(format: LegalFormat) -> bool {
    matches!(
        format,
        LegalFormat::AkomaNtoso
            | LegalFormat::LegalDocML
            | LegalFormat::LegalRuleML
            | LegalFormat::LKIF
            | LegalFormat::LegalCite
            | LegalFormat::MetaLex
            | LegalFormat::Mpeg21Rel
            | LegalFormat::Formex
            | LegalFormat::Niem
            | LegalFormat::L4
    )
}

/// Whether documents of `format` are read in parts from a file: also the
/// JSON formats whose records do not refer to each other.
pub(crate) fn from_file(format: LegalFormat) -> bool {
    from_reader(format)
        || matches!(
            format,
            LegalFormat::FinReg
                | LegalFormat::MiFID2
                | LegalFormat::Basel3
                | LegalFormat::RegML
                | LegalFormat::Xbrl
                | LegalFormat::SalesforceContract
                | LegalFormat::DocuSign
                | LegalFormat::PdfLegal
        )
}

/// The parts of what `reader` gives: one, unless [`from_reader`].
pub(crate) fn parts<'r, R: BufRead + 'r>(
    reader: R,
    format: LegalFormat,
    limits: Limits,
) -> Box<dyn Parts + 'r> {
    match layout(format).filter(|_| from_reader(format)) {
        Some(Layout::Xml { names, inner }) => {
            Box::new(xml::XmlParts::new(reader, names, inner, limits))
        }
        Some(Layout::L4) => Box::new(l4::L4Parts::new(reader, limits)),
        Some(Layout::Json(_)) | None => Box::new(Whole::new(reader)),
    }
}

/// The parts of the file at `path`: one, unless [`from_file`] and the
/// document has records in an order that allows it.
pub(crate) fn file_parts(
    path: &Path,
    format: LegalFormat,
    limits: Limits,
    buffer: usize,
) -> InteropResult<Box<dyn Parts>> {
    if let Some(Layout::Json(lists)) = layout(format).filter(|_| from_file(format))
        && let Some(parts) = json::JsonParts::open(path, lists, limits, buffer)?
    {
        return Ok(Box::new(parts));
    }
    let file = BufReader::with_capacity(buffer.max(1), File::open(path)?);
    Ok(parts(file, format, limits))
}

/// The whole of what a reader gives, as one part.
pub(crate) struct Whole<R> {
    reader: Option<R>,
    peak: usize,
}

impl<R: BufRead> Whole<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader: Some(reader),
            peak: 0,
        }
    }
}

impl<R: BufRead> Parts for Whole<R> {
    fn next_part(&mut self) -> InteropResult<Option<Part>> {
        let Some(mut reader) = self.reader.take() else {
            return Ok(None);
        };
        let mut text = String::new();
        reader.read_to_string(&mut text)?;
        self.peak = text.len();
        Ok(Some(Part {
            text,
            records: 0,
            lines: 0,
        }))
    }

    fn peak(&self) -> usize {
        self.peak
    }
}

/// Imports the parts of a document.
pub(crate) struct Importer<'r> {
    converter: LegalConverter,
    format: LegalFormat,
    parts: Box<dyn Parts + 'r>,
    position: Position,
    report: ConversionReport,
    notes: HashSet<String>,
    read: usize,
    /// The last part, until it is known whether there is a statute at all.
    empty: Option<String>,
    done: bool,
}

impl<'r> Importer<'r> {
    pub(crate) fn new(parts: Box<dyn Parts + 'r>, format: LegalFormat) -> Self {
        Self {
            converter: LegalConverter::new(),
            format,
            parts,
            position: Position::default(),
            report: ConversionReport::new(format, LegalFormat::Legalis),
            notes: HashSet::new(),
            read: 0,
            empty: None,
            done: false,
        }
    }

    /// The statutes of the next part; `None` at the end. There are none
    /// after an error.
    pub(crate) fn next_statutes(&mut self) -> InteropResult<Option<Vec<Statute>>> {
        if self.done {
            return Ok(None);
        }
        let result = self.step();
        self.done = !matches!(result, Ok(Some(_)));
        result
    }

    fn step(&mut self) -> InteropResult<Option<Vec<Statute>>> {
        let Some(part) = self.parts.next_part()? else {
            // Nothing was found. What that means is for the importer to say.
            let Some(text) = self.empty.take() else {
                return Ok(None);
            };
            let (statutes, report) = self.converter.import(&text, self.format)?;
            merge_notes(&mut self.report, report, &mut self.notes);
            return Ok(Some(statutes).filter(|s| !s.is_empty()));
        };
        self.read += 1;
        self.position.lines = part.lines;
        let first = self.position.records + 1;
        let (statutes, report) = self
            .converter
            .import_part(&part.text, self.format, &mut self.position)
            .map_err(|error| match error {
                // Its place is one in the part, not in the document.
                InteropError::ParseError(message) if self.read > 1 => {
                    let last = first + part.records.saturating_sub(1);
                    InteropError::ParseError(format!("records {first} to {last}: {message}"))
                }
                other => other,
            })?;
        self.position.records += part.records;
        self.position.statutes += statutes.len();
        merge_notes(&mut self.report, report, &mut self.notes);
        self.report.statutes_converted += statutes.len();
        self.empty = (self.position.statutes == 0).then_some(part.text);
        Ok(Some(statutes))
    }

    /// The report on what was read up to now.
    pub(crate) fn report(&self) -> &ConversionReport {
        &self.report
    }

    pub(crate) fn peak(&self) -> usize {
        self.parts.peak()
    }

    /// Imports the rest.
    pub(crate) fn collect(&mut self) -> InteropResult<Vec<Statute>> {
        let mut all = Vec::new();
        while let Some(statutes) = self.next_statutes()? {
            all.extend(statutes);
        }
        Ok(all)
    }
}

/// Adds the notes of `part` to `report`. A note that is there already is not
/// repeated: importers note once what a document has several times. The
/// confidence sinks as if one importer had made all the notes.
pub(crate) fn merge_notes(
    report: &mut ConversionReport,
    part: ConversionReport,
    seen: &mut HashSet<String>,
) {
    let mut explained: f64 = 1.0;
    let mut own = HashSet::new();
    for note in part.unsupported_features {
        explained -= 0.1;
        // Twice in one part is twice.
        if own.contains(&note) || seen.insert(note.clone()) {
            own.insert(note.clone());
            report.add_unsupported(note);
        }
    }
    for note in part.warnings {
        explained -= 0.05;
        if own.contains(&note) || seen.insert(note.clone()) {
            own.insert(note.clone());
            report.add_warning(note);
        }
    }
    let unexplained = explained.max(0.0) - part.confidence;
    if unexplained > 1e-9 {
        report.confidence = (report.confidence - unexplained).max(0.0);
    }
}

/// An error about the form of the document.
fn malformed(message: impl std::fmt::Display) -> InteropError {
    InteropError::ParseError(message.to_string())
}

/// `bytes` as text.
fn text(bytes: Vec<u8>) -> InteropResult<String> {
    String::from_utf8(bytes).map_err(|e| {
        let at = e.utf8_error().valid_up_to();
        let start = String::from_utf8_lossy(e.as_bytes().get(..at).unwrap_or_default());
        let tail: String = start.chars().rev().take(20).collect();
        let tail: String = tail.chars().rev().collect();
        malformed(format!("not UTF-8 after '{}'", excerpt(&tail)))
    })
}

#[cfg(test)]
mod tests;
