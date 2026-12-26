//! Format Validation - Comprehensive validation for legal document formats.
//!
//! [`FormatValidator::validate`] checks a document in three steps:
//!
//! 1. **Structure** ([`SchemaValidator`]): XML has to be well-formed (XML 1.0
//!    with namespaces, checked by a conforming parser) and to have a document
//!    element of the format; JSON has to be one JSON object. A build without
//!    the feature `schema` has a simpler parser, which does not look at
//!    namespaces and document type declarations.
//! 2. **Schema**: the document has to be valid against the schema that was
//!    registered for the format with [`FormatValidator::register_schema`]. The
//!    crate contains no schemas. Without one the report has the note `SCH003`,
//!    which says that only the structure was checked.
//! 3. **Meaning** ([`SemanticValidator`]): the importer of the format has to
//!    read the document, and the statutes in it are examined, among others
//!    for conditions that can never hold together and for statutes that
//!    contradict each other.
//!
//! What was not checked, or could not be decided, is in the report with a code
//! of its own, and never passed over in silence. The codes:
//!
//! | Code | Severity | Meaning |
//! |------|----------|---------|
//! | `XML001`, `XML002` | error | no XML; not well-formed |
//! | `XML003`, `XML004` | error, warning | document element, or its namespace, of another vocabulary |
//! | `JSON001`, `JSON002` | error | no JSON; not an object |
//! | `SCH001`, `SCH002` | error | not valid against the registered schema; the schema cannot be used |
//! | `SCH003` | info | no schema registered |
//! | `FMT001` | error, warning | no mark of the format: nothing was read, or statutes were read all the same |
//! | `FMT002` | error | the importer refuses the document |
//! | `FMT003` | warning | there is no importer: the meaning was not checked |
//! | `FMT004` | warning | no statute in the document |
//! | `FMT005` | warning | a note of the importer |
//! | `SEM001`-`SEM005` | | id, title, description, number of preconditions |
//! | `SEM006` | error, warning | an invalid field or condition; an unusual id |
//! | `SEM007` | error | the statute can never apply |
//! | `SEM008` | info | whether it can apply was not decided |
//! | `SEM009` | warning | two statutes contradict each other in some case |
//! | `SEM010` | info | whether they do was not decided |
//! | `SEM011` | warning | a condition that is written in a confusing way |
//! | `CONS001`-`CONS003` | | statutes that are missing or added |
//! | `CONS004`, `CONS005` | error, warning | a statute says something else; another title or origin |
//!
//! The module also has custom rules and plugins, a comparison of two versions
//! of the same statutes ([`ConsistencyChecker`]), and statistics.

use crate::comparison::{self, Aspect};
use crate::schema::{JsonSchemaValidator, Schema, SchemaType, XmlSchemaValidator};
use crate::{InteropResult, LegalFormat};
use legalis_core::Statute;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

mod semantics;
mod structure;

/// Validation severity level
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValidationSeverity {
    /// Error - validation failed, document is invalid
    Error,
    /// Warning - potential issue detected
    Warning,
    /// Info - informational message
    Info,
}

/// Validation issue
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationIssue {
    /// Severity level
    pub severity: ValidationSeverity,
    /// Issue code
    pub code: String,
    /// Human-readable message
    pub message: String,
    /// Location in document (optional)
    pub location: Option<String>,
    /// Suggested fix (optional)
    pub suggestion: Option<String>,
}

impl ValidationIssue {
    /// Creates a new validation issue
    pub fn new(
        severity: ValidationSeverity,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            code: code.into(),
            message: message.into(),
            location: None,
            suggestion: None,
        }
    }

    /// Adds location to the issue
    pub fn with_location(mut self, location: impl Into<String>) -> Self {
        self.location = Some(location.into());
        self
    }

    /// Adds suggestion to the issue
    pub fn with_suggestion(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }
}

