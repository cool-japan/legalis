//! Word documents in which every value has a content control.

use super::read::OWN;
use super::{MsWordClause, MsWordField, MsWordLegalDocument, MsWordMetadata};
use crate::{ConversionReport, InteropResult, LegalFormat, zip_file};
use quick_xml::escape::escape;

/// The longest text that Word takes for the name of a control.
const MAX_NAME: usize = 64;

const XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const WORD_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";

const STYLES: &str = r#"<w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style><w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:qFormat/><w:rPr><w:b/><w:sz w:val="36"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before="240"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:sz w:val="28"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:b/><w:sz w:val="24"/></w:rPr></w:style>"#;

pub(super) fn file(doc: &MsWordLegalDocument) -> InteropResult<(Vec<u8>, ConversionReport)> {
    let mut writer = Writer {
        body: String::new(),
        controls: 0,
        report: ConversionReport::new(LegalFormat::Legalis, LegalFormat::MsWordLegal),
    };
    writer.document(doc);
    let core = writer.core(&doc.metadata);
    let custom = writer.custom(&doc.metadata);
    let relationship = |n: usize, base: &str, kind: &str, target: &str| {
        format!(
            r#"<Relationship Id="rId{n}" Type="{base}/relationships/{kind}" Target="{target}"/>"#
        )
    };
    let relationships = |all: &[String]| {
        format!(
            r#"{XML}<Relationships xmlns="{PACKAGE}/relationships">{}</Relationships>"#,
            all.concat()
        )
    };
    let part =
        |name: &str, kind: &str| format!(r#"<Override PartName="/{name}" ContentType="{kind}"/>"#);
    let types = [
        part(
            "word/document.xml",
            &format!("{WORD_TYPE}.document.main+xml"),
        ),
        part("word/styles.xml", &format!("{WORD_TYPE}.styles+xml")),
        part(
            "docProps/core.xml",
            "application/vnd.openxmlformats-package.core-properties+xml",
        ),
        part(
            "docProps/custom.xml",
            "application/vnd.openxmlformats-officedocument.custom-properties+xml",
        ),
    ];
    let files = [
        (
            "[Content_Types].xml",
            format!(
                r#"{XML}<Types xmlns="{PACKAGE}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{}</Types>"#,
                types.concat()
            ),
        ),
        (
            "_rels/.rels",
            relationships(&[
                relationship(1, OFFICE, "officeDocument", "word/document.xml"),
                relationship(2, PACKAGE, "metadata/core-properties", "docProps/core.xml"),
                relationship(3, OFFICE, "custom-properties", "docProps/custom.xml"),
            ]),
        ),
        ("docProps/core.xml", core),
        ("docProps/custom.xml", custom),
        (
            "word/document.xml",
            format!(
                r#"{XML}<w:document xmlns:w="{WORD}"><w:body>{}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr></w:body></w:document>"#,
                writer.body
            ),
        ),
        (
            "word/_rels/document.xml.rels",
            relationships(&[relationship(1, OFFICE, "styles", "styles.xml")]),
        ),
        (
            "word/styles.xml",
            format!(r#"{XML}<w:styles xmlns:w="{WORD}">{STYLES}</w:styles>"#),
        ),
    ];
    Ok((zip_file::write(&files)?, writer.report))
}

struct Writer {
    body: String,
    controls: u32,
    report: ConversionReport,
}

/// The run for a text; Word has elements for tabs and ends of lines.
fn run(text: &str) -> String {
    let mut out = String::from(r#"<w:r><w:t xml:space="preserve">"#);
    for (n, line) in text.replace("\r\n", "\n").split(['\n', '\r']).enumerate() {
        if n > 0 {
            out.push_str(r#"</w:t><w:br/><w:t xml:space="preserve">"#);
        }
        for (n, part) in line.split('\t').enumerate() {
            if n > 0 {
                out.push_str(r#"</w:t><w:tab/><w:t xml:space="preserve">"#);
            }
            out.push_str(&escape(part));
        }
    }
    out + "</w:t></w:r>"
}

fn paragraph(style: &str, runs: &str) -> String {
    let style = if style.is_empty() {
        String::new()
    } else {
        format!(r#"<w:pPr><w:pStyle w:val="{style}"/></w:pPr>"#)
    };
    format!("<w:p>{style}{runs}</w:p>")
}

impl Writer {
    /// `text` without the characters that no XML document can have.
    fn clean(&mut self, text: &str) -> String {
        let is_allowed = |c: &char| {
            matches!(c, '\t' | '\n' | '\r') || (*c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}'))
        };
        let clean: String = text.chars().filter(is_allowed).collect();
        if clean != text {
            self.report
                .add_unsupported("control characters of a text are not in the Word document");
        }
        clean
    }

    fn properties(&mut self, name: &str, tag: &str) -> String {
        self.controls += 1;
        format!(
            r#"<w:alias w:val="{}"/><w:tag w:val="{OWN}{tag}"/><w:id w:val="{}"/>"#,
            escape(name),
            self.controls
        )
    }

    /// `label` and a control with `value` behind it.
    fn value(&mut self, label: &str, tag: &str, value: &str) -> String {
        let value = self.clean(value);
        let properties = self.properties(label, tag);
        let label = if label.is_empty() {
            String::new()
        } else {
            run(&format!("{label}: "))
        };
        format!(
            r#"{label}<w:sdt><w:sdtPr>{properties}<w:text w:multiLine="1"/></w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt>"#,
            run(&value)
        )
    }

    /// A control around `paragraphs`.
    fn block(&mut self, name: &str, tag: &str, paragraphs: &[String]) {
        let name = self.clean(name);
        let properties = self.properties(&name, tag);
        self.body.push_str(&format!(
            "<w:sdt><w:sdtPr>{properties}</w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt>",
            paragraphs.concat()
        ));
    }

    fn document(&mut self, doc: &MsWordLegalDocument) {
        if !doc.metadata.title.is_empty() {
            let title = self.clean(&doc.metadata.title);
            self.body.push_str(&paragraph("Title", &run(&title)));
        }
        for section in &doc.sections {
            let runs = [
                self.value("", "number", &section.number),
                run(" "),
                self.value("", "title", &section.title),
            ];
            let mut id = section.id.as_str();
            if id.chars().count() > MAX_NAME || id.trim() != id || id.contains(['\n', '\r', '\t']) {
                self.report
                    .add_unsupported(format!("Word cannot have the id of a section: {id}"));
                id = "";
            }
            self.block(id, "section", &[paragraph("Heading1", &runs.concat())]);
            let content = self.clean(&section.content);
            for line in content.lines() {
                self.body.push_str(&paragraph("", &run(line)));
            }
            for clause in section.clauses.iter().flatten() {
                self.clause(clause);
            }
        }
        if let Some(library) = &doc.clause_library {
            let heading = paragraph("Heading1", &run("Clause library"));
            self.block("Clause library", "library", &[heading]);
            for clause in library {
                self.clause(clause);
            }
        }
        for field in doc.fields.iter().flatten() {
            self.field(field);
        }
    }

    fn clause(&mut self, clause: &MsWordClause) {
        let title = self.value("", "title", &clause.title);
        let mut about = vec![
            self.value("Id", "id", &clause.id),
            self.value("Type", "type", &clause.clause_type),
            self.value("Required", "required", yes_or_no(clause.required)),
        ];
        if let Some(risk) = &clause.risk_level {
            about.push(self.value("Risk", "risk", risk));
        }
        let text = self.value("", "text", &clause.text);
        let mut paragraphs = vec![paragraph("Heading2", &title), paragraph("", &text)];
        if let Some(condition) = &clause.condition {
            let condition = self.value("Condition", "condition", condition);
            paragraphs.push(paragraph("", &condition));
        }
        paragraphs.push(paragraph("", &about.join(&run("; "))));
        self.block("Clause", "clause", &paragraphs);
    }

    fn field(&mut self, field: &MsWordField) {
        let mut runs = vec![
            self.value("Field", "name", &field.name),
            self.value("Type", "type", &field.field_type),
            self.value("Required", "required", yes_or_no(field.required)),
        ];
        if let Some(value) = &field.default_value {
            runs.push(self.value("Value", "value", value));
        }
        if let Some(description) = &field.description {
            runs.push(self.value("Description", "description", description));
        }
        self.block("Field", "field", &[paragraph("", &runs.join(&run("; ")))]);
    }

    /// The document information that every program knows.
    fn core(&mut self, metadata: &MsWordMetadata) -> String {
        let mut out = format!(
            r#"{XML}<cp:coreProperties xmlns:cp="{PACKAGE}/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#
        );
        for (name, value) in [
            ("dc:title", &metadata.title),
            ("dc:creator", &metadata.author),
            ("cp:version", &metadata.version),
        ] {
            if !value.is_empty() {
                let value = self.clean(value);
                out.push_str(&format!("<{name}>{}</{name}>", escape(&value)));
            }
        }
        for (name, date) in [
            ("created", &metadata.created),
            ("modified", &metadata.modified),
        ] {
            if date.is_empty() {
                continue;
            }
            if crate::pdf_file::text::date_from_iso(date).is_none() {
                self.report.add_unsupported(format!(
                    "the time when the document was {name} is no date: '{date}'"
                ));
                continue;
            }
            out.push_str(&format!(
                r#"<dcterms:{name} xsi:type="dcterms:W3CDTF">{}</dcterms:{name}>"#,
                escape(date.trim())
            ));
        }
        out + "</cp:coreProperties>"
    }

    fn custom(&mut self, metadata: &MsWordMetadata) -> String {
        let mut out = format!(
            r#"{XML}<Properties xmlns="{OFFICE}/custom-properties" xmlns:vt="{OFFICE}/docPropsVTypes">"#
        );
        let jurisdiction = metadata.jurisdiction.as_deref().unwrap_or_default();
        let properties = [
            ("Document Type", metadata.document_type.as_str()),
            ("Jurisdiction", jurisdiction),
        ];
        let known = properties
            .into_iter()
            .filter(|(_, value)| !value.is_empty());
        for (n, (name, value)) in known.enumerate() {
            let value = self.clean(value);
            out.push_str(&format!(
                r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="{}" name="{name}"><vt:lpwstr>{}</vt:lpwstr></property>"#,
                n + 2,
                escape(&value)
            ));
        }
        out + "</Properties>"
    }
}

fn yes_or_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
