//! Annotations and form fields of PDF documents.
//!
//! * [`PdfLegalImporter::import_pdf`] and [`PdfLegalImporter::read_pdf`]
//!   read PDF files (ISO 32000-1): the annotations of the pages, the fields
//!   of the form and the document information.
//! * [`PdfLegalExporter::export_pdf`] and [`PdfLegalExporter::write_pdf`]
//!   write PDF files, and [`PdfLegalExporter::annotate_pdf`] adds
//!   annotations to a file as an incremental update.
//! * [`FormatImporter`] and [`FormatExporter`], which work on text, read and
//!   write [`PdfLegalDocument`] as JSON. This is a format of this crate.
//!
//! A statute becomes an annotation with the title of the statute, then a
//! line `Effect:` and the lines `Condition:`, where there is something to
//! say. A statute that was read from a form field becomes one again.
//!
//! Not read: the text of the pages, encrypted files, and whether a signature
//! is valid. Not written: characters outside of Latin-1 on the page itself;
//! they are in the annotation, which viewers show in a font of their own.

mod read;
mod write;

use crate::condition_expr;
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    pdf_file, prose,
};
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// PDF legal document structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfLegalDocument {
    /// Document metadata
    pub metadata: PdfMetadata,
    /// Annotations (comments, highlights, stamps)
    pub annotations: Vec<PdfAnnotation>,
    /// Form fields (signature, text, checkbox)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form_fields: Option<Vec<PdfFormField>>,
    /// Document properties
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<PdfProperties>,
}

/// PDF document metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfMetadata {
    /// Document title
    pub title: String,
    /// Author
    pub author: String,
    /// Subject
    pub subject: String,
    /// Keywords
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    /// Creation date (ISO 8601)
    pub created: String,
    /// Modified date (ISO 8601)
    pub modified: String,
}

/// PDF annotation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfAnnotation {
    /// Annotation ID
    pub id: String,
    /// Annotation type (Text, Highlight, Stamp, FreeText)
    pub annotation_type: String,
    /// Page number (1-based); 0 when it is on no page
    pub page: i32,
    /// Author of annotation
    pub author: String,
    /// Annotation content/text
    pub content: String,
    /// Creation date (ISO 8601)
    pub created: String,
    /// Annotation subject/category
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Legal significance (Clause, Obligation, Condition, etc.)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legal_category: Option<String>,
}

