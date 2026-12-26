//! Clauses of Word documents.
//!
//! * [`MsWordLegalImporter::import_docx`] and
//!   [`MsWordLegalImporter::read_docx`] read `.docx` files: the content
//!   controls with their custom XML, the headings and the properties of the
//!   document.
//! * [`MsWordLegalExporter::export_docx`] and
//!   [`MsWordLegalExporter::write_docx`] write them. Every value of a clause
//!   is in a content control that people can see and change in Word, and what
//!   they change is what is read again.
//! * [`FormatImporter`] and [`FormatExporter`], which work on text, read and
//!   write [`MsWordLegalDocument`] as JSON. This is a format of this crate.
//!   The importer also reads the XML form of a Word document that is one
//!   text ("Word XML document").
//!
//! In the document of another program, a content control around whole
//! paragraphs is a clause: its tag is the id, and its title or tag tells the
//! type where it has the name of one (`Termination clause`). A control inside
//! of a paragraph is a field. Text without controls is not converted, and the
//! report names it. Comments and footnotes are not read, which the report says;
//! headers and footers are not read either.
//!
//! Tracked changes are read as if they were accepted, and hidden text is left
//! out; the report says so.
//!
//! The exporters write the condition `TRUE` for a statute without conditions
//! whose text sounds like one (`... if the tenant pays`), because the importer
//! takes the conditions of a clause without any from its text.
//!
//! `.docx` files need the cargo feature `office`, which is on by default.

mod read;
mod write;

use crate::condition_expr::{self, Level, excerpt};
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    loss, prose,
};
use chrono::SecondsFormat;
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Microsoft Word legal document structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsWordLegalDocument {
    /// Document metadata
    pub metadata: MsWordMetadata,
    /// Document sections
    pub sections: Vec<MsWordSection>,
    /// Clause library references
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clause_library: Option<Vec<MsWordClause>>,
    /// Field definitions
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<MsWordField>>,
}

/// MS Word document metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsWordMetadata {
    /// Document title
    pub title: String,
    /// Document type (Agreement, Policy, Notice, etc.)
    pub document_type: String,
    /// Version
    pub version: String,
    /// Author
    pub author: String,
    /// Creation date (ISO 8601)
    pub created: String,
    /// Last modified date (ISO 8601)
    pub modified: String,
    /// Jurisdiction
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
}

/// MS Word document section
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsWordSection {
    /// Section ID
    pub id: String,
    /// Section title
    pub title: String,
    /// Section number
    pub number: String,
    /// Section content/text
    pub content: String,
    /// Clauses in this section
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clauses: Option<Vec<MsWordClause>>,
}

/// MS Word clause
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsWordClause {
    /// Clause ID
    pub id: String,
    /// Clause type (Indemnity, Warranty, Termination, etc.)
    pub clause_type: String,
    /// Clause title
    pub title: String,
    /// Clause text
    pub text: String,
    /// Optional/Required
    pub required: bool,
    /// Conditional logic
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// Risk level (Low, Medium, High)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
}

/// MS Word field definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsWordField {
    /// Field name
    pub name: String,
    /// Field type (Text, Date, Number, Boolean)
    pub field_type: String,
    /// Default value
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
    /// Required field
    pub required: bool,
    /// Description/help text
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// MS Word Legal importer
pub struct MsWordLegalImporter;

impl MsWordLegalImporter {
    /// Creates a new MS Word Legal importer
    pub fn new() -> Self {
        Self
    }

    fn parse_msword_legal(
        &self,
        source: &str,
    ) -> InteropResult<(MsWordLegalDocument, ConversionReport)> {
        if source.as_bytes().starts_with(crate::zip_file::SIGNATURE) {
            return Err(InteropError::ParseError(
                "this is a .docx file, not text: use MsWordLegalImporter::import_docx".to_string(),
            ));
        }
        if is_flat_document(source) {
            return read::flat_document(source);
        }
        let doc = serde_json::from_str(source).map_err(|e| {
            InteropError::ParseError(format!("Failed to parse MS Word legal JSON: {}", e))
        })?;
        let report = ConversionReport::new(LegalFormat::MsWordLegal, LegalFormat::Legalis);
        Ok((doc, report))
    }

