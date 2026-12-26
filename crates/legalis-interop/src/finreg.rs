//! FinReg (Financial Regulatory) format support.
//!
//! FinReg is a format for representing financial regulatory requirements,
//! compliance rules, and reporting obligations. It supports:
//! - Regulatory compliance rules
//! - Financial reporting requirements
//! - Risk assessment rules
//! - Capital adequacy requirements
//! - Liquidity coverage requirements
//!
//! An export needs, in the effect parameters of the statutes, `document_id`,
//! `document_title`, `framework` and `version` (or
//! [`FinRegExporter::export_with_metadata`]) and a jurisdiction; nothing is
//! made up in their place.

use crate::report_fields;
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// FinReg document structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinRegDocument {
    /// Document metadata
    pub metadata: FinRegMetadata,
    /// Regulatory requirements
    pub requirements: Vec<FinRegRequirement>,
}

/// FinReg metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinRegMetadata {
    /// Document ID
    pub id: String,
    /// Title
    pub title: String,
    /// Regulatory framework (e.g., "Basel III", "MiFID II", "Dodd-Frank")
    pub framework: String,
    /// Jurisdiction
    pub jurisdiction: String,
    /// Version
    pub version: String,
    /// Effective date
    pub effective_date: Option<String>,
}

/// FinReg requirement
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinRegRequirement {
    /// Requirement ID
    pub id: String,
    /// Title/description
    pub title: String,
    /// Requirement type (e.g., "capital", "liquidity", "reporting", "risk")
    pub requirement_type: String,
    /// Conditions that trigger this requirement
    pub conditions: Vec<FinRegCondition>,
    /// Required action or obligation
    pub obligation: String,
    /// Threshold values (e.g., minimum capital ratio)
    pub thresholds: HashMap<String, f64>,
    /// Formula for calculation (if applicable)
    pub formula: Option<String>,
    /// Penalties for non-compliance
    pub penalties: Vec<String>,
}

/// FinReg condition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinRegCondition {
    /// Condition description
    pub description: String,
    /// Parameter being checked
    pub parameter: String,
    /// Operator (e.g., ">=", "<=", "==")
    pub operator: String,
    /// Value to compare against
    pub value: String,
}

/// FinReg importer
pub struct FinRegImporter;

impl FinRegImporter {
    /// Creates a new FinReg importer
    pub fn new() -> Self {
        Self
    }

    fn parse_finreg(&self, source: &str) -> InteropResult<FinRegDocument> {
        serde_json::from_str(source)
            .map_err(|e| InteropError::ParseError(format!("Failed to parse FinReg JSON: {}", e)))
    }

    fn convert_condition(
        &self,
        condition: &FinRegCondition,
        report: &mut ConversionReport,
    ) -> Condition {
        // What the export writes for a condition that has no parameter form.
        if condition.parameter == "text" && condition.operator == "is" {
            return Condition::custom(condition.value.clone());
        }
        if condition.parameter == "condition" && condition.value == "true" {
            report.add_unsupported(
                "a condition is the placeholder 'condition == true' that legalis-interop 0.1.6 \
                 wrote for what it could not express; it says nothing"
                    .to_string(),
            );
        }
        let text = format!(
            "{} {} {}",
            condition.parameter, condition.operator, condition.value
        );
        let operator = match condition.operator.trim() {
            ">=" => ComparisonOp::GreaterOrEqual,
            ">" => ComparisonOp::GreaterThan,
            "<=" => ComparisonOp::LessOrEqual,
            "<" => ComparisonOp::LessThan,
            "==" | "=" => ComparisonOp::Equal,
            "!=" => ComparisonOp::NotEqual,
            other => {
                report.add_unsupported(format!(
                    "FinReg operator '{other}'; the condition is kept as text: {text}"
                ));
                return Condition::custom(text);
            }
        };
        // A value that is out of range is no age or income, and a duration
        // has no unit in this format: they stay as they are written.
        let value = condition.value.trim();
        match condition.parameter.to_lowercase().as_str() {
            "age" => value
                .parse()
                .map(|value| Condition::Age { operator, value })
                .ok(),
            "income" => value
                .parse()
                .map(|value| Condition::Income { operator, value })
                .ok(),
            _ => None,
        }
        .unwrap_or_else(|| Condition::custom(text))
    }
}

