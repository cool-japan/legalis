//! ContractExpress format support.
//!
//! ContractExpress is a document automation platform for creating legal documents.
//! It uses templates with merge fields, conditional logic, and data sources.
//!
//! Format characteristics:
//! - Word-based templates with merge fields
//! - XML-based template definitions
//! - Conditional sections and logic
//! - Data questionnaires
//! - Answer files (XML)
//!
//! Reference: <https://www.contractexpress.com/>

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, condition_expr,
    loss, prose,
};
use legalis_core::text::comment_text;
use legalis_core::{Condition, Effect, EffectType, Statute};

/// What of a template is modelled: its merge fields, sections and conditions.
/// Repeats, spans and the questionnaire are not.
#[allow(dead_code)]
#[derive(Debug, Clone)]
struct ContractExpressTemplate {
    name: String,
    description: String,
    fields: Vec<MergeField>,
    sections: Vec<TemplateSection>,
    conditions: Vec<TemplateCondition>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct MergeField {
    name: String,
    field_type: String,
    default_value: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct TemplateSection {
    title: String,
    content: String,
    condition: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct TemplateCondition {
    field: String,
    operator: String,
    value: String,
}

/// ContractExpress format importer.
pub struct ContractExpressImporter;

impl ContractExpressImporter {
    /// Creates a new ContractExpress importer.
    pub fn new() -> Self {
        Self
    }

    /// The conditions of the `IF condition:` lines, and the text without
    /// them.
    fn conditionals(text: &str, report: &mut ConversionReport) -> (Vec<Condition>, String) {
        let mut conditions = Vec::new();
        let mut rest = String::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(condition) = trimmed.strip_prefix("IF ") {
                let colon = condition_expr::masked(condition, false).find(':');
                let (condition, after) = colon
                    .and_then(|at| Some((condition.get(..at)?, condition.get(at + 1..)?)))
                    .unwrap_or((condition, ""));
                conditions.extend(prose::expression(condition, report));
                rest.push_str(after);
            } else if trimmed.starts_with("ELSE") {
                report.add_unsupported("ContractExpress ELSE branch");
            } else {
                rest.push_str(line);
            }
            rest.push('\n');
        }
        (conditions, rest)
    }

    fn extract_template_sections(&self, text: &str) -> Vec<(String, String)> {
        let mut sections = Vec::new();

        let parts = split_at_lines(text, "SECTION:");

        for part in parts.iter().skip(1) {
            // Skip first empty part
            if let Some(newline_pos) = part.find('\n') {
                let title = part[..newline_pos].trim().to_string();
                let content = part[newline_pos + 1..].trim().to_string();
                sections.push((title, content));
            }
        }

        // If no explicit sections, treat entire text as one section
        if sections.is_empty() {
            sections.push(("Main".to_string(), text.to_string()));
        }

        sections
    }

    fn extract_statute_from_template(
        &self,
        text: &str,
        index: usize,
        report: &mut ConversionReport,
    ) -> Statute {
        // Merge fields in ContractExpress are typically «Field_Name»
        let fields = prose::between(text, "«", "»");
        let (mut conditions, provisions) = Self::conditionals(text, report);
        for condition in prose::conditions(&provisions, report) {
            if !conditions.contains(&condition) {
                conditions.push(condition);
            }
        }
        let sections = self.extract_template_sections(text);

        // Extract title from TEMPLATE: line if present, otherwise from first section
        let title = {
            let mut found_title = None;
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("TEMPLATE:") {
                    let extracted = trimmed
                        .strip_prefix("TEMPLATE:")
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    found_title = Some(extracted);
                    break;
                }
            }

            found_title.unwrap_or_else(|| {
                sections
                    .first()
                    .map(|(t, _)| t.clone())
                    .unwrap_or_else(|| format!("ContractExpress Template {}", index + 1))
            })
        };

        let id = prose::id_of(&title);

        // Determine effect type from content
        let all_content: String = sections
            .iter()
            .map(|(_, c)| c.clone())
            .collect::<Vec<_>>()
            .join("\n\n");
        let effect_type = prose::modality(&all_content, &format!("'{title}'"), report);
        let mut effect =
            Effect::new(effect_type, "contract provision").with_parameter("text", text.trim());

        // Store merge fields as parameters
        for (i, field) in fields.iter().enumerate() {
            effect
                .parameters
                .insert(format!("field_{}", i), field.to_string());
        }

        let mut statute = Statute::new(&id, &title, effect);

        for condition in conditions {
            statute = statute.with_precondition(condition);
        }

        statute
    }
}

/// `text` cut before each line that starts with `mark`, which is left out.
/// The mark within a line is a part of the text.
fn split_at_lines<'t>(text: &'t str, mark: &str) -> Vec<&'t str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let content = line.trim_start();
        if content.starts_with(mark) {
            parts.push(text.get(start..at).unwrap_or_default());
            start = at + (line.len() - content.len()) + mark.len();
        }
        at += line.len();
    }
    parts.push(text.get(start..).unwrap_or_default());
    parts
}

