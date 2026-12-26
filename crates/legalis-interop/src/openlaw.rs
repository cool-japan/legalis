//! OpenLaw format support.
//!
//! OpenLaw is a protocol for creating and executing legal agreements.
//! It uses a template-based system with variables, conditionals, and smart contract integration.
//!
//! Format characteristics:
//! - Markdown-like syntax with special markup
//! - Variables: [[Variable Name]] or [[Variable Name: Type]]
//! - Conditionals: <% if condition %>...<% else %>...<% endif %>
//! - Smart contract integration capabilities
//!
//! Reference: <https://docs.openlaw.io/>

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, condition_expr,
    loss, prose,
};
use legalis_core::text::comment_text;
use legalis_core::{Effect, EffectType, Statute};

/// OpenLaw format importer.
pub struct OpenLawImporter;

impl OpenLawImporter {
    /// Creates a new OpenLaw importer.
    pub fn new() -> Self {
        Self
    }

    fn extract_statute_from_template(
        &self,
        template: &str,
        index: usize,
        report: &mut ConversionReport,
    ) -> Statute {
        let variables = prose::between(template, "[[", "]]");
        let title =
            prose::heading(template).unwrap_or_else(|| format!("OpenLaw Template {}", index + 1));
        let id = prose::id_of(&title);

        // The logic of the template is formal; what is left is prose.
        let mut conditions = Vec::new();
        let mut text = String::with_capacity(template.len());
        let mut end = 0;
        for tag in prose::tags(template, "<%", "%>") {
            text.push_str(template.get(end..tag.range.start).unwrap_or_default());
            end = tag.range.end;
            let tag = tag.inside.trim();
            let tag = tag.trim_matches(['=', '-']).trim();
            match tag.split_once(char::is_whitespace) {
                Some(("if", condition)) => {
                    conditions.extend(prose::expression(condition, report));
                }
                Some(("else" | "elsif" | "elseif", _)) => {
                    report.add_unsupported(format!("OpenLaw alternative: <% {tag} %>"));
                }
                None if tag == "else" => {
                    report.add_unsupported("OpenLaw alternative: <% else %>");
                }
                _ => {}
            }
        }
        text.push_str(template.get(end..).unwrap_or_default());
        for condition in prose::conditions(&text, report) {
            if !conditions.contains(&condition) {
                conditions.push(condition);
            }
        }

        let effect_type = prose::modality(&text, &format!("'{title}'"), report);
        let mut effect =
            Effect::new(effect_type, "contract").with_parameter("text", template.trim());

        // Store variables as parameters
        for (i, var) in variables.iter().enumerate() {
            effect
                .parameters
                .insert(format!("var_{}", i), var.to_string());
        }

        let mut statute = Statute::new(&id, &title, effect);

        // Add conditions
        for condition in conditions {
            statute = statute.with_precondition(condition);
        }

        statute
    }
}

/// How the exporter opens the last part of a template.
const EFFECT: &str = "## Effect\n\nThis agreement ";

/// What the exporter writes between two templates.
const SEPARATOR: &str = "\n\n---\n\n";

/// `source` cut at each [`SEPARATOR`] that a title follows.
fn split_templates(source: &str) -> Vec<&str> {
    let mut templates = Vec::new();
    let mut start = 0;
    for (at, _) in source.match_indices(SEPARATOR) {
        let next = at + SEPARATOR.len();
        if source
            .get(next..)
            .is_some_and(|rest| rest.starts_with("# "))
        {
            templates.push(source.get(start..at).unwrap_or_default());
            start = next;
        }
    }
    templates.push(source.get(start..).unwrap_or_default());
    templates
}

impl Default for OpenLawImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for OpenLawImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::OpenLaw
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        crate::check_marks(self, source)?;
        let mut report = ConversionReport::new(LegalFormat::OpenLaw, LegalFormat::Legalis);

        let written = split_templates(source);
        let templates: Vec<&str> = if written.len() > 1 {
            written
        } else if source.contains("<%=") || source.contains("[[") {
            vec![source]
        } else {
            // Templates without logic are separated by empty lines.
            source
                .split("\n\n\n")
                .filter(|s| !s.trim().is_empty())
                .collect()
        };

        let mut statutes = Vec::new();

        for (i, template) in templates.iter().enumerate() {
            let statute = self.extract_statute_from_template(template, i, &mut report);
            statutes.push(statute);
        }

        report.statutes_converted = statutes.len();

        if statutes.is_empty() {
            report.add_warning("No valid OpenLaw templates found");
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // OpenLaw templates typically contain [[ ]] for variables or <% %> for logic
        source.contains("[[") && source.contains("]]")
            || (source.contains("<%") && source.contains("%>"))
            // What the exporter writes for a statute without either.
            || source.contains(EFFECT)
    }
}