    fn convert_clause_to_statute(
        &self,
        clause: &MsWordClause,
        report: &mut ConversionReport,
    ) -> Statute {
        let text = if clause.text.is_empty() {
            &clause.title
        } else {
            &clause.text
        };
        let effect_type = effect_type(&clause.clause_type).unwrap_or_else(|| {
            report.add_warning(format!(
                "clause '{}' has the unknown type '{}'; its text tells the effect",
                clause.id, clause.clause_type
            ));
            prose::modality(text, &format!("clause '{}'", clause.id), report)
        });

        let mut effect = Effect::new(effect_type, text);
        let mut set = |name: &str, value: &str| {
            effect.parameters.insert(name.into(), value.into());
        };
        set("clause_text", &clause.text);
        set("clause_type", &clause.clause_type);
        set("required", &clause.required.to_string());
        if let Some(risk_level) = &clause.risk_level {
            set("risk_level", risk_level);
        }

        let mut statute = Statute::new(&clause.id, &clause.title, effect);
        statute.preconditions = match &clause.condition {
            Some(condition) => {
                let mut open: Vec<Condition> =
                    prose::expression(condition, report).into_iter().collect();
                // What has to hold together is one condition after another.
                let mut conditions = Vec::new();
                while let Some(condition) = open.pop() {
                    match condition {
                        Condition::And(a, b) => open.extend([*b, *a]),
                        other => conditions.push(other),
                    }
                }
                conditions
            }
            None => prose::conditions(&clause.text, report),
        };
        statute
    }

    /// The statutes of a document: one for each clause, first those of the
    /// library. The jurisdiction of the document is theirs.
    ///
    /// The report names the text outside of clauses and says how many fields
    /// there are.
    pub fn import_document(&self, doc: &MsWordLegalDocument) -> (Vec<Statute>, ConversionReport) {
        let mut report = ConversionReport::new(LegalFormat::MsWordLegal, LegalFormat::Legalis);
        let library = doc.clause_library.iter().flatten();
        let sections = doc.sections.iter().flat_map(|s| s.clauses.iter().flatten());
        let mut statutes = Vec::new();
        for clause in library.chain(sections) {
            let mut statute = self.convert_clause_to_statute(clause, &mut report);
            statute.jurisdiction.clone_from(&doc.metadata.jurisdiction);
            statutes.push(statute);
        }
        for section in doc.sections.iter().filter(|s| !s.content.trim().is_empty()) {
            report.add_unsupported(format!(
                "text of section '{}' outside of clauses not converted: {}",
                section.id,
                excerpt(&section.content)
            ));
        }
        let fields = doc.fields.iter().flatten().count();
        if fields > 0 {
            report.add_warning(format!(
                "{fields} fields of the document are not part of the statutes"
            ));
        }
        report.statutes_converted = statutes.len();

        if statutes.is_empty() {
            report.add_warning("No clauses found in MS Word legal document".to_string());
        }
        (statutes, report)
    }

    /// Reads the clauses of a `.docx` file as statutes; see the
    /// [module](self) for what a clause is.
    ///
    /// # Errors
    ///
    /// As [`Self::read_docx`].
    pub fn import_docx(&self, file: &[u8]) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (doc, notes) = self.read_docx(file)?;
        self.import_with(&doc, notes)
    }

    fn import_with(
        &self,
        doc: &MsWordLegalDocument,
        notes: ConversionReport,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (statutes, mut report) = self.import_document(doc);
        loss::add_notes(&mut report, notes);
        for statute in &statutes {
            for condition in &statute.preconditions {
                condition.check_nesting().map_err(|e| {
                    InteropError::ParseError(format!("statute '{}': {e}", statute.id))
                })?;
            }
        }
        Ok((statutes, report))
    }

    /// Reads a `.docx` file. What the file does not say is empty. Deleted
    /// text, hidden text and the prompts of empty controls are left out.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] for a file that is no Word document or is
    /// damaged, and [`InteropError::UnsupportedFeature`] for a `.doc` file,
    /// one with a password, and without the cargo feature `office`.
    pub fn read_docx(&self, file: &[u8]) -> InteropResult<(MsWordLegalDocument, ConversionReport)> {
        read::document(file)
    }
}

