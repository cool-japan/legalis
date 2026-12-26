//! RegML (Regulation Markup Language) format support.
//!
//! RegML is an XML-based format for representing regulatory requirements
//! and compliance rules. It supports:
//! - Regulatory texts and provisions
//! - Compliance obligations
//! - Reporting requirements
//! - Enforcement rules
//!
//! The export writes the JSON form. It needs, in the effect parameters of the
//! statutes, `regulation_id`, `regulation_title` and `authority` (or
//! [`RegMLExporter::export_with_metadata`]) and a jurisdiction; nothing is
//! made up in their place.

use crate::report_fields;
use crate::xml_tree::{Element, Node};
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// RegML document structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegMLDocument {
    /// Document metadata
    pub metadata: RegMLMetadata,
    /// Regulatory provisions
    pub provisions: Vec<RegMLProvision>,
}

/// RegML metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegMLMetadata {
    /// Regulation ID
    pub regulation_id: String,
    /// Title
    pub title: String,
    /// Issuing authority
    pub authority: String,
    /// Jurisdiction
    pub jurisdiction: String,
    /// Publication date
    pub publication_date: Option<String>,
    /// Effective date
    pub effective_date: Option<String>,
}

/// RegML provision
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegMLProvision {
    /// Provision ID
    pub id: String,
    /// Provision title
    pub title: String,
    /// Provision text
    pub text: String,
    /// Provision type (e.g., "obligation", "prohibition", "permission")
    pub provision_type: String,
    /// Applicability conditions
    pub conditions: Vec<RegMLCondition>,
    /// Sanctions for non-compliance
    pub sanctions: Vec<String>,
}

/// RegML condition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegMLCondition {
    /// Condition description
    pub description: String,
    /// Condition type
    pub condition_type: String,
    /// Required value or threshold
    pub threshold: Option<String>,
}

/// RegML importer
pub struct RegMLImporter;

impl RegMLImporter {
    /// Creates a new RegML importer
    pub fn new() -> Self {
        Self
    }

    fn parse_regml(&self, source: &str) -> InteropResult<RegMLDocument> {
        // Try JSON format first
        if let Ok(doc) = serde_json::from_str::<RegMLDocument>(source) {
            return Ok(doc);
        }

        // Try XML parsing
        if source.contains("<RegML") || source.contains("<regml") {
            self.parse_regml_xml(source)
        } else {
            Err(InteropError::ParseError("Invalid RegML format".to_string()))
        }
    }

    /// Reads the XML form. What the document does not say stays empty; a
    /// provision without an `id` is an error.
    fn parse_regml_xml(&self, source: &str) -> InteropResult<RegMLDocument> {
        let root = crate::xml_tree::read(source)?;
        let document = root
            .elements()
            .find(|e| e.is(&["RegML", "regml"]))
            .ok_or_else(|| {
                InteropError::ParseError("the document element is not RegML".to_string())
            })?;
        let text = |element: &Element, name: &str| {
            element
                .elements()
                .find(|e| e.name == name)
                .map(|e| text_of(e).trim().to_string())
                .filter(|t| !t.is_empty())
        };
        let header = document.elements().find(|e| e.name == "metadata");
        let field = |name: &str| header.and_then(|h| text(h, name));
        let title = field("title").or_else(|| text(document, "title"));
        let metadata = RegMLMetadata {
            regulation_id: field("regulation_id").unwrap_or_default(),
            title: title.unwrap_or_default(),
            authority: field("authority").unwrap_or_default(),
            jurisdiction: field("jurisdiction").unwrap_or_default(),
            publication_date: field("publication_date"),
            effective_date: field("effective_date"),
        };

        let mut provisions = Vec::new();
        let mut open: Vec<&Element> = vec![document];
        while let Some(element) = open.pop() {
            if element.name != "provision" {
                let children: Vec<&Element> = element.elements().collect();
                open.extend(children.into_iter().rev());
                continue;
            }
            let id = element
                .attribute("id")
                .ok_or_else(|| InteropError::ParseError("a provision without an id".to_string()))?;
            let all = |name: &str| {
                let found = element.elements().flat_map(|e| {
                    if e.name == name {
                        vec![e]
                    } else {
                        e.elements().filter(|c| c.name == name).collect()
                    }
                });
                found.collect::<Vec<_>>()
            };
            let conditions = all("condition")
                .into_iter()
                .map(|c| RegMLCondition {
                    description: text_of(c).trim().to_string(),
                    condition_type: c.attribute("type").unwrap_or_default().to_string(),
                    threshold: c.attribute("threshold").map(str::to_string),
                })
                .collect();
            let sanctions = all("sanction")
                .into_iter()
                .map(|c| text_of(c).trim().to_string())
                .collect();
            provisions.push(RegMLProvision {
                id: id.to_string(),
                title: element
                    .attribute("title")
                    .map(str::to_string)
                    .or_else(|| text(element, "title"))
                    .unwrap_or_default(),
                text: text(element, "text").unwrap_or_default(),
                provision_type: element
                    .attribute("type")
                    .map(str::to_string)
                    .or_else(|| text(element, "provision_type"))
                    .unwrap_or_default(),
                conditions,
                sanctions,
            });
        }

        Ok(RegMLDocument {
            metadata,
            provisions,
        })
    }
}

