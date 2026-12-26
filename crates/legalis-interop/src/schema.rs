//! Schema validation and migration for legal document formats.
//!
//! Provides XML Schema (XSD) and JSON Schema validation capabilities,
//! custom schema extension points, schema migration utilities, and
//! schema compatibility checking.
//!
//! The validators and the compatibility checker need the feature `schema`
//! (on by default). Without it they return an error for which
//! [`InteropError::is_unsupported_by_build`] is true.

use crate::{InteropError, InteropResult, LegalFormat};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

mod compat;
#[cfg(feature = "schema")]
mod json;
mod migration;
#[cfg(feature = "schema")]
mod model;
#[cfg(feature = "schema")]
mod xsd;
pub use compat::{Compatibility, SchemaComparison, SchemaCompatibilityChecker};
pub use migration::{MigrationReport, SchemaMigrator};

/// Schema validation result.
#[derive(Debug, Clone)]
pub struct ValidationResult {
    /// Whether the validation passed
    pub valid: bool,
    /// Validation errors
    pub errors: Vec<String>,
    /// Validation warnings
    pub warnings: Vec<String>,
}

impl ValidationResult {
    /// Creates a successful validation result.
    pub fn success() -> Self {
        Self {
            valid: true,
            errors: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Creates a failed validation result with errors.
    pub fn failure(errors: Vec<String>) -> Self {
        Self {
            valid: false,
            errors,
            warnings: Vec::new(),
        }
    }

    /// Adds a warning to the validation result.
    pub fn with_warning(mut self, warning: String) -> Self {
        self.warnings.push(warning);
        self
    }
}

/// Schema type for validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaType {
    /// XML Schema (XSD)
    Xsd,
    /// JSON Schema
    JsonSchema,
    /// Custom schema. For XML: RELAX NG, in the XML or the compact syntax
    Custom,
}

/// Schema definition.
#[derive(Debug, Clone)]
pub struct Schema {
    /// Schema type
    pub schema_type: SchemaType,
    /// Schema content
    pub content: String,
    /// Schema version
    pub version: String,
}

#[cfg(not(feature = "schema"))]
fn without_schema_support() -> InteropError {
    legalis_core::backend::BackendError::unsupported("schema validation (feature `schema`)").into()
}

#[cfg(not(feature = "schema"))]
mod xsd {
    //! In the place of the validators, in a build without them.
    use super::{InteropResult, Schema};

    pub(super) fn validate(
        _: &Schema,
        _: &std::collections::HashMap<String, String>,
        _: &str,
    ) -> InteropResult<Vec<String>> {
        Err(super::without_schema_support())
    }

    pub(super) fn root(xml: &str) -> Result<super::Root, String> {
        let tree = crate::xml_tree::read(xml).map_err(|e| e.to_string())?;
        let mut elements = tree.elements();
        match (elements.next(), elements.next()) {
            (Some(root), None) if tree.raw_text().trim().is_empty() => Ok(super::Root {
                name: root.name.clone(),
                namespace: None,
            }),
            (None, _) => Err("the document has no document element".to_string()),
            _ => Err("content outside of the document element".to_string()),
        }
    }
}
#[cfg(not(feature = "schema"))]
use xsd as json;

/// The document element of an XML document.
pub(crate) struct Root {
    pub(crate) name: String,
    /// Empty when it is in none; `None` when this build does not read them.
    pub(crate) namespace: Option<String>,
}

/// The document element of `xml`, or why it is not well-formed.
pub(crate) fn root(xml: &str) -> Result<Root, String> {
    xsd::root(xml)
}

fn result_of(errors: Vec<String>) -> ValidationResult {
    if errors.is_empty() {
        ValidationResult::success()
    } else {
        ValidationResult::failure(errors)
    }
}

/// XML Schema validator.
///
/// Validates against XML Schema 1.0 or 1.1 ([`SchemaType::Xsd`]) and RELAX NG
/// ([`SchemaType::Custom`]). Nothing is fetched: neither what the schema
/// refers to, which has to be given with [`Self::add_schema_document`], nor
/// what a document names in `xsi:schemaLocation`.
///
/// ```
/// # #[cfg(feature = "schema")] {
/// use legalis_interop::LegalFormat;
/// use legalis_interop::schema::{Schema, SchemaType, XmlSchemaValidator};
///
/// let mut validator = XmlSchemaValidator::new();
/// validator.register_schema(
///     LegalFormat::LKIF,
///     Schema {
///         schema_type: SchemaType::Xsd,
///         content: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///             <xs:element name="year" type="xs:gYear"/></xs:schema>"#.into(),
///         version: "1".into(),
///     },
/// );
/// assert!(validator.validate(LegalFormat::LKIF, "<year>2026</year>")?.valid);
/// let result = validator.validate(LegalFormat::LKIF, "<year>soon</year>")?;
/// assert!(result.errors[0].starts_with("line 1, column 1: /year[1]"));
/// # }
/// # Ok::<(), legalis_interop::InteropError>(())
/// ```
pub struct XmlSchemaValidator {
    schemas: HashMap<LegalFormat, Schema>,
    documents: HashMap<String, String>,
}

impl XmlSchemaValidator {
    /// Creates a new XML schema validator.
    pub fn new() -> Self {
        Self {
            schemas: HashMap::new(),
            documents: HashMap::new(),
        }
    }