/// OpenLaw format exporter.
pub struct OpenLawExporter;

impl OpenLawExporter {
    /// Creates a new OpenLaw exporter.
    pub fn new() -> Self {
        Self
    }

    fn statute_to_template(&self, statute: &Statute) -> InteropResult<String> {
        let mut template = String::new();

        // Add title as heading
        template.push_str(&format!("# {}\n\n", comment_text(&statute.title)));

        // Note: Statute description not available in current structure

        // Add variables from effect parameters
        let var_names: Vec<String> = statute
            .effect
            .parameters
            .iter()
            .filter(|(k, _)| k.starts_with("var_"))
            .map(|(_, v)| v.clone())
            .collect();

        if !var_names.is_empty() {
            template.push_str("## Variables\n\n");
            for var in &var_names {
                template.push_str(&format!("[[{}]]\n", comment_text(var)));
            }
            template.push('\n');
        }

        // Add conditions
        if !statute.preconditions.is_empty() {
            template.push_str("## Conditions\n\n");

            for condition in &statute.preconditions {
                let written = condition_expr::write(condition)?.text;
                template.push_str(&format!(
                    "<% if {written} %>\nCondition met\n<% endif %>\n\n"
                ));
            }
        }

        // Add effect description
        template.push_str(EFFECT);
        let effect_verb = match statute.effect.effect_type {
            EffectType::Grant => "GRANTS",
            EffectType::Obligation => "REQUIRES",
            EffectType::Prohibition => "PROHIBITS",
            EffectType::Revoke => "VOIDS",
            EffectType::MonetaryTransfer => "TRANSFERS",
            EffectType::StatusChange => "CHANGES",
            EffectType::Custom => "AFFECTS",
        };
        template.push_str(&format!(
            "{} {}\n",
            effect_verb,
            comment_text(&statute.effect.description)
        ));

        Ok(template)
    }
}

impl Default for OpenLawExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenLawExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::OpenLaw);
        let mut output = String::new();

        for (i, statute) in statutes.iter().enumerate() {
            if i > 0 {
                output.push_str(SEPARATOR);
            }
            prose::report_effect(statute, &mut report);
            loss::text_conditions(statute, &mut report)?;
            output.push_str(&self.statute_to_template(statute)?);
        }

        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for OpenLawExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::OpenLaw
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
    use legalis_core::Condition;

    #[test]
    fn test_openlaw_import_simple() {
        let importer = OpenLawImporter::new();

        let source = r#"
# Employment Agreement

[[Employee Name]]
[[Start Date: Date]]
[[Salary: Number]]

<% if age >= 18 %>
The employee must be at least 18 years old.
<% endif %>
"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
        assert!(statutes[0].title.contains("Employment Agreement"));
    }

    #[test]
    fn test_openlaw_export_simple() {
        let exporter = OpenLawExporter::new();

        let mut effect = Effect::new(EffectType::Grant, "employment");
        effect
            .parameters
            .insert("var_0".to_string(), "Employee Name".to_string());
        effect
            .parameters
            .insert("var_1".to_string(), "Salary: Number".to_string());

        let statute = Statute::new("employment", "Employment Agreement", effect).with_precondition(
            Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            },
        );

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("# Employment Agreement"));
        assert!(output.contains("[[Employee Name]]"));
        assert!(output.contains("<% if age >= 18 %>"));
    }

    #[test]
    fn test_openlaw_validate() {
        let importer = OpenLawImporter::new();

        assert!(importer.validate("[[Variable Name]]"));
        assert!(importer.validate("<% if condition %>content<% endif %>"));
        assert!(!importer.validate("plain text without markup"));
    }

    #[test]
    fn test_openlaw_roundtrip() {
        let importer = OpenLawImporter::new();
        let exporter = OpenLawExporter::new();

        let mut effect = Effect::new(EffectType::Grant, "contract rights");
        effect
            .parameters
            .insert("var_0".to_string(), "Party A".to_string());

        let statute = Statute::new("contract", "Service Agreement", effect);

        let (exported, _) = exporter.export(&[statute]).unwrap();
        let (imported, _) = importer.import(&exported).unwrap();

        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].title, "Service Agreement");
    }
}