impl Default for FinRegImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for FinRegImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::FinReg
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let doc = self.parse_finreg(source)?;
        let mut statutes = Vec::new();
        let mut report = ConversionReport::new(LegalFormat::FinReg, LegalFormat::Legalis);

        let in_force = report_fields::effective_day(doc.metadata.effective_date.as_ref())?;
        for req in &doc.requirements {
            let (effect_type, known) = effect_type_of(&req.requirement_type);
            if !known {
                report.add_warning(format!(
                    "requirement '{}' has no known requirement type ('{}'); its effect is Custom",
                    req.id, req.requirement_type
                ));
            }

            let mut effect = Effect::new(effect_type, &req.obligation);

            // Add thresholds as parameters
            for (key, value) in &req.thresholds {
                effect.parameters.insert(key.clone(), value.to_string());
            }

            if let Some(formula) = &req.formula {
                effect
                    .parameters
                    .insert("formula".to_string(), formula.clone());
            }

            let mut statute = Statute::new(&req.id, &req.title, effect);

            // Add conditions
            for condition in &req.conditions {
                statute = statute.with_precondition(self.convert_condition(condition, &mut report));
            }

            // Add metadata to parameters
            let metadata = &doc.metadata;
            let values = [
                ("document_id", Some(&metadata.id)),
                ("document_title", Some(&metadata.title)),
                ("framework", Some(&metadata.framework)),
                ("requirement_type", Some(&req.requirement_type)),
                ("version", Some(&metadata.version)),
                ("effective_date", metadata.effective_date.as_ref()),
            ];
            for (name, value) in values {
                if let Some(value) = value.filter(|v| !v.is_empty()) {
                    statute
                        .effect
                        .parameters
                        .insert(name.to_string(), value.clone());
                }
            }
            if !req.penalties.is_empty() {
                let penalties = serde_json::Value::from(req.penalties.clone());
                statute
                    .effect
                    .parameters
                    .insert("penalties".to_string(), penalties.to_string());
            }

            statute.temporal_validity.effective_date = in_force;
            if !doc.metadata.jurisdiction.is_empty() {
                statute = statute.with_jurisdiction(&doc.metadata.jurisdiction);
            }

            statutes.push(statute);
        }

        report.statutes_converted = statutes.len();
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source) {
            value.get("metadata").is_some()
                && value.get("requirements").is_some()
                && value
                    .get("metadata")
                    .and_then(|m| m.get("framework"))
                    .is_some()
        } else {
            false
        }
    }
}

/// FinReg exporter
pub struct FinRegExporter;

impl FinRegExporter {
    /// Creates a new FinReg exporter
    pub fn new() -> Self {
        Self
    }

    /// [`FormatExporter::export`] with the metadata of the document given
    /// beside the statutes, which then need none of it in their parameters.
    pub fn export_with_metadata(
        &self,
        statutes: &[Statute],
        metadata: &FinRegMetadata,
    ) -> InteropResult<(String, ConversionReport)> {
        let mut statutes = report_fields::with_parameters(
            statutes,
            &[
                ("document_id", Some(&metadata.id)),
                ("document_title", Some(&metadata.title)),
                ("framework", Some(&metadata.framework)),
                ("version", Some(&metadata.version)),
                ("effective_date", metadata.effective_date.as_deref()),
            ],
        )?;
        report_fields::set_jurisdiction(&mut statutes, &metadata.jurisdiction)?;
        self.export(&statutes)
    }