/// Validation report
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationReport {
    /// Format being validated
    pub format: LegalFormat,
    /// All validation issues
    pub issues: Vec<ValidationIssue>,
    /// Number of errors
    pub error_count: usize,
    /// Number of warnings
    pub warning_count: usize,
    /// Number of info messages
    pub info_count: usize,
    /// Whether validation passed (no errors)
    pub passed: bool,
}

impl ValidationReport {
    /// Creates a new validation report
    pub fn new(format: LegalFormat) -> Self {
        Self {
            format,
            issues: Vec::new(),
            error_count: 0,
            warning_count: 0,
            info_count: 0,
            passed: true,
        }
    }

    /// Adds an issue to the report
    pub fn add_issue(&mut self, issue: ValidationIssue) {
        match issue.severity {
            ValidationSeverity::Error => {
                self.error_count += 1;
                self.passed = false;
            }
            ValidationSeverity::Warning => {
                self.warning_count += 1;
            }
            ValidationSeverity::Info => {
                self.info_count += 1;
            }
        }
        self.issues.push(issue);
    }

    /// Returns true if validation passed with no errors
    pub fn is_valid(&self) -> bool {
        self.passed
    }

    /// Returns true if there are any warnings
    pub fn has_warnings(&self) -> bool {
        self.warning_count > 0
    }

    /// Formats report as human-readable string
    pub fn format(&self) -> String {
        let mut output = format!("Validation Report for {:?}\n", self.format);
        output.push_str(&format!(
            "Status: {}\n",
            if self.passed { "PASSED" } else { "FAILED" }
        ));
        output.push_str(&format!(
            "Errors: {}, Warnings: {}, Info: {}\n\n",
            self.error_count, self.warning_count, self.info_count
        ));

        for issue in &self.issues {
            let severity_str = match issue.severity {
                ValidationSeverity::Error => "ERROR",
                ValidationSeverity::Warning => "WARNING",
                ValidationSeverity::Info => "INFO",
            };
            output.push_str(&format!(
                "[{}] {}: {}\n",
                severity_str, issue.code, issue.message
            ));
            if let Some(loc) = &issue.location {
                output.push_str(&format!("  Location: {}\n", loc));
            }
            if let Some(sug) = &issue.suggestion {
                output.push_str(&format!("  Suggestion: {}\n", sug));
            }
        }

        output
    }
}

/// Validation rule trait
pub trait ValidationRule: Send + Sync {
    /// Returns the rule name
    fn name(&self) -> &str;

    /// Validates source text
    fn validate(&self, source: &str, format: LegalFormat) -> Vec<ValidationIssue>;
}

/// Checks the structure of a document: well-formed XML with a document element
/// of the format, or a JSON object (for Clause.io also an array). The other formats are texts of their own
/// grammar, which their importers check ([`SemanticValidator`]).
///
/// It has no schemas; see [`FormatValidator::register_schema`].
pub struct SchemaValidator;

impl SchemaValidator {
    /// Creates a new schema validator
    pub fn new(_format: LegalFormat) -> Self {
        Self
    }
}

impl ValidationRule for SchemaValidator {
    fn name(&self) -> &str {
        "SchemaValidator"
    }

    fn validate(&self, source: &str, format: LegalFormat) -> Vec<ValidationIssue> {
        structure::check(source, format)
    }
}

/// Imports a document and examines the statutes in it.
pub struct SemanticValidator;

impl SemanticValidator {
    /// Creates a new semantic validator
    pub fn new() -> Self {
        Self
    }

    /// Examines statutes that are read already: each for itself, and whether
    /// they contradict each other.
    pub fn validate_statutes(&self, statutes: &[Statute]) -> Vec<ValidationIssue> {
        semantics::check_statutes(statutes)
    }
}

impl Default for SemanticValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl ValidationRule for SemanticValidator {
    fn name(&self) -> &str {
        "SemanticValidator"
    }