/// All text within `element`, without recursion.
fn text_of(element: &Element) -> String {
    let mut text = String::new();
    let mut open: Vec<&Node> = element.children.iter().rev().collect();
    while let Some(node) = open.pop() {
        match node {
            Node::Text(part) => text.push_str(part),
            Node::Element(inner) => open.extend(inner.children.iter().rev()),
        }
    }
    text
}

/// The effect of a provision type, and whether the type is known.
fn effect_type_of(provision_type: &str) -> (EffectType, bool) {
    let effect = match provision_type.to_lowercase().as_str() {
        "prohibition" => EffectType::Prohibition,
        "permission" | "grant" => EffectType::Grant,
        "obligation" | "requirement" => EffectType::Obligation,
        "revoke" => EffectType::Revoke,
        "monetary_transfer" => EffectType::MonetaryTransfer,
        "status_change" => EffectType::StatusChange,
        "custom" => EffectType::Custom,
        _ => return (EffectType::Custom, false),
    };
    (effect, true)
}

/// What [`effect_type_of`] reads back as `effect`.
fn provision_type_of(effect: &EffectType) -> &'static str {
    match effect {
        EffectType::Prohibition => "prohibition",
        EffectType::Grant => "permission",
        EffectType::Obligation => "obligation",
        EffectType::Revoke => "revoke",
        EffectType::MonetaryTransfer => "monetary_transfer",
        EffectType::StatusChange => "status_change",
        EffectType::Custom => "custom",
    }
}