/// Whether `source` is a Word document as one XML text.
fn is_flat_document(source: &str) -> bool {
    source
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<')
        && source.contains("http://schemas.microsoft.com/office/2006/xmlPackage")
}

const TYPES: [(&str, EffectType); 13] = [
    ("Grant", EffectType::Grant),
    ("Indemnity", EffectType::Grant),
    ("Warranty", EffectType::Grant),
    ("Obligation", EffectType::Obligation),
    ("Covenant", EffectType::Obligation),
    ("Prohibition", EffectType::Prohibition),
    ("Limitation", EffectType::Prohibition),
    ("Restriction", EffectType::Prohibition),
    ("Termination", EffectType::Revoke),
    ("MonetaryTransfer", EffectType::MonetaryTransfer),
    ("Payment", EffectType::MonetaryTransfer),
    ("StatusChange", EffectType::StatusChange),
    ("Custom", EffectType::Custom),
];

/// The effect of a clause with this type.
fn effect_type(clause_type: &str) -> Option<EffectType> {
    let mut types = TYPES.iter();
    let found = types.find(|(name, _)| *name == clause_type)?;
    Some(found.1.clone())
}

/// The type that a name like `termination_clause` has in it, if there is only
/// one.
fn known_type(name: &str) -> Option<&'static str> {
    let words = name.split(|c: char| !c.is_alphanumeric());
    let mut found = words.filter_map(|word| {
        let mut types = TYPES.iter().filter(|(name, _)| *name != "Custom");
        let found = types.find(|(name, _)| name.eq_ignore_ascii_case(word));
        found.map(|(name, _)| *name)
    });
    let first = found.next()?;
    found.all(|other| other == first).then_some(first)
}

impl MsWordMetadata {
    /// Says nothing about a document.
    pub fn empty() -> Self {
        Self {
            title: String::new(),
            document_type: String::new(),
            version: String::new(),
            author: String::new(),
            created: String::new(),
            modified: String::new(),
            jurisdiction: None,
        }
    }

    /// For a document that is made now. Nothing else is known about it.
    pub fn new(title: impl Into<String>, clock: &dyn Clock) -> Self {
        let now = clock.now().to_rfc3339_opts(SecondsFormat::Secs, true);
        Self {
            title: title.into(),
            created: now.clone(),
            modified: now,
            ..Self::empty()
        }
    }
}

impl Default for MsWordLegalImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for MsWordLegalImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::MsWordLegal
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (doc, notes) = self.parse_msword_legal(source)?;
        self.import_with(&doc, notes)
    }

    fn validate(&self, source: &str) -> bool {
        if is_flat_document(source) {
            return source.contains("wordprocessingml");
        }
        // Try to parse as JSON and check for MS Word legal specific fields
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source)
            && let Some(obj) = value.as_object()
        {
            return obj.contains_key("metadata")
                && obj.contains_key("sections")
                && obj
                    .get("metadata")
                    .and_then(|m| m.get("document_type"))
                    .is_some();
        }
        false
    }
}

/// MS Word Legal exporter
pub struct MsWordLegalExporter;

impl MsWordLegalExporter {
    /// Creates a new MS Word Legal exporter
    pub fn new() -> Self {
        Self
    }