    /// Registers a schema for a legal format.
    pub fn register_schema(&mut self, format: LegalFormat, schema: Schema) {
        self.schemas.insert(format, schema);
    }

    /// Gives a schema document that others include or import. `location` is
    /// the `schemaLocation` (`href` in RELAX NG) as it is written there.
    pub fn add_schema_document(&mut self, location: impl Into<String>, content: impl Into<String>) {
        self.documents.insert(location.into(), content.into());
    }

    /// Validates XML against a registered schema. A document that is not
    /// well-formed is not valid. The errors have the line and column.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when no schema is registered for
    /// the format, or it is not a valid schema or refers to a document that
    /// was not given; [`InteropError::UnsupportedFeature`] when a custom
    /// schema is not RELAX NG.
    pub fn validate(&self, format: LegalFormat, xml: &str) -> InteropResult<ValidationResult> {
        let schema = registered(&self.schemas, format)?;
        xsd::validate(schema, &self.documents, xml).map(result_of)
    }
}

fn registered(
    schemas: &HashMap<LegalFormat, Schema>,
    format: LegalFormat,
) -> InteropResult<&Schema> {
    schemas.get(&format).ok_or_else(|| {
        InteropError::ValidationError(format!("No schema registered for format {:?}", format))
    })
}

impl Default for XmlSchemaValidator {
    fn default() -> Self {
        Self::new()
    }
}

/// JSON Schema validator.
///
/// Knows the drafts 4, 6, 7, 2019-09 and 2020-12; a schema without
/// `$schema` is read as 2020-12. Whether `format` is checked follows the
/// draft: up to draft 7 it is, later it is an annotation. Nothing is
/// fetched: what the schema refers to has to be given with
/// [`Self::add_schema_document`].
pub struct JsonSchemaValidator {
    schemas: HashMap<LegalFormat, Schema>,
    documents: HashMap<String, String>,
}

impl JsonSchemaValidator {
    /// Creates a new JSON schema validator.
    pub fn new() -> Self {
        Self {
            schemas: HashMap::new(),
            documents: HashMap::new(),
        }
    }

    /// Registers a schema for a legal format.
    pub fn register_schema(&mut self, format: LegalFormat, schema: Schema) {
        self.schemas.insert(format, schema);
    }

    /// Gives a schema document that others refer to with `$ref`. `uri` is
    /// the absolute URI of the document, without a fragment; in a schema
    /// without an `$id` it can be the relative reference.
    pub fn add_schema_document(&mut self, uri: impl Into<String>, content: impl Into<String>) {
        self.documents.insert(uri.into(), content.into());
    }

    /// Validates JSON against a registered schema. Text that is not JSON is
    /// not valid. The errors begin with the JSON Pointer to the value and
    /// end with the one to the keyword.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when no schema is registered for
    /// the format, or it is not a valid JSON Schema or refers to a document
    /// that was not given.
    pub fn validate(&self, format: LegalFormat, json: &str) -> InteropResult<ValidationResult> {
        let schema = registered(&self.schemas, format)?;
        json::validate(schema, &self.documents, json).map(result_of)
    }
}

impl Default for JsonSchemaValidator {
    fn default() -> Self {
        Self::new()
    }
}

/// Schema extension point for custom validation.
pub trait SchemaExtension {
    /// Validates content against custom rules.
    fn validate(&self, content: &str) -> InteropResult<ValidationResult>;