/// PDF form field
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfFormField {
    /// Field name
    pub name: String,
    /// Field type (Signature, Text, CheckBox, RadioButton)
    pub field_type: String,
    /// Field value
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Required field
    pub required: bool,
    /// Page number (1-based); 0 when it is on no page
    pub page: i32,
    /// Field description
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// PDF document properties
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfProperties {
    /// Document is certified
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certified: Option<bool>,
    /// Requires signature
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires_signature: Option<bool>,
    /// Legal status (Draft, Final, Executed)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legal_status: Option<String>,
}

/// PDF Legal importer
pub struct PdfLegalImporter;

impl PdfLegalImporter {
    /// Creates a new PDF Legal importer
    pub fn new() -> Self {
        Self
    }

    fn parse_pdf_legal(&self, source: &str) -> InteropResult<PdfLegalDocument> {
        if source.trim_start().starts_with(pdf_file::HEADER) {
            return Err(InteropError::ParseError(
                "this is a PDF file, not text: use PdfLegalImporter::import_pdf".to_string(),
            ));
        }
        serde_json::from_str(source)
            .map_err(|e| InteropError::ParseError(format!("Failed to parse PDF legal JSON: {}", e)))
    }

    fn convert_annotation_to_statute(
        &self,
        annotation: &PdfAnnotation,
        report: &mut ConversionReport,
    ) -> Statute {
        let effect_type = effect_type(annotation.legal_category.as_deref());
        let text = Text::read(&annotation.content, report);
        let mut effect = Effect::new(effect_type, &text.effect);
        let mut set = |name: &str, value: &str| {
            effect.parameters.insert(name.into(), value.into());
        };
        set("annotation_type", &annotation.annotation_type);
        if annotation.page > 0 {
            set("page", &annotation.page.to_string());
        }
        let known = [
            ("author", &annotation.author),
            ("created", &annotation.created),
        ];
        for (name, value) in known.into_iter().filter(|(_, v)| !v.is_empty()) {
            set(name, value);
        }
        if let Some(subject) = &annotation.subject {
            set("subject", subject);
        }
        if let Some(category) = &annotation.legal_category {
            set("legal_category", category);
        }
        let mut statute = Statute::new(&annotation.id, &text.title, effect);
        statute.preconditions = text.conditions;
        statute
    }

    fn convert_form_field_to_statute(&self, field: &PdfFormField) -> Statute {
        let effect_type = match field.field_type.as_str() {
            "Signature" => EffectType::Obligation,
            "CheckBox" if field.required => EffectType::Obligation,
            _ => EffectType::Custom,
        };

        let title = field
            .description
            .clone()
            .unwrap_or_else(|| field.name.clone());
        let mut effect = Effect::new(effect_type, &title);
        let mut set = |name: &str, value: &str| {
            effect.parameters.insert(name.into(), value.into());
        };
        set(FIELD_TYPE, &field.field_type);
        set(FIELD_NAME, &field.name);
        set("required", &field.required.to_string());
        if field.page > 0 {
            set("page", &field.page.to_string());
        }
        if let Some(value) = &field.value {
            set("value", value);
        }

        Statute::new(&field.name, &title, effect)
    }

    /// The statutes of a document: one for each annotation and form field.
    pub fn import_document(&self, doc: &PdfLegalDocument) -> (Vec<Statute>, ConversionReport) {
        let mut report = ConversionReport::new(LegalFormat::PdfLegal, LegalFormat::Legalis);
        let annotations = doc.annotations.iter();
        let mut statutes: Vec<Statute> = annotations
            .map(|a| self.convert_annotation_to_statute(a, &mut report))
            .collect();
        let fields = doc.form_fields.iter().flatten();
        statutes.extend(fields.map(|f| self.convert_form_field_to_statute(f)));
        report.statutes_converted = statutes.len();
        if statutes.is_empty() {
            report.add_warning(
                "No annotations or form fields found in PDF legal document".to_string(),
            );
        }
        (statutes, report)
    }

    /// Reads the annotations and form fields of a PDF file as statutes.
    ///
    /// The report names what was left out: replies to annotations,
    /// annotations without a text, and signatures, which are not checked.
    ///
    /// # Errors
    ///
    /// As [`Self::read_pdf`].
    pub fn import_pdf(&self, file: &[u8]) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (doc, notes) = self.read_pdf(file)?;
        let (statutes, mut report) = self.import_document(&doc);
        crate::loss::add_notes(&mut report, notes);
        for statute in &statutes {
            for condition in &statute.preconditions {
                condition.check_nesting().map_err(|e| {
                    InteropError::ParseError(format!("statute '{}': {e}", statute.id))
                })?;
            }
        }
        Ok((statutes, report))
    }

    /// Reads the annotations, the form fields and the document information
    /// of a PDF file. What the file does not say is empty.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] for a file that is no PDF file or is
    /// damaged beyond repair, and [`InteropError::UnsupportedFeature`] for an
    /// encrypted one.
    pub fn read_pdf(&self, file: &[u8]) -> InteropResult<(PdfLegalDocument, ConversionReport)> {
        read::document(file)
    }
}

/// The parameters of an effect that come from a form field.
const FIELD_TYPE: &str = "field_type";
const FIELD_NAME: &str = "field_name";

/// The effect of an annotation with this category.
fn effect_type(category: Option<&str>) -> EffectType {
    match category.unwrap_or_default() {
        "Clause" | "Grant" => EffectType::Grant,
        "Obligation" | "Requirement" => EffectType::Obligation,
        "Prohibition" | "Restriction" => EffectType::Prohibition,
        "Termination" => EffectType::Revoke,
        "MonetaryTransfer" => EffectType::MonetaryTransfer,
        "StatusChange" => EffectType::StatusChange,
        _ => EffectType::Custom,
    }
}

const EFFECT: &str = "Effect: ";
const CONDITION: &str = "Condition: ";

/// Whether `line` has a mark, after as many spaces as it may be.
fn is_marked(line: &str) -> bool {
    let line = line.trim_start_matches(' ');
    line.starts_with(EFFECT) || line.starts_with(CONDITION)
}

