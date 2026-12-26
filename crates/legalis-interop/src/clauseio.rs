//! Clause.io template format support.
//!
//! Clause.io is a contract automation platform that uses structured templates
//! with variables, logic, and data models.
//!
//! Format characteristics:
//! - JSON-based template structure
//! - Variable definitions with types
//! - Conditional logic blocks
//! - Repeating sections
//! - Template metadata and versioning
//!
//! Reference: <https://clause.io/>

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    condition_expr, loss, prose,
};
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Clause.io template structure.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClauseTemplate {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    variables: Vec<ClauseVariable>,
    #[serde(default)]
    sections: Vec<ClauseSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClauseVariable {
    name: String,
    #[serde(rename = "type")]
    var_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClauseSection {
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    condition: Option<String>,
    #[serde(default)]
    subsections: Vec<ClauseSection>,
}

/// Clause.io format importer.
pub struct ClauseIoImporter;

impl ClauseIoImporter {
    /// Creates a new Clause.io importer.
    pub fn new() -> Self {
        Self
    }

    /// The conditions of all sections, also of nested ones, and their text.
    fn sections(
        template: &ClauseTemplate,
        report: &mut ConversionReport,
    ) -> (Vec<Condition>, String) {
        let mut conditions = Vec::new();
        let mut text = String::new();
        let mut open: Vec<&ClauseSection> = template.sections.iter().rev().collect();
        while let Some(section) = open.pop() {
            if let Some(condition) = &section.condition {
                conditions.extend(prose::expression(condition, report));
            }
            text.push_str(&section.content);
            text.push_str("\n\n");
            open.extend(section.subsections.iter().rev());
        }
        for condition in prose::conditions(&text, report) {
            if !conditions.contains(&condition) {
                conditions.push(condition);
            }
        }
        (conditions, text.trim().to_string())
    }

    fn template_to_statute(
        &self,
        template: &ClauseTemplate,
        report: &mut ConversionReport,
    ) -> Statute {
        let (conditions, text) = Self::sections(template, report);

        let title = if template.name.is_empty() {
            "Clause.io Template".to_string()
        } else {
            template.name.clone()
        };

        let id = prose::id_of(&title);
        let effect_type = prose::modality(&text, &format!("'{title}'"), report);
        let mut effect = Effect::new(effect_type, "clause").with_parameter("text", text);

        // Store variables as parameters
        for var in &template.variables {
            effect
                .parameters
                .insert(format!("var_{}", var.name), var.var_type.clone());
        }

        if !template.version.is_empty() {
            effect
                .parameters
                .insert("version".to_string(), template.version.clone());
        }

        let mut statute = Statute::new(&id, &title, effect);

        // Note: Statute description field not available in current structure
        // Template description is stored but not used: template.description

        for condition in conditions {
            statute = statute.with_precondition(condition);
        }

        statute
    }
}

impl Default for ClauseIoImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for ClauseIoImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::ClauseIo
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::ClauseIo, LegalFormat::Legalis);

        // The exporter writes several statutes as an array.
        let templates: Result<Vec<ClauseTemplate>, _> = if source.trim_start().starts_with('[') {
            serde_json::from_str(source)
        } else {
            serde_json::from_str(source).map(|template| vec![template])
        };
        let templates = templates.map_err(|e| {
            InteropError::ParseError(format!("Failed to parse Clause.io template: {}", e))
        })?;

        let statutes: Vec<Statute> = templates
            .iter()
            .map(|template| self.template_to_statute(template, &mut report))
            .collect();

        report.statutes_converted = statutes.len();

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source) {
            // Check for Clause.io-specific fields
            let is_template = |value: &serde_json::Value| {
                value.get("name").is_some()
                    || value.get("variables").is_some()
                    || value.get("sections").is_some()
            };
            match value.as_array() {
                Some(templates) => !templates.is_empty() && templates.iter().all(is_template),
                None => is_template(&value),
            }
        } else {
            false
        }
    }
}

/// Clause.io format exporter.
pub struct ClauseIoExporter;

impl ClauseIoExporter {
    /// Creates a new Clause.io exporter.
    pub fn new() -> Self {
        Self
    }