    /// Returns the name of this extension.
    fn name(&self) -> &str;
}

/// Schema migration describes how to migrate from one schema version to another.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaMigration {
    /// Source schema version
    pub from_version: String,
    /// Target schema version
    pub to_version: String,
    /// Migration steps
    pub steps: Vec<MigrationStep>,
}

/// A single migration step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MigrationStep {
    /// Rename an element or field. It is not renamed where a field with the
    /// new name exists already.
    Rename { from: String, to: String },
    /// Add a field with a default text to the document, if it has none of
    /// that name: a member of the top-level object (of each object, when the
    /// document is an array), or a child element at the end of the root
    AddField { name: String, default_value: String },
    /// Remove an element or field
    RemoveField { name: String },
    /// Transform a value with a function known to the migrator (see
    /// [`SchemaMigrator::register_transformation`])
    Transform { field: String, function: String },
}

#[cfg(all(test, feature = "schema"))]
mod validation_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "schema")]
    #[test]
    fn test_xml_wellformed_validation() {
        let mut validator = XmlSchemaValidator::new();
        validator.register_schema(
            LegalFormat::LKIF,
            Schema {
                schema_type: SchemaType::Custom,
                content: "element root { element child { text } }".to_string(),
                version: "1".to_string(),
            },
        );

        // Valid XML
        let valid_xml = r#"<?xml version="1.0"?><root><child>text</child></root>"#;
        assert!(
            validator
                .validate(LegalFormat::LKIF, valid_xml)
                .unwrap()
                .valid
        );

        // Invalid XML
        let invalid_xml = r#"<root><child>text</root>"#;
        assert!(
            !validator
                .validate(LegalFormat::LKIF, invalid_xml)
                .unwrap()
                .valid
        );
    }

    #[cfg(not(feature = "schema"))]
    #[test]
    fn without_the_feature_nothing_is_called_valid() {
        let schema = |schema_type| Schema {
            schema_type,
            content: "{}".to_string(),
            version: "1".to_string(),
        };
        let mut xml = XmlSchemaValidator::new();
        xml.register_schema(LegalFormat::LKIF, schema(SchemaType::Xsd));
        let mut json = JsonSchemaValidator::new();
        json.register_schema(LegalFormat::FinReg, schema(SchemaType::JsonSchema));
        let one = schema(SchemaType::JsonSchema);
        for error in [
            xml.validate(LegalFormat::LKIF, "<a/>").map(|_| ()),
            json.validate(LegalFormat::FinReg, "{}").map(|_| ()),
            SchemaCompatibilityChecker::new()
                .check_compatibility(&one, &one)
                .map(|_| ()),
        ] {
            assert!(error.is_err_and(|e| e.is_unsupported_by_build()));
        }
    }

    #[test]
    fn test_json_validation() {
        let validator = JsonSchemaValidator::new();

        // Valid JSON
        let valid_json = r#"{"key": "value"}"#;
        let result = validator.validate(LegalFormat::Legalis, valid_json);
        assert!(result.is_err()); // No schema registered

        // Invalid JSON
        let invalid_json = r#"{key: value}"#;
        let result = validator.validate(LegalFormat::Legalis, invalid_json);
        assert!(result.is_err()); // No schema registered
    }

    #[test]
    fn test_schema_migration() {
        let mut migrator = SchemaMigrator::new();

        let migration = SchemaMigration {
            from_version: "1.0".to_string(),
            to_version: "2.0".to_string(),
            steps: vec![MigrationStep::Rename {
                from: "oldField".to_string(),
                to: "newField".to_string(),
            }],
        };

        migrator.register_migration(migration);

        let content = r#"<root><oldField>value</oldField></root>"#;
        let result = migrator.migrate(content, "1.0", "2.0").unwrap();
        assert!(result.contains("newField"));
        assert!(!result.contains("oldField"));
    }

    #[test]
    fn test_validation_result() {
        let success = ValidationResult::success();
        assert!(success.valid);
        assert!(success.errors.is_empty());

        let failure = ValidationResult::failure(vec!["Error 1".to_string()]);
        assert!(!failure.valid);
        assert_eq!(failure.errors.len(), 1);

        let with_warning = success.with_warning("Warning 1".to_string());
        assert_eq!(with_warning.warnings.len(), 1);
    }
}