/// What the text of an annotation says.
struct Text {
    title: String,
    effect: String,
    conditions: Vec<Condition>,
}

impl Text {
    /// Reads `title`, `Effect: ...`, `Condition: ...`. A text without these
    /// marks is title and effect in one, and its conditions are those that
    /// the sentences state.
    fn read(content: &str, report: &mut ConversionReport) -> Self {
        let mut title = Vec::new();
        let mut effect: Option<Vec<&str>> = None;
        let mut conditions: Vec<String> = Vec::new();
        for line in content.lines() {
            if let Some(condition) = line.strip_prefix(CONDITION) {
                conditions.push(condition.to_string());
                continue;
            }
            // The space before a mark that is none.
            let text = line.strip_prefix(' ').filter(|l| is_marked(l));
            let text = text.unwrap_or(line);
            if let Some(condition) = conditions.last_mut() {
                condition.push(' ');
                condition.push_str(text);
            } else if let Some(effect) = &mut effect {
                effect.push(text);
            } else if let Some(line) = line.strip_prefix(EFFECT) {
                effect = Some(vec![line]);
            } else {
                title.push(text);
            }
        }
        if effect.is_none() && conditions.is_empty() {
            return Self {
                title: content.to_string(),
                effect: content.to_string(),
                conditions: prose::conditions(content, report),
            };
        }
        let title = title.join("\n");
        Self {
            effect: effect.map_or_else(|| title.clone(), |lines| lines.join("\n")),
            conditions: conditions
                .iter()
                .filter_map(|c| prose::expression(c, report))
                .collect(),
            title,
        }
    }

    /// The text for `statute`; [`Self::read`] reads it again. The title is
    /// enough where it says everything.
    fn write(statute: &Statute) -> InteropResult<String> {
        // No line of another text is taken for a mark.
        let plain = |text: &str| {
            let lines = text.lines().map(|line| {
                let space = if is_marked(line) { " " } else { "" };
                format!("{space}{line}")
            });
            lines.collect::<Vec<_>>().join("\n")
        };
        let mut text = plain(&statute.title);
        let mut notes = ConversionReport::default();
        let alone = Self::read(&statute.title, &mut notes);
        if alone.title == statute.title
            && alone.effect == statute.effect.description
            && alone.conditions == statute.preconditions
        {
            return Ok(statute.title.clone());
        }
        if statute.effect.description != statute.title || statute.preconditions.is_empty() {
            text.push_str(&format!("\n{EFFECT}{}", plain(&statute.effect.description)));
        }
        for condition in &statute.preconditions {
            let condition = condition_expr::write(condition)?.text;
            text.push_str(&format!("\n{CONDITION}{condition}"));
        }
        Ok(text)
    }
}

impl Default for PdfLegalImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for PdfLegalImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::PdfLegal
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let doc = self.parse_pdf_legal(source)?;
        let (statutes, mut report) = self.import_document(&doc);
        if doc.properties.is_some() {
            report.add_warning("the properties of the document are not part of the statutes");
        }
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // Try to parse as JSON and check for PDF legal specific fields
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source)
            && let Some(obj) = value.as_object()
        {
            return obj.contains_key("metadata") && obj.contains_key("annotations");
        }
        false
    }
}

/// PDF Legal exporter
pub struct PdfLegalExporter;

impl PdfLegalExporter {
    /// Creates a new PDF Legal exporter
    pub fn new() -> Self {
        Self
    }

    fn convert_statute_to_annotation(&self, statute: &Statute) -> InteropResult<PdfAnnotation> {
        let effect = &statute.effect;
        let parameter = |name: &str| effect.parameters.get(name).cloned();
        let category = match effect.effect_type {
            EffectType::Grant => Some("Clause"),
            EffectType::Obligation => Some("Obligation"),
            EffectType::Prohibition => Some("Prohibition"),
            EffectType::Revoke => Some("Termination"),
            EffectType::MonetaryTransfer => Some("MonetaryTransfer"),
            EffectType::StatusChange => Some("StatusChange"),
            EffectType::Custom => None,
        };
        // The word that the source used, while it still says the same.
        let own =
            parameter("legal_category").filter(|own| effect_type(Some(own)) == effect.effect_type);

        Ok(PdfAnnotation {
            id: statute.id.clone(),
            annotation_type: parameter("annotation_type").unwrap_or_else(|| "Text".to_string()),
            page: page(statute),
            author: parameter("author").unwrap_or_default(),
            content: Text::write(statute)?,
            created: parameter("created").unwrap_or_default(),
            subject: parameter("subject"),
            legal_category: own.or_else(|| category.map(str::to_string)),
        })
    }