    fn validate(&self, source: &str, format: LegalFormat) -> Vec<ValidationIssue> {
        semantics::check_source(source, format)
    }
}

/// Cross-format consistency checker
pub struct ConsistencyChecker {
    reference_statutes: Vec<Statute>,
}

impl ConsistencyChecker {
    /// Creates a new consistency checker
    pub fn new(reference: Vec<Statute>) -> Self {
        Self {
            reference_statutes: reference,
        }
    }

    /// Checks consistency between reference and target statutes: that the
    /// same ids are there, and that the statutes with the same id say the
    /// same. Conditions are compared by what they say, not by their order.
    pub fn check_consistency(&self, target: &[Statute]) -> Vec<ValidationIssue> {
        let mut issues = Vec::new();

        // Check statute count
        if target.len() != self.reference_statutes.len() {
            issues.push(ValidationIssue::new(
                ValidationSeverity::Warning,
                "CONS001",
                format!(
                    "Statute count mismatch: expected {}, found {}",
                    self.reference_statutes.len(),
                    target.len()
                ),
            ));
        }

        // The same id twice: the first belongs to the first.
        let mut waiting: HashMap<&str, VecDeque<&Statute>> = HashMap::new();
        for statute in target {
            waiting.entry(&statute.id).or_default().push_back(statute);
        }
        for before in &self.reference_statutes {
            let after = waiting.get_mut(before.id.as_str());
            let Some(after) = after.and_then(VecDeque::pop_front) else {
                continue;
            };
            for difference in comparison::compare(before, after).differences {
                let (severity, code) = match difference.aspect {
                    Aspect::Semantic => (ValidationSeverity::Error, "CONS004"),
                    Aspect::Metadata | Aspect::Naming => (ValidationSeverity::Warning, "CONS005"),
                };
                let message = format!("Statute '{}': {difference}", before.id);
                issues.push(ValidationIssue::new(severity, code, message));
            }
        }

        // Check IDs match
        let reference_ids: Vec<_> = self.reference_statutes.iter().map(|s| &s.id).collect();
        let target_ids: Vec<_> = target.iter().map(|s| &s.id).collect();

        for ref_id in &reference_ids {
            if !target_ids.contains(ref_id) {
                issues.push(ValidationIssue::new(
                    ValidationSeverity::Error,
                    "CONS002",
                    format!("Missing statute: {}", ref_id),
                ));
            }
        }

        for target_id in &target_ids {
            if !reference_ids.contains(target_id) {
                issues.push(ValidationIssue::new(
                    ValidationSeverity::Warning,
                    "CONS003",
                    format!("Extra statute: {}", target_id),
                ));
            }
        }

        issues
    }
}

/// Custom validation plugin
pub trait ValidationPlugin: Send + Sync {
    /// Plugin name
    fn name(&self) -> &str;

    /// Validates and returns issues
    fn validate(
        &self,
        source: &str,
        format: LegalFormat,
        statutes: &[Statute],
    ) -> Vec<ValidationIssue>;
}

/// Format validator with schemas, rules and plugins. See the
/// [module documentation](self) for what it checks.
///
/// ```
/// use legalis_interop::LegalFormat;
/// use legalis_interop::format_validation::FormatValidator;
///
/// let validator = FormatValidator::new();
/// let rule = "RULE \"aid\" WHEN AGE >= 65 THEN Person MAY claim aid";
/// assert!(validator.validate(rule, LegalFormat::L4).is_valid());
/// // Nobody is 65 and under 18.
/// let rule = "RULE \"aid\" WHEN AGE >= 65 AND AGE < 18 THEN Person MAY claim aid";
/// assert!(!validator.validate(rule, LegalFormat::L4).is_valid());
/// ```
pub struct FormatValidator {
    rules: Vec<Box<dyn ValidationRule>>,
    plugins: Vec<Box<dyn ValidationPlugin>>,
    xml_schemas: XmlSchemaValidator,
    json_schemas: JsonSchemaValidator,
    with_schema: HashSet<(LegalFormat, bool)>,
}