impl Default for ContractExpressImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for ContractExpressImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::ContractExpress
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        crate::check_marks(self, source)?;
        let mut report = ConversionReport::new(LegalFormat::ContractExpress, LegalFormat::Legalis);

        // Split by template separators if present
        let parts = split_at_lines(source, "TEMPLATE:");
        let templates: Vec<String> = if parts.len() > 1 {
            parts
                .iter()
                .skip(1)
                .map(|s| format!("TEMPLATE:{}", s.trim())) // Re-add the TEMPLATE: prefix
                .filter(|s| s.len() > "TEMPLATE:".len())
                .collect()
        } else {
            vec![source.to_string()]
        };

        let mut statutes = Vec::new();

        for (i, template) in templates.iter().enumerate() {
            let statute = self.extract_statute_from_template(template.as_str(), i, &mut report);
            statutes.push(statute);
        }

        report.statutes_converted = statutes.len();

        if statutes.is_empty() {
            report.add_warning("No valid ContractExpress templates found");
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // ContractExpress templates use «field» syntax or specific keywords
        source.contains('«') && source.contains('»')
            || source.contains("TEMPLATE:")
            || source.contains("SECTION:")
    }
}

/// ContractExpress format exporter.
pub struct ContractExpressExporter;

impl ContractExpressExporter {
    /// Creates a new ContractExpress exporter.
    pub fn new() -> Self {
        Self
    }

    fn statute_to_template(&self, statute: &Statute) -> InteropResult<String> {
        let mut template = String::new();

        // Add template header
        template.push_str(&format!("TEMPLATE: {}\n\n", comment_text(&statute.title)));

        // Note: Statute description not available in current structure

        // Add merge fields section
        let fields: Vec<String> = statute
            .effect
            .parameters
            .iter()
            .filter(|(k, _)| k.starts_with("field_"))
            .map(|(_, v)| v.clone())
            .collect();

        if !fields.is_empty() {
            template.push_str("MERGE FIELDS:\n");
            for field in &fields {
                template.push_str(&format!("- «{}»\n", comment_text(field)));
            }
            template.push('\n');
        }

        // Add conditions as IF statements
        if !statute.preconditions.is_empty() {
            template.push_str("CONDITIONS:\n");

            for condition in &statute.preconditions {
                let written = condition_expr::write(condition)?.text;
                template.push_str(&format!("IF {written}:\n  The provision applies.\n"));
            }
            template.push('\n');
        }

        // Add main section
        template.push_str("SECTION: Main Provision\n\n");

        let effect_verb = match statute.effect.effect_type {
            EffectType::Grant => "MAY",
            EffectType::Obligation => "SHALL",
            EffectType::Prohibition => "SHALL NOT",
            EffectType::Revoke => "VOID",
            EffectType::MonetaryTransfer => "SHALL TRANSFER",
            EffectType::StatusChange => "SHALL CHANGE",
            EffectType::Custom => "SHALL APPLY",
        };

        template.push_str(&format!(
            "The party {} {}.\n",
            effect_verb,
            comment_text(&statute.effect.description)
        ));

        Ok(template)
    }
}

impl Default for ContractExpressExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl ContractExpressExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::ContractExpress);
        let mut output = String::new();

        for (i, statute) in statutes.iter().enumerate() {
            if i > 0 {
                output.push_str("\n\n");
            }
            prose::report_effect(statute, &mut report);
            loss::text_conditions(statute, &mut report)?;
            output.push_str(&self.statute_to_template(statute)?);
        }

        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for ContractExpressExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::ContractExpress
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
    use legalis_core::ComparisonOp;

    #[test]
    fn test_contractexpress_import_simple() {
        let importer = ContractExpressImporter::new();

        let source = r#"
TEMPLATE: Employment Agreement

SECTION: Payment Terms

The employer shall pay «Employee_Name» the amount of «Salary» per year.

IF age >= 18:
  Employee must be an adult.
"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
        assert!(statutes[0].title.contains("Employment Agreement"));
    }

    #[test]
    fn test_contractexpress_export_simple() {
        let exporter = ContractExpressExporter::new();

        let mut effect = Effect::new(EffectType::Obligation, "pay salary");
        effect
            .parameters
            .insert("field_0".to_string(), "Employee_Name".to_string());
        effect
            .parameters
            .insert("field_1".to_string(), "Salary".to_string());

        let statute = Statute::new("employment", "Employment Agreement", effect).with_precondition(
            Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            },
        );

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("TEMPLATE: Employment Agreement"));
        assert!(output.contains("«Employee_Name»"));
        assert!(output.contains("IF age >= 18"));
    }

    #[test]
    fn test_contractexpress_validate() {
        let importer = ContractExpressImporter::new();

        assert!(importer.validate("Text with «Field» merge field"));
        assert!(importer.validate("TEMPLATE: Name"));
        assert!(importer.validate("SECTION: Title"));
        assert!(!importer.validate("plain text"));
    }

    #[test]
    fn test_contractexpress_roundtrip() {
        let importer = ContractExpressImporter::new();
        let exporter = ContractExpressExporter::new();

        let mut effect = Effect::new(EffectType::Grant, "execute");
        effect
            .parameters
            .insert("field_0".to_string(), "Party_A".to_string());

        let statute = Statute::new("agreement", "Service Agreement", effect);

        let (exported, _) = exporter.export(&[statute]).unwrap();
        let (imported, _) = importer.import(&exported).unwrap();

        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].title, "Service Agreement");
    }

    #[test]
    fn test_contractexpress_multiple_templates() {
        let importer = ContractExpressImporter::new();

        let source = r#"
TEMPLATE: First Agreement

SECTION: Main
Content for first agreement.

TEMPLATE: Second Agreement

SECTION: Main
Content for second agreement.
"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 2);
        assert_eq!(statutes.len(), 2);
    }
}