    /// The form field that `statute` was read from.
    fn convert_statute_to_form_field(&self, statute: &Statute) -> Option<PdfFormField> {
        let parameter = |name: &str| statute.effect.parameters.get(name).cloned();
        let name = parameter(FIELD_NAME).filter(|name| !name.is_empty())?;
        Some(PdfFormField {
            field_type: parameter(FIELD_TYPE)?,
            value: parameter("value"),
            required: parameter("required").as_deref() == Some("true"),
            page: page(statute),
            description: Some(statute.title.clone()).filter(|title| *title != name),
            name,
        })
    }

    /// The document for `statutes`: form fields for those that were read
    /// from one, annotations for the others.
    ///
    /// # Errors
    ///
    /// [`InteropError::ConversionError`] for a condition that is nested too
    /// deeply.
    pub fn document(
        &self,
        statutes: &[Statute],
        metadata: PdfMetadata,
    ) -> InteropResult<PdfLegalDocument> {
        let mut annotations = Vec::new();
        let mut fields = Vec::new();
        for statute in statutes {
            match self.convert_statute_to_form_field(statute) {
                Some(field) => fields.push(field),
                None => annotations.push(self.convert_statute_to_annotation(statute)?),
            }
        }
        Ok(PdfLegalDocument {
            metadata,
            annotations,
            form_fields: Some(fields).filter(|f| !f.is_empty()),
            properties: None,
        })
    }

    /// Writes a PDF file with one annotation or form field for each statute.
    /// The report names what of the statutes is not in it.
    ///
    /// # Errors
    ///
    /// As [`Self::write_pdf`].
    pub fn export_pdf(
        &self,
        statutes: &[Statute],
        metadata: &PdfMetadata,
    ) -> InteropResult<(Vec<u8>, ConversionReport)> {
        let (file, notes) = self.write_pdf(&self.document(statutes, metadata.clone())?)?;
        // The file says what the text form says.
        let (_, mut report) =
            crate::loss::with_report(statutes, LegalFormat::PdfLegal, |s| self.json(s, metadata))?;
        crate::loss::add_notes(&mut report, notes);
        Ok((file, report))
    }

    /// Writes a PDF file: the annotations and form fields on their pages,
    /// those without a page after them, each with its text beside it.
    ///
    /// The report names what the file does not have: characters that no
    /// standard font has are in the annotation, but not on the page; a
    /// signature is not made, its field is empty.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] for a page number above 10,000.
    pub fn write_pdf(&self, doc: &PdfLegalDocument) -> InteropResult<(Vec<u8>, ConversionReport)> {
        write::file(doc)
    }

    /// Adds the annotations for `statutes` to a PDF file. The file stays as
    /// it is, up to its last byte, and an incremental update follows.
    /// Annotations without a page are put on the first one.
    ///
    /// Form fields are not added, and the report says so. An update after a
    /// signature is not covered by it; that is in the report as well.
    ///
    /// # Errors
    ///
    /// Those of [`PdfLegalImporter::read_pdf`], and
    /// [`InteropError::ValidationError`] for an annotation on a page that the
    /// file does not have.
    pub fn annotate_pdf(
        &self,
        file: &[u8],
        statutes: &[Statute],
    ) -> InteropResult<(Vec<u8>, ConversionReport)> {
        let metadata = PdfMetadata::empty();
        let doc = self.document(statutes, metadata.clone())?;
        let (file, notes) = write::update(file, &doc)?;
        let (_, mut report) =
            crate::loss::with_report(statutes, LegalFormat::PdfLegal, |s| self.json(s, &metadata))?;
        crate::loss::add_notes(&mut report, notes);
        Ok((file, report))
    }
}

/// The page that the parameters of `statute` name, or 0.
fn page(statute: &Statute) -> i32 {
    let page = statute.effect.parameters.get("page");
    page.and_then(|p| p.parse().ok()).unwrap_or(0).max(0)
}