impl Default for RegMLImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for RegMLImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::RegML
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let doc = self.parse_regml(source)?;
        let mut statutes = Vec::new();
        let mut report = ConversionReport::new(LegalFormat::RegML, LegalFormat::Legalis);

        let in_force = report_fields::effective_day(doc.metadata.effective_date.as_ref())?;
        for provision in &doc.provisions {
            let (effect_type, known) = effect_type_of(&provision.provision_type);
            if !known {
                report.add_warning(format!(
                    "provision '{}' has no known provision type ('{}'); its effect is Custom",
                    provision.id, provision.provision_type
                ));
            }

            let effect = Effect::new(effect_type, &provision.text);

            let mut statute = Statute::new(&provision.id, &provision.title, effect);

            // Add conditions. A threshold has no operator in this format, so
            // none is made up: the condition stays text.
            for condition in &provision.conditions {
                let description = match &condition.threshold {
                    Some(threshold) if condition.description.is_empty() => {
                        format!("{}: {threshold}", condition.condition_type)
                    }
                    Some(threshold) => format!(
                        "{} ({}: {threshold})",
                        condition.description, condition.condition_type
                    ),
                    None => condition.description.clone(),
                };
                statute = statute.with_precondition(Condition::Custom { description });
            }

            // Add metadata to parameters
            let metadata = &doc.metadata;
            let values = [
                ("regulation_id", Some(&metadata.regulation_id)),
                ("regulation_title", Some(&metadata.title)),
                ("authority", Some(&metadata.authority)),
                ("provision_type", Some(&provision.provision_type)),
                ("publication_date", metadata.publication_date.as_ref()),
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
            if !provision.sanctions.is_empty() {
                let sanctions = serde_json::Value::from(provision.sanctions.clone());
                statute
                    .effect
                    .parameters
                    .insert("sanctions".to_string(), sanctions.to_string());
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
        source.contains("<RegML")
            || source.contains("<regml")
            || (source.contains("\"metadata\"") && source.contains("\"provisions\""))
    }
}

/// RegML exporter
pub struct RegMLExporter;

impl RegMLExporter {
    /// Creates a new RegML exporter
    pub fn new() -> Self {
        Self
    }
}

impl Default for RegMLExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl RegMLExporter {
    /// [`FormatExporter::export`] with the metadata of the regulation given
    /// beside the statutes, which then need none of it in their parameters.
    pub fn export_with_metadata(
        &self,
        statutes: &[Statute],
        metadata: &RegMLMetadata,
    ) -> InteropResult<(String, ConversionReport)> {
        let mut statutes = report_fields::with_parameters(
            statutes,
            &[
                ("regulation_id", Some(&metadata.regulation_id)),
                ("regulation_title", Some(&metadata.title)),
                ("authority", Some(&metadata.authority)),
                ("publication_date", metadata.publication_date.as_deref()),
                ("effective_date", metadata.effective_date.as_deref()),
            ],
        )?;
        report_fields::set_jurisdiction(&mut statutes, &metadata.jurisdiction)?;
        self.export(&statutes)
    }

    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::RegML);

        let metadata = RegMLMetadata {
            regulation_id: report_fields::of_the_report(statutes, "regulation_id")?,
            title: report_fields::of_the_report(statutes, "regulation_title")?,
            authority: report_fields::of_the_report(statutes, "authority")?,
            jurisdiction: report_fields::jurisdiction(statutes)?,
            publication_date: report_fields::agreed(statutes, "publication_date")?,
            effective_date: report_fields::effective_date(statutes)?,
        };

        let mut provisions = Vec::with_capacity(statutes.len());
        for statute in statutes {
            let provision_type = report_fields::optional(statute, "provision_type")
                .filter(|t| effect_type_of(t).0 == statute.effect.effect_type)
                .map_or_else(
                    || provision_type_of(&statute.effect.effect_type).to_string(),
                    str::to_string,
                );
            let mut conditions = Vec::new();
            for condition in &statute.preconditions {
                let description = match condition {
                    Condition::Custom { description } => description.clone(),
                    other => {
                        condition
                            .check_nesting()
                            .map_err(|e| report_fields::invalid(statute, e))?;
                        report.add_unsupported(format!(
                            "a condition of statute '{}' is written as text",
                            statute.id
                        ));
                        other.to_string()
                    }
                };
                conditions.push(RegMLCondition {
                    description,
                    condition_type: "text".to_string(),
                    threshold: None,
                });
            }
            let sanctions = match report_fields::optional(statute, "sanctions") {
                Some(text) => serde_json::from_str(text).map_err(|e| {
                    report_fields::invalid(statute, format!("'sanctions' is no list: {e}"))
                })?,
                None => Vec::new(),
            };
            provisions.push(RegMLProvision {
                id: statute.id.clone(),
                title: statute.title.clone(),
                text: statute.effect.description.clone(),
                provision_type,
                conditions,
                sanctions,
            });
        }

        let doc = RegMLDocument {
            metadata,
            provisions,
        };

        let json = serde_json::to_string_pretty(&doc).map_err(|e| {
            InteropError::SerializationError(format!("Failed to serialize RegML: {}", e))
        })?;

        report.statutes_converted = statutes.len();
        Ok((json, report))
    }
}