    fn convert_statute_to_clause(&self, statute: &Statute) -> InteropResult<MsWordClause> {
        let effect = &statute.effect;
        let parameter = |name: &str| effect.parameters.get(name).cloned();
        let clause_type = match effect.effect_type {
            EffectType::Grant => "Grant",
            EffectType::Obligation => "Obligation",
            EffectType::Prohibition => "Prohibition",
            EffectType::Revoke => "Termination",
            EffectType::MonetaryTransfer => "MonetaryTransfer",
            EffectType::StatusChange => "StatusChange",
            EffectType::Custom => "Custom",
        };
        // The word that the source used, while it still says the same.
        let own = parameter("clause_type")
            .filter(|own| effect_type(own).as_ref() == Some(&effect.effect_type));

        let mut conditions = Vec::new();
        for condition in &statute.preconditions {
            conditions.push(condition_expr::write_operand(condition, Level::And)?.text);
        }
        // Without this, a text that sounds like a condition would be one.
        let mut notes = ConversionReport::default();
        if conditions.is_empty() && !prose::conditions(&effect.description, &mut notes).is_empty() {
            conditions.push("TRUE".to_string());
        }

        Ok(MsWordClause {
            id: statute.id.clone(),
            clause_type: own.unwrap_or_else(|| clause_type.to_string()),
            title: statute.title.clone(),
            text: effect.description.clone(),
            required: parameter("required")
                .and_then(|s| s.parse::<bool>().ok())
                .unwrap_or(true),
            condition: Some(conditions.join(" AND ")).filter(|c| !c.is_empty()),
            risk_level: parameter("risk_level"),
        })
    }

    /// The document for `statutes`: one section with a clause for each.
    ///
    /// The jurisdiction that all statutes have is that of the document, in
    /// the place of what `metadata` says.
    ///
    /// # Errors
    ///
    /// [`InteropError::ConversionError`] for a condition that is nested too
    /// deeply.
    pub fn document(
        &self,
        statutes: &[Statute],
        metadata: MsWordMetadata,
    ) -> InteropResult<MsWordLegalDocument> {
        let clauses = statutes
            .iter()
            .map(|s| self.convert_statute_to_clause(s))
            .collect::<InteropResult<_>>()?;
        let jurisdiction = common_jurisdiction(statutes)
            .map(str::to_string)
            .or(metadata.jurisdiction);
        Ok(MsWordLegalDocument {
            metadata: MsWordMetadata {
                jurisdiction,
                ..metadata
            },
            sections: vec![MsWordSection {
                id: "section-1".to_string(),
                title: String::new(),
                number: "1".to_string(),
                content: String::new(),
                clauses: Some(clauses),
            }],
            clause_library: None,
            fields: None,
        })
    }

    /// Writes a `.docx` file with a clause for each statute. The report names
    /// what of the statutes is not in it.
    ///
    /// # Errors
    ///
    /// As [`Self::write_docx`].
    pub fn export_docx(
        &self,
        statutes: &[Statute],
        metadata: &MsWordMetadata,
    ) -> InteropResult<(Vec<u8>, ConversionReport)> {
        let (file, notes) = self.write_docx(&self.document(statutes, metadata.clone())?)?;
        // The file says what the text form says.
        let (_, mut report) = loss::with_report(statutes, LegalFormat::MsWordLegal, |s| {
            self.json(s, metadata)
        })?;
        loss::add_notes(&mut report, notes);
        Ok((file, report))
    }

    /// Writes a `.docx` file. The same document is the same bytes.
    ///
    /// # Errors
    ///
    /// [`InteropError::UnsupportedFeature`] without the cargo feature
    /// `office`.
    pub fn write_docx(
        &self,
        doc: &MsWordLegalDocument,
    ) -> InteropResult<(Vec<u8>, ConversionReport)> {
        write::file(doc)
    }

    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        self.json(
            statutes,
            &MsWordMetadata::new("Legal Document", &SystemClock),
        )
    }

    fn json(
        &self,
        statutes: &[Statute],
        metadata: &MsWordMetadata,
    ) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::MsWordLegal);
        for statute in statutes {
            loss::text_conditions(statute, &mut report)?;
        }
        if common_jurisdiction(statutes).is_none()
            && statutes.iter().any(|s| s.jurisdiction.is_some())
        {
            report.add_unsupported(
                "the statutes have several jurisdictions; a Word document has one",
            );
        }
        let doc = self.document(statutes, metadata.clone())?;
        let json = serde_json::to_string_pretty(&doc).map_err(|e| {
            InteropError::SerializationError(format!("JSON serialization failed: {}", e))
        })?;

        report.statutes_converted = statutes.len();

        Ok((json, report))
    }
}

