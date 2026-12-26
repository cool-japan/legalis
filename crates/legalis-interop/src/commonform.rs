//! CommonForm format support.
//!
//! CommonForm is a format for legal forms and contracts using structured JSON.
//! It focuses on reusable components, definitions, and structured document composition.
//!
//! Format characteristics:
//! - JSON-based structure
//! - Nested content arrays
//! - Definitions and references
//! - Form composition from reusable components
//!
//! Reference: <https://commonform.org/>

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    loss, prose,
};
use legalis_core::{Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// CommonForm JSON structure.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum CommonFormContent {
    Text(String),
    Definition {
        definition: String,
    },
    Use {
        #[serde(rename = "use")]
        use_term: String,
    },
    Blank {
        blank: String,
    },
    Reference {
        reference: String,
    },
    Form {
        form: CommonForm,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CommonForm {
    #[serde(default)]
    content: Vec<CommonFormContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conspicuous: Option<String>,
}

/// CommonForm format importer.
pub struct CommonFormImporter;

impl CommonFormImporter {
    /// Creates a new CommonForm importer.
    pub fn new() -> Self {
        Self
    }

    #[allow(clippy::only_used_in_recursion)]
    fn extract_text_from_content(&self, content: &[CommonFormContent]) -> String {
        let mut text = String::new();

        for item in content {
            match item {
                CommonFormContent::Text(s) => {
                    text.push_str(s);
                    text.push(' ');
                }
                CommonFormContent::Definition { definition } => {
                    text.push_str(definition);
                    text.push(' ');
                }
                CommonFormContent::Use { use_term } => {
                    text.push_str(use_term);
                    text.push(' ');
                }
                CommonFormContent::Blank { blank } => {
                    text.push_str(&format!("[{}]", blank));
                    text.push(' ');
                }
                CommonFormContent::Reference { reference } => {
                    text.push_str(&format!("({})", reference));
                    text.push(' ');
                }
                CommonFormContent::Form { form } => {
                    text.push_str(&self.extract_text_from_content(&form.content));
                    text.push(' ');
                }
            }
        }

        text.trim().to_string()
    }

    fn form_to_statute(
        &self,
        form: &CommonForm,
        index: usize,
        report: &mut ConversionReport,
    ) -> Statute {
        let text = self.extract_text_from_content(&form.content);
        // The first text is a heading when it ends like none of a sentence.
        let (heading, items) = match form.content.split_first() {
            Some((CommonFormContent::Text(first), rest))
                if !rest.is_empty() && !first.trim_end().ends_with(['.', ';', ':', ',']) =>
            {
                (Some(first.trim()).filter(|t| !t.is_empty()), rest)
            }
            _ => (None, form.content.as_slice()),
        };
        let mut conditions = Vec::new();
        let mut provisions = Vec::new();
        for item in items {
            match item {
                CommonFormContent::Text(line) => {
                    let (formal, rest) = prose::requirements(line, report);
                    conditions.extend(formal);
                    if !rest.trim().is_empty() {
                        provisions.push(CommonFormContent::Text(rest));
                    }
                }
                other => provisions.push(other.clone()),
            }
        }
        let provisions = self.extract_text_from_content(&provisions);
        conditions.extend(prose::conditions(&provisions, report));

        // The heading, or the first few words
        let title = heading.map_or_else(
            || {
                let words: Vec<&str> = text.split_whitespace().take(5).collect();
                words.join(" ")
            },
            str::to_string,
        );

        let title = if title.is_empty() {
            format!("CommonForm Clause {}", index + 1)
        } else {
            title
        };

        let id = prose::id_of(&title);
        let effect_type = prose::modality(&provisions, &format!("'{title}'"), report);
        let mut effect = Effect::new(effect_type, "provision");
        effect.parameters.insert("text".to_string(), text.clone());

        if let Some(conspicuous) = &form.conspicuous {
            effect
                .parameters
                .insert("conspicuous".to_string(), conspicuous.clone());
        }

        let mut statute = Statute::new(&id, &title, effect);

        for condition in conditions {
            statute = statute.with_precondition(condition);
        }

        statute
    }
}

impl Default for CommonFormImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for CommonFormImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::CommonForm
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::CommonForm, LegalFormat::Legalis);

        // Try to parse as CommonForm JSON
        let form: CommonForm = serde_json::from_str(source).map_err(|e| {
            InteropError::ParseError(format!("Failed to parse CommonForm JSON: {}", e))
        })?;

        // The exporter writes several statutes as a form made of forms only.
        let mut forms = Vec::new();
        for item in &form.content {
            if let CommonFormContent::Form { form } = item {
                forms.push(form);
            }
        }
        if forms.len() < 2 || forms.len() < form.content.len() {
            forms = vec![&form];
        }
        let statutes: Vec<Statute> = forms
            .iter()
            .enumerate()
            .map(|(n, form)| self.form_to_statute(form, n, &mut report))
            .collect();

        report.statutes_converted = statutes.len();

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // Check if it's valid JSON with CommonForm structure
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source) {
            value.get("content").is_some()
        } else {
            false
        }
    }
}