    fn statute_to_requirement(
        &self,
        statute: &Statute,
        report: &mut ConversionReport,
    ) -> InteropResult<FinRegRequirement> {
        let mut conditions = Vec::new();

        for precondition in &statute.preconditions {
            precondition
                .check_nesting()
                .map_err(|e| report_fields::invalid(statute, e))?;
            let (parameter, operator, value) = match precondition {
                Condition::Age { operator, value } => (
                    "age".to_string(),
                    Self::comparison_op_to_str(operator),
                    value.to_string(),
                ),
                Condition::Income { operator, value } => (
                    "income".to_string(),
                    Self::comparison_op_to_str(operator),
                    value.to_string(),
                ),
                other => {
                    let written = match other {
                        Condition::Custom { description } => description.clone(),
                        other => other.to_string(),
                    };
                    let parts = comparison_parts(&written)
                        .filter(|_| matches!(other, Condition::Custom { .. }));
                    match parts {
                        Some((parameter, operator, value)) => (
                            parameter.to_string(),
                            operator.to_string(),
                            value.to_string(),
                        ),
                        None => {
                            if !matches!(other, Condition::Custom { .. }) {
                                report.add_unsupported(format!(
                                    "a condition of statute '{}' is written as text",
                                    statute.id
                                ));
                            }
                            ("text".to_string(), "is".to_string(), written)
                        }
                    }
                }
            };

            conditions.push(FinRegCondition {
                description: format!("{} {} {}", parameter, operator, value),
                parameter,
                operator,
                value,
            });
        }

        let requirement_type = report_fields::optional(statute, "requirement_type")
            .filter(|t| effect_type_of(t).0 == statute.effect.effect_type)
            .map_or_else(
                || requirement_type_of(&statute.effect.effect_type).to_string(),
                str::to_string,
            );

        let mut thresholds = HashMap::new();
        for (key, value) in &statute.effect.parameters {
            if !NOT_THRESHOLDS.contains(&key.as_str())
                && let Ok(num) = value.parse::<f64>()
                && num.is_finite()
            {
                thresholds.insert(key.clone(), num);
            }
        }

        let formula = statute.effect.parameters.get("formula").cloned();
        let penalties = match report_fields::optional(statute, "penalties") {
            Some(text) => serde_json::from_str(text).map_err(|e| {
                report_fields::invalid(statute, format!("'penalties' is no list: {e}"))
            })?,
            None => Vec::new(),
        };

        Ok(FinRegRequirement {
            id: statute.id.clone(),
            title: statute.title.clone(),
            requirement_type,
            conditions,
            obligation: statute.effect.description.clone(),
            thresholds,
            formula,
            penalties,
        })
    }

    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::FinReg);

        let metadata = FinRegMetadata {
            id: report_fields::of_the_report(statutes, "document_id")?,
            title: report_fields::of_the_report(statutes, "document_title")?,
            framework: report_fields::of_the_report(statutes, "framework")?,
            jurisdiction: report_fields::jurisdiction(statutes)?,
            version: report_fields::of_the_report(statutes, "version")?,
            effective_date: report_fields::effective_date(statutes)?,
        };

        let mut requirements = Vec::with_capacity(statutes.len());
        for statute in statutes {
            requirements.push(self.statute_to_requirement(statute, &mut report)?);
        }

        let doc = FinRegDocument {
            metadata,
            requirements,
        };

        let json = serde_json::to_string_pretty(&doc).map_err(|e| {
            InteropError::SerializationError(format!("Failed to serialize FinReg: {}", e))
        })?;

        report.statutes_converted = statutes.len();
        Ok((json, report))
    }

    fn comparison_op_to_str(op: &ComparisonOp) -> String {
        match op {
            ComparisonOp::Equal => "==",
            ComparisonOp::NotEqual => "!=",
            ComparisonOp::GreaterThan => ">",
            ComparisonOp::GreaterOrEqual => ">=",
            ComparisonOp::LessThan => "<",
            ComparisonOp::LessOrEqual => "<=",
        }
        .to_string()
    }
}

impl Default for FinRegExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for FinRegExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::FinReg
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        crate::loss::with_report(statutes, self.format(), |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        crate::loss::unrepresented(statute, self.format(), |s| self.render(s))
    }
}

/// The parameters that are not thresholds.
const NOT_THRESHOLDS: [&str; 7] = [
    "formula",
    "framework",
    "requirement_type",
    "version",
    "effective_date",
    "document_id",
    "document_title",
];

/// `parameter operator value`, when `text` is exactly that with a
/// comparison operator; `age` and `income` comparisons stay as text, because
/// the reader would turn them into another kind of condition.
fn comparison_parts(text: &str) -> Option<(&str, &str, &str)> {
    let (parameter, rest) = text.split_once(' ')?;
    let (operator, value) = rest.split_once(' ')?;
    let known = matches!(operator, "==" | "=" | "!=" | ">" | ">=" | "<" | "<=");
    let typed = parameter.eq_ignore_ascii_case("age") || parameter.eq_ignore_ascii_case("income");
    (known && !typed && !parameter.is_empty() && !value.is_empty())
        .then_some((parameter, operator, value))
}

/// The effect of a requirement type, and whether the type is known.
fn effect_type_of(requirement_type: &str) -> (EffectType, bool) {
    let effect = match requirement_type.to_lowercase().as_str() {
        "capital" | "liquidity" | "reporting" | "risk" | "obligation" | "requirement" => {
            EffectType::Obligation
        }
        "prohibition" | "restriction" => EffectType::Prohibition,
        "compliance" | "permission" | "grant" => EffectType::Grant,
        "revoke" => EffectType::Revoke,
        "monetary_transfer" => EffectType::MonetaryTransfer,
        "status_change" => EffectType::StatusChange,
        "custom" => EffectType::Custom,
        _ => return (EffectType::Custom, false),
    };
    (effect, true)
}