impl FormatValidator {
    /// Creates a new format validator
    pub fn new() -> Self {
        Self {
            rules: vec![Box::new(SemanticValidator::new())],
            plugins: Vec::new(),
            xml_schemas: XmlSchemaValidator::new(),
            json_schemas: JsonSchemaValidator::new(),
            with_schema: HashSet::new(),
        }
    }

    /// Documents of `format` have to be valid against `schema`: XML against
    /// XML Schema or RELAX NG, JSON against JSON Schema. A format that has
    /// both forms can have a schema for each. Needs the feature `schema`;
    /// without it, every document has the error `SCH002`.
    pub fn register_schema(&mut self, format: LegalFormat, schema: Schema) {
        let is_json = schema.schema_type == SchemaType::JsonSchema;
        self.with_schema.insert((format, is_json));
        if is_json {
            self.json_schemas.register_schema(format, schema);
        } else {
            self.xml_schemas.register_schema(format, schema);
        }
    }

    /// Gives a schema document that registered schemas refer to, under the
    /// location they use. Nothing is fetched.
    pub fn add_schema_document(&mut self, location: impl Into<String>, content: impl Into<String>) {
        let content = content.into();
        if structure::looks_like_xml(&content) {
            self.xml_schemas.add_schema_document(location, content);
        } else {
            self.json_schemas.add_schema_document(location, content);
        }
    }

    /// The second step: the registered schema, or a note that there is none.
    fn check_schema(&self, source: &str, format: LegalFormat) -> Vec<ValidationIssue> {
        use crate::schema::ValidationResult;
        let is_json = match structure::syntax_of(source, format) {
            structure::Syntax::Xml(_) => false,
            structure::Syntax::Json => true,
            structure::Syntax::Text => return Vec::new(),
        };
        if !self.with_schema.contains(&(format, is_json)) {
            return vec![ValidationIssue::new(
                ValidationSeverity::Info,
                "SCH003",
                format!("No schema is registered for {format:?}: only the structure was checked"),
            )];
        }
        let result: InteropResult<ValidationResult> = if is_json {
            self.json_schemas.validate(format, source)
        } else {
            self.xml_schemas.validate(format, source)
        };
        let error = |code, message| ValidationIssue::new(ValidationSeverity::Error, code, message);
        match result {
            Ok(result) => {
                let mut issues: Vec<_> = result
                    .errors
                    .into_iter()
                    .map(|message| error("SCH001", message))
                    .collect();
                if !result.valid && issues.is_empty() {
                    issues.push(error("SCH001", "The document is not valid".to_string()));
                }
                issues
            }
            Err(e) => vec![error(
                "SCH002",
                format!("Not checked against the schema: {e}"),
            )],
        }
    }

    /// Adds a validation rule
    pub fn add_rule(&mut self, rule: Box<dyn ValidationRule>) {
        self.rules.push(rule);
    }

    /// Adds a validation plugin
    pub fn add_plugin(&mut self, plugin: Box<dyn ValidationPlugin>) {
        self.plugins.push(plugin);
    }

    /// Validates source text for a specific format
    pub fn validate(&self, source: &str, format: LegalFormat) -> ValidationReport {
        let mut report = ValidationReport::new(format);

        for issue in SchemaValidator::new(format).validate(source, format) {
            report.add_issue(issue);
        }
        // What has no structure is not valid against any schema.
        if report.is_valid() {
            for issue in self.check_schema(source, format) {
                report.add_issue(issue);
            }
        }

        // Run validation rules
        for rule in &self.rules {
            for issue in rule.validate(source, format) {
                report.add_issue(issue);
            }
        }

        report
    }