/// CommonForm format exporter.
pub struct CommonFormExporter;

impl CommonFormExporter {
    /// Creates a new CommonForm exporter.
    pub fn new() -> Self {
        Self
    }

    fn statute_to_form(
        &self,
        statute: &Statute,
        report: &mut ConversionReport,
    ) -> InteropResult<CommonForm> {
        prose::report_effect(statute, report);
        loss::text_conditions(statute, report)?;
        let mut content = Vec::new();

        // Add title as text
        content.push(CommonFormContent::Text(statute.title.clone()));

        // Note: Statute description not available in current structure

        // Add conditions as text
        for condition in &statute.preconditions {
            content.push(CommonFormContent::Text(prose::requirement(condition)?));
        }

        // Add effect
        let effect_verb = match statute.effect.effect_type {
            EffectType::Grant => "may",
            EffectType::Obligation => "shall",
            EffectType::Prohibition => "shall not",
            EffectType::Revoke => "void",
            EffectType::MonetaryTransfer => "shall transfer",
            EffectType::StatusChange => "shall change",
            EffectType::Custom => "shall apply",
        };

        content.push(CommonFormContent::Text(format!(
            "The party {} {}.",
            effect_verb, statute.effect.description
        )));

        // Add blanks for parameters
        for (key, value) in &statute.effect.parameters {
            if key.starts_with("var_") {
                content.push(CommonFormContent::Blank {
                    blank: value.clone(),
                });
            }
        }

        let conspicuous = statute.effect.parameters.get("conspicuous").cloned();

        Ok(CommonForm {
            content,
            conspicuous,
        })
    }
}

impl Default for CommonFormExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl CommonFormExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::CommonForm);

        // For multiple statutes, we'll export as an array
        if statutes.is_empty() {
            return Ok((
                serde_json::to_string_pretty(&CommonForm {
                    content: Vec::new(),
                    conspicuous: None,
                })
                .map_err(|e| InteropError::SerializationError(e.to_string()))?,
                report,
            ));
        }

        // For single statute, export as single form
        if statutes.len() == 1 {
            let form = self.statute_to_form(&statutes[0], &mut report)?;
            let output = serde_json::to_string_pretty(&form)
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            report.statutes_converted = 1;
            return Ok((output, report));
        }

        // For multiple statutes, create a composite form
        let mut content = Vec::new();
        for statute in statutes {
            let form = self.statute_to_form(statute, &mut report)?;
            content.push(CommonFormContent::Form { form });
        }

        let composite = CommonForm {
            content,
            conspicuous: None,
        };

        let output = serde_json::to_string_pretty(&composite)
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for CommonFormExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::CommonForm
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
    fn test_commonform_import_simple() {
        let importer = CommonFormImporter::new();

        let source = r#"{
  "content": [
    "The party shall pay",
    { "blank": "amount" },
    "upon signing."
  ]
}"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
    }

    #[test]
    fn test_commonform_export_simple() {
        let exporter = CommonFormExporter::new();

        let mut effect = Effect::new(EffectType::Obligation, "pay amount");
        effect
            .parameters
            .insert("var_0".to_string(), "amount".to_string());

        let statute = Statute::new("payment", "Payment Clause", effect);

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("content"));
        assert!(output.contains("Payment Clause"));
    }

    #[test]
    fn test_commonform_validate() {
        let importer = CommonFormImporter::new();

        assert!(importer.validate(r#"{"content": []}"#));
        assert!(importer.validate(r#"{"content": ["text"]}"#));
        assert!(!importer.validate("not json"));
        assert!(!importer.validate(r#"{"no_content": []}"#));
    }

    #[test]
    fn test_commonform_roundtrip() {
        let importer = CommonFormImporter::new();
        let exporter = CommonFormExporter::new();

        let effect = Effect::new(EffectType::Grant, "execute");
        let statute = Statute::new("clause", "Test Clause", effect);

        let (exported, _) = exporter.export(&[statute]).unwrap();
        let (imported, _) = importer.import(&exported).unwrap();

        assert_eq!(imported.len(), 1);
    }

    #[test]
    fn test_commonform_with_definition() {
        let importer = CommonFormImporter::new();

        let source = r#"{
  "content": [
    "The",
    { "definition": "Seller" },
    "shall deliver the goods."
  ]
}"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
    }
}