    fn statute_to_template(
        &self,
        statute: &Statute,
        report: &mut ConversionReport,
    ) -> InteropResult<ClauseTemplate> {
        prose::report_effect(statute, report);
        loss::text_conditions(statute, report)?;
        let mut variables = Vec::new();

        // Extract variables from effect parameters
        for (key, value) in &statute.effect.parameters {
            if key.starts_with("var_") {
                let var_name = key.strip_prefix("var_").unwrap_or(key);
                variables.push(ClauseVariable {
                    name: var_name.to_string(),
                    var_type: value.clone(),
                    description: None,
                    default: None,
                });
            }
        }

        let mut sections = Vec::new();

        // Add main content section
        let effect_verb = match statute.effect.effect_type {
            EffectType::Grant => "MAY",
            EffectType::Obligation => "SHALL",
            EffectType::Prohibition => "SHALL NOT",
            EffectType::Revoke => "VOID",
            EffectType::MonetaryTransfer => "SHALL TRANSFER",
            EffectType::StatusChange => "SHALL CHANGE",
            EffectType::Custom => "SHALL APPLY",
        };

        let main_content = format!("The party {} {}.", effect_verb, statute.effect.description);

        sections.push(ClauseSection {
            title: "Main Provision".to_string(),
            content: main_content,
            condition: None,
            subsections: Vec::new(),
        });

        // Add condition sections
        for (i, condition) in statute.preconditions.iter().enumerate() {
            let title = match condition {
                Condition::Age { .. } => format!("Age Requirement {}", i + 1),
                _ => format!("Condition {}", i + 1),
            };
            sections.push(ClauseSection {
                title,
                content: "The main provision has the condition of this section.".to_string(),
                condition: Some(condition_expr::write(condition)?.text),
                subsections: Vec::new(),
            });
        }

        let version = statute
            .effect
            .parameters
            .get("version")
            .cloned()
            .unwrap_or_else(|| "1.0.0".to_string());

        Ok(ClauseTemplate {
            name: statute.title.clone(),
            description: String::new(), // Statute description not available in current structure
            version,
            variables,
            sections,
            metadata: None,
        })
    }
}

impl Default for ClauseIoExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl ClauseIoExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::ClauseIo);

        if statutes.is_empty() {
            return Err(InteropError::ConversionError(
                "No statutes to export".to_string(),
            ));
        }

        // For multiple statutes, export as array
        if statutes.len() == 1 {
            let template = self.statute_to_template(&statutes[0], &mut report)?;
            let output = serde_json::to_string_pretty(&template)
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            report.statutes_converted = 1;
            return Ok((output, report));
        }

        // Multiple statutes as array
        let templates: Vec<ClauseTemplate> = statutes
            .iter()
            .map(|s| self.statute_to_template(s, &mut report))
            .collect::<InteropResult<_>>()?;

        let output = serde_json::to_string_pretty(&templates)
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for ClauseIoExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::ClauseIo
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        crate::loss::with_report(statutes, self.format(), |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        crate::loss::unrepresented(statute, self.format(), |s| self.render(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clauseio_import_simple() {
        let importer = ClauseIoImporter::new();

        let source = r#"{
  "name": "Payment Clause",
  "description": "Standard payment terms",
  "version": "1.0.0",
  "variables": [
    {
      "name": "amount",
      "type": "Number"
    }
  ],
  "sections": [
    {
      "title": "Payment",
      "content": "The buyer shall pay the amount."
    }
  ]
}"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
        assert_eq!(statutes[0].title, "Payment Clause");
    }

    #[test]
    fn test_clauseio_export_simple() {
        let exporter = ClauseIoExporter::new();

        let mut effect = Effect::new(EffectType::Obligation, "pay amount");
        effect
            .parameters
            .insert("var_amount".to_string(), "Number".to_string());

        let statute = Statute::new("payment", "Payment Clause", effect);

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("Payment Clause"));
        assert!(output.contains("variables"));
        assert!(output.contains("amount"));
    }

    #[test]
    fn test_clauseio_validate() {
        let importer = ClauseIoImporter::new();

        assert!(importer.validate(r#"{"name": "Test"}"#));
        assert!(importer.validate(r#"{"variables": []}"#));
        assert!(importer.validate(r#"{"sections": []}"#));
        assert!(!importer.validate("not json"));
    }

    #[test]
    fn test_clauseio_roundtrip() {
        let importer = ClauseIoImporter::new();
        let exporter = ClauseIoExporter::new();

        let mut effect = Effect::new(EffectType::Grant, "execute");
        effect
            .parameters
            .insert("var_party".to_string(), "String".to_string());

        let statute = Statute::new("agreement", "Service Agreement", effect);

        let (exported, _) = exporter.export(&[statute]).unwrap();
        let (imported, _) = importer.import(&exported).unwrap();

        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].title, "Service Agreement");
    }

    #[test]
    fn test_clauseio_with_conditions() {
        let importer = ClauseIoImporter::new();

        let source = r#"{
  "name": "Adult Agreement",
  "sections": [
    {
      "title": "Main",
      "content": "Agreement text",
      "condition": "age >= 18"
    }
  ]
}"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].preconditions.len(), 1);
    }
}