    /// Validates source text and parsed statutes. What is wrong with both the
    /// statutes in the source and the given ones is reported once.
    pub fn validate_with_statutes(
        &self,
        source: &str,
        format: LegalFormat,
        statutes: &[Statute],
    ) -> ValidationReport {
        let mut report = self.validate(source, format);

        let known: HashSet<(String, String)> = report
            .issues
            .iter()
            .map(|issue| (issue.code.clone(), issue.message.clone()))
            .collect();
        for issue in SemanticValidator::new().validate_statutes(statutes) {
            if !known.contains(&(issue.code.clone(), issue.message.clone())) {
                report.add_issue(issue);
            }
        }

        // Run plugins
        for plugin in &self.plugins {
            for issue in plugin.validate(source, format, statutes) {
                report.add_issue(issue);
            }
        }

        report
    }
}

impl Default for FormatValidator {
    fn default() -> Self {
        Self::new()
    }
}

/// Validation statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationStats {
    /// Total validations performed
    pub total_validations: usize,
    /// Successful validations (no errors)
    pub successful: usize,
    /// Failed validations
    pub failed: usize,
    /// Total errors across all validations
    pub total_errors: usize,
    /// Total warnings across all validations
    pub total_warnings: usize,
    /// Validation results by format
    pub by_format: HashMap<LegalFormat, FormatStats>,
}

impl ValidationStats {
    /// Creates new validation statistics
    pub fn new() -> Self {
        Self {
            total_validations: 0,
            successful: 0,
            failed: 0,
            total_errors: 0,
            total_warnings: 0,
            by_format: HashMap::new(),
        }
    }

    /// Records a validation result
    pub fn record(&mut self, report: &ValidationReport) {
        self.total_validations += 1;

        if report.passed {
            self.successful += 1;
        } else {
            self.failed += 1;
        }

        self.total_errors += report.error_count;
        self.total_warnings += report.warning_count;

        let format_stats = self.by_format.entry(report.format).or_default();
        format_stats.record(report);
    }

    /// Returns success rate (0.0 - 1.0)
    pub fn success_rate(&self) -> f64 {
        if self.total_validations == 0 {
            return 1.0;
        }
        self.successful as f64 / self.total_validations as f64
    }
}

impl Default for ValidationStats {
    fn default() -> Self {
        Self::new()
    }
}

/// Format-specific statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatStats {
    /// Number of validations
    pub count: usize,
    /// Number of successful validations
    pub successful: usize,
    /// Number of failed validations
    pub failed: usize,
    /// Total errors
    pub errors: usize,
    /// Total warnings
    pub warnings: usize,
}

impl FormatStats {
    /// Creates new format statistics
    pub fn new() -> Self {
        Self {
            count: 0,
            successful: 0,
            failed: 0,
            errors: 0,
            warnings: 0,
        }
    }

    /// Records a validation result
    pub fn record(&mut self, report: &ValidationReport) {
        self.count += 1;
        if report.passed {
            self.successful += 1;
        } else {
            self.failed += 1;
        }
        self.errors += report.error_count;
        self.warnings += report.warning_count;
    }
}

impl Default for FormatStats {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod checks_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    #[test]
    fn test_validation_issue_new() {
        let issue = ValidationIssue::new(ValidationSeverity::Error, "ERR001", "Test error");
        assert_eq!(issue.severity, ValidationSeverity::Error);
        assert_eq!(issue.code, "ERR001");
        assert_eq!(issue.message, "Test error");
    }

    #[test]
    fn test_validation_issue_with_location() {
        let issue = ValidationIssue::new(ValidationSeverity::Warning, "WARN001", "Test warning")
            .with_location("line 10");
        assert_eq!(issue.location, Some("line 10".to_string()));
    }

    #[test]
    fn test_validation_issue_with_suggestion() {
        let issue = ValidationIssue::new(ValidationSeverity::Info, "INFO001", "Test info")
            .with_suggestion("Fix this");
        assert_eq!(issue.suggestion, Some("Fix this".to_string()));
    }

