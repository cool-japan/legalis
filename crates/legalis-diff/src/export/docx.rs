//! Tracked changes in WordprocessingML (ECMA-376 / ISO/IEC 29500-1, sections
//! 17.13.5.14 `del`, 17.13.5.15 `del` of a paragraph mark, 17.13.5.18 `ins`
//! and 17.13.5.19), and the package around the document (part 2).

use super::markup_escape;
use crate::{Change, ChangeType, StatuteDiff};
use legalis_core::clock::Clock;
use std::fmt::Write;

/// Collects the body of a document. Writing to a `String` does not fail, so
/// the results of `write!` are not looked at.
struct Body {
    xml: String,
    /// The attributes of a revision after its id.
    who_and_when: String,
    revisions: usize,
}

/// How a piece of text takes part in the changes.
#[derive(Clone, Copy, PartialEq)]
enum Track {
    None,
    Inserted,
    Deleted,
}

impl Track {
    fn element(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Inserted => Some("w:ins"),
            Self::Deleted => Some("w:del"),
        }
    }
}

impl Body {
    /// The start of a revision element, up to its attributes: every revision
    /// needs its own id.
    fn revision(&mut self, element: &str) -> String {
        self.revisions += 1;
        format!(
            "<{element} w:id=\"{}\" {}",
            self.revisions, self.who_and_when
        )
    }

    fn run(&mut self, text: &str, track: Track, properties: &str) {
        if let Some(element) = track.element() {
            let start = self.revision(element);
            let _ = write!(self.xml, "{start}>");
        }
        let tag = if track == Track::Deleted {
            "w:delText"
        } else {
            "w:t"
        };
        let _ = write!(self.xml, "<w:r>{properties}");
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                self.xml.push_str("<w:br/>");
            }
            for (index, piece) in line.split('\t').enumerate() {
                if index > 0 {
                    self.xml.push_str("<w:tab/>");
                }
                if !piece.is_empty() {
                    let piece = markup_escape(piece);
                    let _ = write!(self.xml, "<{tag} xml:space=\"preserve\">{piece}</{tag}>");
                }
            }
        }
        self.xml.push_str("</w:r>");
        if let Some(element) = track.element() {
            let _ = write!(self.xml, "</{element}>");
        }
    }

    /// A paragraph that is inserted or deleted as a whole has a tracked mark
    /// too. Otherwise an empty paragraph would stay behind.
    fn paragraph(&mut self, mark: Track, runs: &[(&str, Track, &str)]) {
        self.xml.push_str("<w:p>");
        if let Some(element) = mark.element() {
            let start = self.revision(element);
            let _ = write!(self.xml, "<w:pPr><w:rPr>{start}/></w:rPr></w:pPr>");
        }
        for (text, track, properties) in runs {
            self.run(text, *track, properties);
        }
        self.xml.push_str("</w:p>\n");
    }

    fn change(&mut self, change: &Change) {
        const BOLD: &str = "<w:rPr><w:b/></w:rPr>";
        let label = format!("{}: ", change.target);
        match (change.change_type, &change.old_value, &change.new_value) {
            (ChangeType::Added, _, Some(new)) => self.paragraph(
                Track::Inserted,
                &[(&label, Track::Inserted, BOLD), (new, Track::Inserted, "")],
            ),
            (ChangeType::Removed, Some(old), _) => self.paragraph(
                Track::Deleted,
                &[(&label, Track::Deleted, BOLD), (old, Track::Deleted, "")],
            ),
            (ChangeType::Modified, old, new) if old.is_some() || new.is_some() => {
                let mut runs = vec![(label.as_str(), Track::None, BOLD)];
                runs.extend(old.iter().map(|old| (old.as_str(), Track::Deleted, "")));
                runs.extend(new.iter().map(|new| (new.as_str(), Track::Inserted, "")));
                self.paragraph(Track::None, &runs);
            }
            // Without a value there is no text to track.
            _ => self.paragraph(
                Track::None,
                &[
                    (&label, Track::None, BOLD),
                    (&change.description, Track::None, ""),
                ],
            ),
        }
    }
}

/// The main document part.
pub(super) fn document(diff: &StatuteDiff, author: &str, clock: &dyn Clock) -> String {
    let mut body = Body {
        xml: String::new(),
        who_and_when: format!(
            "w:author=\"{}\" w:date=\"{}\"",
            markup_escape(author),
            clock.now().format("%Y-%m-%dT%H:%M:%SZ")
        ),
        revisions: 0,
    };
    let heading = format!("Changes to Statute: {}", diff.statute_id);
    body.paragraph(
        Track::None,
        &[(
            &heading,
            Track::None,
            "<w:rPr><w:b/><w:sz w:val=\"32\"/></w:rPr>",
        )],
    );
    for change in &diff.changes {
        body.change(change);
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n\
         <w:body>\n{}</w:body>\n</w:document>\n",
        body.xml
    )
}

#[cfg(feature = "docx")]
const CONTENT_TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
    <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
    <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
    <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
    <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
    </Types>\n";

#[cfg(feature = "docx")]
const RELATIONSHIPS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
    <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
    <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
    </Relationships>\n";

/// The package. Its entries are not compressed and have the time of the
/// clock, so equal input gives equal bytes.
#[cfg(feature = "docx")]
pub(super) fn package(
    document: &str,
    clock: &dyn Clock,
) -> crate::service_error::ServiceResult<Vec<u8>> {
    use oxiarc_archive::zip::{CompressionMethod, ZipWriter};
    let failed = |err: oxiarc_core::OxiArcError| {
        crate::service_error::ServiceError::Persistence(format!("Word document: {err}"))
    };
    let mut writer = ZipWriter::new(Vec::new());
    for (name, content) in [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", RELATIONSHIPS),
        ("word/document.xml", document),
    ] {
        let content = content.as_bytes();
        writer
            .add_file_raw(
                name,
                CompressionMethod::Stored,
                oxiarc_core::Crc32::compute(content),
                content.len() as u64,
                Some(clock.now().into()),
                content,
            )
            .map_err(failed)?;
    }
    writer.finish().map_err(failed)?;
    writer.into_inner().map_err(failed)
}