impl PdfMetadata {
    /// Says nothing about a document.
    pub fn empty() -> Self {
        Self {
            title: String::new(),
            author: String::new(),
            subject: String::new(),
            keywords: None,
            created: String::new(),
            modified: String::new(),
        }
    }

    /// For a document that is made now. Nothing else is known about it.
    pub fn new(title: impl Into<String>, clock: &dyn Clock) -> Self {
        let now = clock.now().to_rfc3339();
        Self {
            title: title.into(),
            created: now.clone(),
            modified: now,
            ..Self::empty()
        }
    }
}

impl Default for PdfLegalExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfLegalExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        self.json(statutes, &PdfMetadata::new("Legal Document", &SystemClock))
    }

    fn json(
        &self,
        statutes: &[Statute],
        metadata: &PdfMetadata,
    ) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::PdfLegal);
        for statute in statutes {
            crate::loss::text_conditions(statute, &mut report)?;
        }
        let doc = self.document(statutes, metadata.clone())?;
        let json = serde_json::to_string_pretty(&doc).map_err(|e| {
            InteropError::SerializationError(format!("JSON serialization failed: {}", e))
        })?;

        report.statutes_converted = statutes.len();

        Ok((json, report))
    }
}

impl FormatExporter for PdfLegalExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::PdfLegal
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        crate::loss::with_report(statutes, self.format(), |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        crate::loss::unrepresented(statute, self.format(), |s| self.render(s))
    }
}

#[cfg(test)]
mod file_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType, Statute};

    #[test]
    fn test_pdf_legal_validate() {
        let importer = PdfLegalImporter::new();

        let valid_json = r#"{
            "metadata": {
                "title": "Test Document",
                "author": "Test Author",
                "subject": "Legal",
                "created": "2024-01-01T00:00:00Z",
                "modified": "2024-01-01T00:00:00Z"
            },
            "annotations": []
        }"#;

        assert!(importer.validate(valid_json));

        let invalid_json = r#"{"random": "data"}"#;
        assert!(!importer.validate(invalid_json));
    }

    #[test]
    fn test_pdf_legal_import() {
        let importer = PdfLegalImporter::new();

        let json = r#"{
            "metadata": {
                "title": "Contract",
                "author": "Legal Team",
                "subject": "Agreement",
                "created": "2024-01-01T00:00:00Z",
                "modified": "2024-01-01T00:00:00Z"
            },
            "annotations": [
                {
                    "id": "annot-1",
                    "annotation_type": "Highlight",
                    "page": 1,
                    "author": "Reviewer",
                    "content": "Payment obligation",
                    "created": "2024-01-01T00:00:00Z",
                    "legal_category": "Obligation"
                }
            ]
        }"#;

        let (statutes, report) = importer.import(json).unwrap();
        assert_eq!(statutes.len(), 1);
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].id, "annot-1");
    }

    #[test]
    fn test_pdf_legal_export() {
        let exporter = PdfLegalExporter::new();

        let statute = Statute::new(
            "obligation-1",
            "Payment obligation",
            Effect::new(EffectType::Obligation, "Pay within 30 days"),
        );

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("Legal Document"));
        assert!(output.contains("Payment obligation"));
    }

    #[test]
    fn test_pdf_legal_roundtrip() {
        let importer = PdfLegalImporter::new();
        let exporter = PdfLegalExporter::new();

        let original_json = r#"{
            "metadata": {
                "title": "Test",
                "author": "Test",
                "subject": "Test",
                "created": "2024-01-01T00:00:00Z",
                "modified": "2024-01-01T00:00:00Z"
            },
            "annotations": [
                {
                    "id": "test-1",
                    "annotation_type": "Text",
                    "page": 1,
                    "author": "Test",
                    "content": "Test clause",
                    "created": "2024-01-01T00:00:00Z",
                    "legal_category": "Clause"
                }
            ]
        }"#;

        let (statutes, _) = importer.import(original_json).unwrap();
        let (output, _) = exporter.export(&statutes).unwrap();

        // Verify the exported JSON is valid
        let doc: PdfLegalDocument = serde_json::from_str(&output).unwrap();
        assert_eq!(doc.annotations.len(), 1);
    }
}
