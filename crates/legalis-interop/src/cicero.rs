//! Accord Project Cicero format support.
//!
//! Cicero is a template-based system for smart legal contracts from the Accord Project.
//! It uses CiceroMark (CommonMark + special syntax) for templates and JSON for data models.
//!
//! Format characteristics:
//! - CiceroMark template syntax (Markdown + {{variable}} placeholders)
//! - JSON data models (CTO - Concerto models)
//! - Clause templates with embedded logic
//! - Smart contract integration (Ergo logic language)
//!
//! Reference: <https://accordproject.org/>

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, loss, prose,
};
use legalis_core::text::comment_text;
use legalis_core::{Effect, EffectType, Statute};

/// Cicero format importer.
pub struct CiceroImporter;

impl CiceroImporter {
    /// Creates a new Cicero importer.
    pub fn new() -> Self {
        Self
    }

    /// The clause blocks, each with the text before it (its heading). A
    /// document with one block or none is one clause.
    fn clauses(source: &str) -> Vec<&str> {
        let mut clauses = Vec::new();
        let mut start = 0;
        let mut open = false;
        let mut at = 0;
        for line in source.split_inclusive('\n') {
            at += line.len();
            if line.trim_start().starts_with("```") {
                if open || line.trim_start().starts_with("```cicero") {
                    open = !open;
                }
                if !open {
                    clauses.push(source.get(start..at).unwrap_or_default());
                    start = at;
                }
            }
        }
        if clauses.len() < 2 {
            return vec![source];
        }
        let rest = source.get(start..).unwrap_or_default();
        if !rest.trim().is_empty() {
            clauses.push(rest);
        }
        clauses
    }

    fn extract_statute_from_template(
        &self,
        template: &str,
        index: usize,
        report: &mut ConversionReport,
    ) -> Statute {
        let variables = prose::between(template, "{{", "}}");
        let (mut conditions, text) = prose::requirements(template, report);
        conditions.extend(prose::conditions(&text, report));
        let title =
            prose::heading(template).unwrap_or_else(|| format!("Cicero Clause {}", index + 1));
        let id = prose::id_of(&title);
        let effect_type = prose::modality(&text, &format!("'{title}'"), report);
        let mut effect = Effect::new(effect_type, "clause").with_parameter("text", template.trim());

        // Store variables
        for (i, var) in variables.iter().enumerate() {
            effect
                .parameters
                .insert(format!("var_{}", i), var.to_string());
        }

        let mut statute = Statute::new(&id, &title, effect);

        for condition in conditions {
            statute = statute.with_precondition(condition);
        }

        statute
    }
}

impl Default for CiceroImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for CiceroImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Cicero
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        crate::check_marks(self, source)?;
        let mut report = ConversionReport::new(LegalFormat::Cicero, LegalFormat::Legalis);

        let templates = Self::clauses(source);

        let mut statutes = Vec::new();

        for (i, template) in templates.iter().enumerate() {
            let statute = self.extract_statute_from_template(template, i, &mut report);
            statutes.push(statute);
        }

        report.statutes_converted = statutes.len();

        if statutes.is_empty() {
            report.add_warning("No valid Cicero templates found");
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // Cicero templates use {{variable}} syntax or ciceromark code blocks
        source.contains("{{") && source.contains("}}")
            || source.contains("```cicero")
            || source.contains("namespace org.accordproject")
    }
}

/// Cicero format exporter.
pub struct CiceroExporter;

impl CiceroExporter {
    /// Creates a new Cicero exporter.
    pub fn new() -> Self {
        Self
    }

    fn statute_to_template(&self, statute: &Statute) -> InteropResult<String> {
        let mut template = String::new();

        // Add title
        template.push_str(&format!("# {}\n\n", comment_text(&statute.title)));

        // Add CiceroMark block
        template.push_str("```ciceromark\n");

        // Note: Statute description not available in current structure

        // Add variables
        let var_names: Vec<String> = statute
            .effect
            .parameters
            .iter()
            .filter(|(k, _)| k.starts_with("var_"))
            .map(|(_, v)| v.clone())
            .collect();

        if !var_names.is_empty() {
            template.push_str("Variables:\n");
            for var in &var_names {
                template.push_str(&format!("- {{{{{}}}}} \n", comment_text(var)));
            }
            template.push('\n');
        }

        // Add conditions as prose
        for condition in &statute.preconditions {
            template.push_str(&prose::requirement(condition)?);
            template.push('\n');
        }

        // Add effect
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
            "\nThe party {} {}.\n",
            effect_verb,
            comment_text(&statute.effect.description)
        ));

        template.push_str("```\n");

        Ok(template)
    }
}

impl Default for CiceroExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl CiceroExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Cicero);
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

impl FormatExporter for CiceroExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Cicero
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
    fn test_cicero_import_simple() {
        let importer = CiceroImporter::new();

        let source = r#"
# Late Delivery Clause

```ciceromark
Late Delivery and Penalty. In case of delayed delivery, the Seller shall pay to the Buyer a penalty of {{penalty}}% of the total value for every {{unit}} of delay.

The buyer must be at least 18 years of age.
```
"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
        assert!(statutes[0].title.contains("Late Delivery"));
    }

    #[test]
    fn test_cicero_export_simple() {
        let exporter = CiceroExporter::new();

        let mut effect = Effect::new(EffectType::Obligation, "pay penalty");
        effect
            .parameters
            .insert("var_0".to_string(), "penalty".to_string());
        effect
            .parameters
            .insert("var_1".to_string(), "unit".to_string());

        let statute = Statute::new("late-delivery", "Late Delivery Clause", effect)
            .with_precondition(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            });

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("# Late Delivery Clause"));
        assert!(output.contains("```ciceromark"));
        assert!(output.contains("{{penalty}}"));
        assert!(output.contains("at least 18"));
    }

    #[test]
    fn test_cicero_validate() {
        let importer = CiceroImporter::new();

        assert!(importer.validate("Text with {{variable}} placeholder"));
        assert!(importer.validate("```ciceromark\ncontent\n```"));
        assert!(importer.validate("namespace org.accordproject.example"));
        assert!(!importer.validate("plain text without markup"));
    }

    #[test]
    fn test_cicero_roundtrip() {
        let importer = CiceroImporter::new();
        let exporter = CiceroExporter::new();

        let mut effect = Effect::new(EffectType::Grant, "execute agreement");
        effect
            .parameters
            .insert("var_0".to_string(), "party_name".to_string());

        let statute = Statute::new("agreement", "Service Agreement", effect);

        let (exported, _) = exporter.export(&[statute]).unwrap();
        let (imported, _) = importer.import(&exported).unwrap();

        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].title, "Service Agreement");
    }
}