/// The jurisdiction that every one of `statutes` has.
fn common_jurisdiction(statutes: &[Statute]) -> Option<&str> {
    let first = statutes.first()?.jurisdiction.as_deref()?;
    let mut all = statutes.iter();
    all.all(|s| s.jurisdiction.as_deref() == Some(first))
        .then_some(first)
}

impl Default for MsWordLegalExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for MsWordLegalExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::MsWordLegal
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        loss::with_report(statutes, self.format(), |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        loss::unrepresented(statute, self.format(), |s| self.render(s))
    }
}

#[cfg(all(test, feature = "office"))]
mod file_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType, Statute};

    #[test]
    fn test_msword_legal_validate() {
        let importer = MsWordLegalImporter::new();

        let valid_json = r#"{
            "metadata": {
                "title": "Test Agreement",
                "document_type": "Agreement",
                "version": "1.0",
                "author": "Test",
                "created": "2024-01-01T00:00:00Z",
                "modified": "2024-01-01T00:00:00Z"
            },
            "sections": []
        }"#;

        assert!(importer.validate(valid_json));

        let invalid_json = r#"{"random": "data"}"#;
        assert!(!importer.validate(invalid_json));
    }

    #[test]
    fn test_msword_legal_import() {
        let importer = MsWordLegalImporter::new();

        let json = r#"{
            "metadata": {
                "title": "Employment Agreement",
                "document_type": "Agreement",
                "version": "1.0",
                "author": "HR Dept",
                "created": "2024-01-01T00:00:00Z",
                "modified": "2024-01-01T00:00:00Z"
            },
            "sections": [
                {
                    "id": "sec-1",
                    "title": "Terms",
                    "number": "1",
                    "content": "Employment terms",
                    "clauses": [
                        {
                            "id": "clause-1",
                            "clause_type": "Obligation",
                            "title": "Non-Compete",
                            "text": "Employee agrees not to compete",
                            "required": true
                        }
                    ]
                }
            ]
        }"#;

        let (statutes, report) = importer.import(json).unwrap();
        assert_eq!(statutes.len(), 1);
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].id, "clause-1");
    }

    #[test]
    fn test_msword_legal_export() {
        let exporter = MsWordLegalExporter::new();

        let statute = Statute::new(
            "clause-1",
            "Confidentiality",
            Effect::new(EffectType::Obligation, "Keep information confidential"),
        );

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("Legal Document"));
        assert!(output.contains("Confidentiality"));
    }

    #[test]
    fn test_msword_legal_roundtrip() {
        let importer = MsWordLegalImporter::new();
        let exporter = MsWordLegalExporter::new();

        let original_json = r#"{
            "metadata": {
                "title": "Test Agreement",
                "document_type": "Agreement",
                "version": "1.0",
                "author": "Test",
                "created": "2024-01-01T00:00:00Z",
                "modified": "2024-01-01T00:00:00Z"
            },
            "sections": [],
            "clause_library": [
                {
                    "id": "warranty-1",
                    "clause_type": "Warranty",
                    "title": "Product Warranty",
                    "text": "Warranty terms",
                    "required": true
                }
            ]
        }"#;

        let (statutes, _) = importer.import(original_json).unwrap();
        let (output, _) = exporter.export(&statutes).unwrap();

        // Verify the exported JSON is valid
        let doc: MsWordLegalDocument = serde_json::from_str(&output).unwrap();
        assert_eq!(doc.sections.len(), 1);
    }
}