impl FormatExporter for RegMLExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::RegML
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
    fn test_regml_json_import() {
        let source = r#"{
            "metadata": {
                "regulation_id": "REG-2024-001",
                "title": "Data Protection Regulation",
                "authority": "Data Protection Authority",
                "jurisdiction": "EU",
                "publication_date": "2024-01-01",
                "effective_date": "2024-03-01"
            },
            "provisions": [
                {
                    "id": "art-5",
                    "title": "Consent Requirement",
                    "text": "Organizations must obtain explicit consent before processing personal data",
                    "provision_type": "obligation",
                    "conditions": [],
                    "sanctions": ["Fine up to 4% of annual revenue"]
                }
            ]
        }"#;

        let importer = RegMLImporter::new();
        let (statutes, report) = importer.import(source).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].id, "art-5");
        assert_eq!(statutes[0].effect.effect_type, EffectType::Obligation);
    }

    #[test]
    fn test_regml_export() {
        let effect = Effect::new(
            EffectType::Prohibition,
            "Unauthorized data processing is prohibited",
        );

        let mut statute = Statute::new("art-6", "Prohibition of Unauthorized Processing", effect)
            .with_jurisdiction("EU");

        statute
            .effect
            .parameters
            .insert("regulation_id".to_string(), "REG-2024-001".to_string());
        statute
            .effect
            .parameters
            .insert("authority".to_string(), "DPA".to_string());
        statute
            .effect
            .parameters
            .insert("regulation_title".to_string(), "Processing".to_string());
        statute
            .effect
            .parameters
            .insert("provision_type".to_string(), "prohibition".to_string());

        let exporter = RegMLExporter::new();
        let (output, report) = exporter.export(&[statute]).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("art-6"));
        assert!(output.contains("prohibition"));
    }

    #[test]
    fn test_regml_xml_import() {
        let source = r#"
        <RegML>
            <metadata>
                <title>Test Regulation</title>
            </metadata>
            <provision id="p1">
                <text>Must comply with requirements</text>
            </provision>
        </RegML>
        "#;

        let importer = RegMLImporter::new();
        let (statutes, report) = importer.import(source).unwrap();

        assert_eq!(statutes.len(), 1);
        assert_eq!(statutes[0].id, "p1");
        assert_eq!(
            statutes[0].effect.parameters["regulation_title"],
            "Test Regulation"
        );
        // Nothing is made up for what the document does not say.
        assert_eq!(statutes[0].title, "");
        assert_eq!(statutes[0].jurisdiction, None);
        assert_eq!(statutes[0].effect.effect_type, EffectType::Custom);
        assert!(!statutes[0].effect.parameters.contains_key("authority"));
        assert!(report.warnings.iter().any(|w| w.contains("provision type")));
    }

    #[test]
    fn a_document_is_written_back_with_all_it_says() {
        let source = r#"{"metadata": {"regulation_id": "R", "title": "T &amp; C",
            "authority": "A", "jurisdiction": "EU", "publication_date": "2024-01-01",
            "effective_date": null},
          "provisions": [{"id": "p", "title": "P", "text": "x", "provision_type": "Obligation",
            "conditions": [{"description": "the firm is listed", "condition_type": "text",
              "threshold": null}],
            "sanctions": ["a fine"]}]}"#;
        let (statutes, _) = RegMLImporter::new().import(source).unwrap();
        let (output, _) = RegMLExporter::new().export(&statutes).unwrap();
        let original: serde_json::Value = serde_json::from_str(source).unwrap();
        let written: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(original, written);
    }

    #[test]
    fn test_regml_validate() {
        let importer = RegMLImporter::new();

        assert!(importer.validate(r#"<RegML></RegML>"#));
        assert!(importer.validate(r#"{"metadata": {}, "provisions": []}"#));
        assert!(!importer.validate("not regml"));
    }
}