    #[test]
    fn test_validation_report_new() {
        let report = ValidationReport::new(LegalFormat::Catala);
        assert_eq!(report.format, LegalFormat::Catala);
        assert!(report.passed);
        assert_eq!(report.error_count, 0);
    }

    #[test]
    fn test_validation_report_add_issue() {
        let mut report = ValidationReport::new(LegalFormat::L4);
        report.add_issue(ValidationIssue::new(
            ValidationSeverity::Error,
            "E1",
            "Error",
        ));

        assert!(!report.passed);
        assert_eq!(report.error_count, 1);
        assert_eq!(report.issues.len(), 1);
    }

    #[test]
    fn test_validation_report_warnings() {
        let mut report = ValidationReport::new(LegalFormat::AkomaNtoso);
        report.add_issue(ValidationIssue::new(
            ValidationSeverity::Warning,
            "W1",
            "Warning",
        ));

        assert!(report.passed); // Warnings don't fail validation
        assert_eq!(report.warning_count, 1);
        assert!(report.has_warnings());
    }

    #[test]
    fn test_consistency_checker() {
        let reference = vec![Statute::new(
            "s1",
            "Statute 1",
            Effect::new(EffectType::Grant, "test"),
        )];
        let target = vec![Statute::new(
            "s1",
            "Statute 1",
            Effect::new(EffectType::Grant, "test"),
        )];

        let checker = ConsistencyChecker::new(reference);
        let issues = checker.check_consistency(&target);
        assert_eq!(issues.len(), 0); // Should be consistent
    }

    #[test]
    fn test_consistency_checker_missing() {
        let reference = vec![Statute::new(
            "s1",
            "Statute 1",
            Effect::new(EffectType::Grant, "test"),
        )];
        let target = vec![];

        let checker = ConsistencyChecker::new(reference);
        let issues = checker.check_consistency(&target);
        assert!(!issues.is_empty()); // Should have issues
    }

    #[test]
    fn test_format_validator_new() {
        let validator = FormatValidator::new();
        assert!(!validator.rules.is_empty());
    }

    #[test]
    fn test_validation_stats_new() {
        let stats = ValidationStats::new();
        assert_eq!(stats.total_validations, 0);
        assert_eq!(stats.success_rate(), 1.0);
    }

    #[test]
    fn test_validation_stats_record() {
        let mut stats = ValidationStats::new();
        let report = ValidationReport::new(LegalFormat::Catala);

        stats.record(&report);
        assert_eq!(stats.total_validations, 1);
        assert_eq!(stats.successful, 1);
    }

    #[test]
    fn test_validation_stats_success_rate() {
        let mut stats = ValidationStats::new();

        let mut report1 = ValidationReport::new(LegalFormat::Catala);
        stats.record(&report1);

        report1.add_issue(ValidationIssue::new(
            ValidationSeverity::Error,
            "E1",
            "Error",
        ));
        report1.passed = false;
        stats.record(&report1);

        assert_eq!(stats.success_rate(), 0.5);
    }

    #[test]
    fn test_validation_report_format() {
        let mut report = ValidationReport::new(LegalFormat::L4);
        report.add_issue(ValidationIssue::new(
            ValidationSeverity::Error,
            "E1",
            "Test error",
        ));

        let formatted = report.format();
        assert!(formatted.contains("ERROR"));
        assert!(formatted.contains("E1"));
    }

    #[test]
    fn test_format_stats() {
        let mut stats = FormatStats::new();
        let report = ValidationReport::new(LegalFormat::Catala);

        stats.record(&report);
        assert_eq!(stats.count, 1);
        assert_eq!(stats.successful, 1);
    }

    #[test]
    fn test_validation_severity_serialization() {
        let severity = ValidationSeverity::Error;
        let json = serde_json::to_string(&severity).unwrap();
        assert!(json.contains("Error"));
    }
}