/// What [`effect_type_of`] reads back as `effect`.
fn requirement_type_of(effect: &EffectType) -> &'static str {
    match effect {
        EffectType::Obligation => "obligation",
        EffectType::Prohibition => "prohibition",
        EffectType::Grant => "compliance",
        EffectType::Revoke => "revoke",
        EffectType::MonetaryTransfer => "monetary_transfer",
        EffectType::StatusChange => "status_change",
        EffectType::Custom => "custom",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_finreg_import() {
        let source = r#"{
            "metadata": {
                "id": "basel-iii-001",
                "title": "Basel III Capital Requirements",
                "framework": "Basel III",
                "jurisdiction": "Global",
                "version": "1.0",
                "effective_date": "2013-01-01"
            },
            "requirements": [
                {
                    "id": "cet1-ratio",
                    "title": "Common Equity Tier 1 Capital Ratio",
                    "requirement_type": "capital",
                    "conditions": [
                        {
                            "description": "Risk-weighted assets >= 0",
                            "parameter": "risk_weighted_assets",
                            "operator": ">=",
                            "value": "0"
                        }
                    ],
                    "obligation": "Maintain minimum CET1 ratio",
                    "thresholds": {
                        "minimum_ratio": 4.5
                    },
                    "formula": "CET1 / Risk-Weighted Assets >= 4.5%",
                    "penalties": ["Supervisory action", "Capital conservation measures"]
                }
            ]
        }"#;

        let importer = FinRegImporter::new();
        let (statutes, report) = importer.import(source).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
        assert_eq!(statutes[0].id, "cet1-ratio");
        assert_eq!(statutes[0].title, "Common Equity Tier 1 Capital Ratio");
        assert!(
            statutes[0]
                .jurisdiction
                .as_ref()
                .unwrap()
                .contains("Global")
        );
    }

    #[test]
    fn test_finreg_export() {
        let mut effect = Effect::new(EffectType::Obligation, "Maintain minimum capital ratio");
        effect
            .parameters
            .insert("minimum_ratio".to_string(), "8.0".to_string());
        effect
            .parameters
            .insert("formula".to_string(), "Capital / RWA >= 8%".to_string());

        let mut statute = Statute::new("capital-req", "Capital Requirement", effect)
            .with_jurisdiction("EU")
            .with_precondition(Condition::Income {
                operator: ComparisonOp::GreaterOrEqual,
                value: 1000000,
            });

        statute
            .effect
            .parameters
            .insert("framework".to_string(), "Basel III".to_string());
        statute
            .effect
            .parameters
            .insert("requirement_type".to_string(), "capital".to_string());
        statute
            .effect
            .parameters
            .insert("version".to_string(), "1.0".to_string());

        statute
            .effect
            .parameters
            .insert("document_id".to_string(), "D-1".to_string());
        statute
            .effect
            .parameters
            .insert("document_title".to_string(), "Capital".to_string());

        let exporter = FinRegExporter::new();
        let (output, report) = exporter.export(&[statute]).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("Basel III"));
        assert!(output.contains("capital"));
        assert!(output.contains("Capital Requirement"));
    }

    #[test]
    fn test_finreg_roundtrip() {
        let source = r#"{
            "metadata": {
                "id": "test-reg",
                "title": "Test Regulation",
                "framework": "Test Framework",
                "jurisdiction": "US",
                "version": "1.0"
            },
            "requirements": [
                {
                    "id": "test-req",
                    "title": "Test Requirement",
                    "requirement_type": "reporting",
                    "conditions": [],
                    "obligation": "Submit quarterly report",
                    "thresholds": {},
                    "formula": null,
                    "penalties": []
                }
            ]
        }"#;

        let importer = FinRegImporter::new();
        let exporter = FinRegExporter::new();

        let (statutes, _) = importer.import(source).unwrap();
        let (output, _) = exporter.export(&statutes).unwrap();

        let (roundtrip_statutes, _) = importer.import(&output).unwrap();

        assert_eq!(statutes.len(), roundtrip_statutes.len());
        assert_eq!(statutes[0].id, roundtrip_statutes[0].id);
        let original: serde_json::Value = serde_json::from_str(source).unwrap();
        let written: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(original["metadata"]["id"], written["metadata"]["id"]);
        assert_eq!(original["metadata"]["title"], written["metadata"]["title"]);
        assert_eq!(original["requirements"], written["requirements"]);
    }

    #[test]
    fn test_finreg_validate() {
        let importer = FinRegImporter::new();

        let valid = r#"{
            "metadata": {"framework": "Test"},
            "requirements": []
        }"#;
        assert!(importer.validate(valid));

        let invalid = r#"{"random": "data"}"#;
        assert!(!importer.validate(invalid));
    }
}
