//! LegalRuleML format support.
//!
//! LegalRuleML is an OASIS standard for representing legal rules and norms in XML.
//! It provides a standardized way to express legal reasoning, precedents, and rules.
//!
//! Key features:
//! - Rule-based representation with premises and conclusions
//! - Support for defeasible and strict rules
//! - Legal authority and source tracking
//! - Temporal validity expressions

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    condition_expr, prose, xml_tree,
};
use legalis_core::{Effect, EffectType, Statute};
use quick_xml::Writer;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use std::io::Cursor;

/// Rule type in LegalRuleML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleType {
    /// Strict rule (always applies)
    Strict,
    /// Defeasible rule (can be overridden)
    Defeasible,
    /// Constitutive rule (defines concepts)
    Constitutive,
}

impl RuleType {
    /// Converts to LegalRuleML attribute value.
    pub fn to_lrml(&self) -> &'static str {
        match self {
            RuleType::Strict => "strict",
            RuleType::Defeasible => "defeasible",
            RuleType::Constitutive => "constitutive",
        }
    }

    /// Parses from LegalRuleML attribute.
    pub fn from_lrml(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "strict" => Some(RuleType::Strict),
            "defeasible" => Some(RuleType::Defeasible),
            "constitutive" => Some(RuleType::Constitutive),
            _ => None,
        }
    }
}

/// LegalRuleML format importer.
pub struct LegalRuleMLImporter {
    /// Whether to preserve metadata
    preserve_metadata: bool,
}

impl LegalRuleMLImporter {
    /// Creates a new LegalRuleML importer.
    pub fn new() -> Self {
        Self {
            preserve_metadata: true,
        }
    }

    /// Sets whether to preserve metadata.
    pub fn with_metadata(mut self, preserve: bool) -> Self {
        self.preserve_metadata = preserve;
        self
    }

    /// Parses a LegalRuleML document, or a part of it after `before` rules,
    /// and extracts statutes.
    fn parse_document(
        &self,
        source: &str,
        before: usize,
        report: &mut ConversionReport,
    ) -> InteropResult<Vec<Statute>> {
        let document = xml_tree::read(source)?;
        let mut statutes = Vec::new();
        for rule in document.find_all(&["Rule", "LegalRule"]) {
            let id = match rule.attribute("key").or_else(|| rule.attribute("id")) {
                Some(id) => id.to_lowercase().replace(['_', ' ', ':'], "-"),
                None => format!("lrml-{}", before + statutes.len() + 1),
            };
            let title = rule
                .text_of("Name")
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("Rule {}", before + statutes.len() + 1));
            let conclusion = rule
                .text_of("Conclusion")
                .or_else(|| rule.text_of("then"))
                .filter(|text| !text.is_empty());

            // All premises have to hold. An `if` without them is one.
            let mut premises = rule.find_all(&["Premise"]);
            for body in rule.find_all(&["if"]) {
                if body.find_all(&["Premise"]).is_empty() {
                    premises.push(body);
                } else if !body.text_without(&["Premise"]).is_empty() {
                    report.add_unsupported(format!(
                        "text beside the premises of rule '{id}': {}",
                        body.text_without(&["Premise"])
                    ));
                }
            }
            let effect_type = match &conclusion {
                Some(text) => prose::effect(text, &format!("the conclusion of '{id}'"), report),
                None => {
                    report.add_unsupported(format!("rule '{id}' has no conclusion"));
                    EffectType::Grant
                }
            };
            let effect = Effect::new(effect_type, conclusion.as_deref().unwrap_or(&title));
            let mut statute = Statute::new(&id, &title, effect);
            for premise in premises {
                let text = premise.text();
                if !text.is_empty() {
                    statute
                        .preconditions
                        .extend(prose::expression(&text, report));
                }
            }
            statutes.push(statute);
        }
        Ok(statutes)
    }

    /// Reads a part of a document, after a number of statutes.
    pub(crate) fn import_from(
        &self,
        source: &str,
        before: usize,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::LegalRuleML, LegalFormat::Legalis);

        let statutes = self.parse_document(source, before, &mut report)?;

        // Note unsupported features
        if source.contains("<override") || source.contains("<overrides") {
            report.add_unsupported("LegalRuleML override relationships");
        }
        if source.contains("<authority") {
            report.add_unsupported("LegalRuleML authority metadata");
        }
        if source.contains("<temporal") {
            report.add_unsupported("LegalRuleML temporal validity");
        }

        report.statutes_converted = statutes.len();
        Ok((statutes, report))
    }
}

impl Default for LegalRuleMLImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for LegalRuleMLImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::LegalRuleML
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (statutes, report) = self.import_from(source, 0)?;
        if statutes.is_empty() {
            return Err(InteropError::ParseError(
                "No valid LegalRuleML rules found".to_string(),
            ));
        }
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("<LegalRuleML")
            || source.contains("<legalruleml")
            || (source.contains("<Rule") && source.contains("<Premise"))
    }
}

/// LegalRuleML format exporter.
pub struct LegalRuleMLExporter {
    /// Default rule type
    default_rule_type: RuleType,
    /// Include metadata
    include_metadata: bool,
}

impl LegalRuleMLExporter {
    /// Creates a new LegalRuleML exporter.
    pub fn new() -> Self {
        Self {
            default_rule_type: RuleType::Strict,
            include_metadata: true,
        }
    }

    /// Sets the default rule type.
    pub fn with_rule_type(mut self, rule_type: RuleType) -> Self {
        self.default_rule_type = rule_type;
        self
    }

    /// Sets whether to include metadata.
    pub fn with_metadata(mut self, include: bool) -> Self {
        self.include_metadata = include;
        self
    }
}

impl Default for LegalRuleMLExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl LegalRuleMLExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::LegalRuleML);
        let mut writer = Writer::new(Cursor::new(Vec::new()));

        // XML declaration
        writer
            .write_event(Event::Decl(quick_xml::events::BytesDecl::new(
                "1.0",
                Some("UTF-8"),
                None,
            )))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Root element
        let mut root = BytesStart::new("legalruleml");
        root.push_attribute(("xmlns", "http://docs.oasis-open.org/legalruleml/ns/v1.0/"));
        root.push_attribute(("xmlns:ruleml", "http://ruleml.org/spec"));
        writer
            .write_event(Event::Start(root))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Statements section
        writer
            .write_event(Event::Start(BytesStart::new("Statements")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Convert each statute to a rule
        for statute in statutes {
            let mut rule = BytesStart::new("LegalRule");
            rule.push_attribute(("key", statute.id.as_str()));
            rule.push_attribute(("type", self.default_rule_type.to_lrml()));
            writer
                .write_event(Event::Start(rule))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Rule name
            writer
                .write_event(Event::Start(BytesStart::new("Name")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            writer
                .write_event(Event::Text(BytesText::new(&statute.title)))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            writer
                .write_event(Event::End(BytesEnd::new("Name")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Premises (conditions)
            if !statute.preconditions.is_empty() {
                writer
                    .write_event(Event::Start(BytesStart::new("if")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                for condition in &statute.preconditions {
                    writer
                        .write_event(Event::Start(BytesStart::new("Premise")))
                        .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                    let written = condition_expr::write(condition)?;
                    for text in written.as_text {
                        report.add_unsupported(format!("Condition type: {text}"));
                    }
                    let premise_text = written.text;
                    writer
                        .write_event(Event::Text(BytesText::new(&premise_text)))
                        .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                    writer
                        .write_event(Event::End(BytesEnd::new("Premise")))
                        .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                }

                writer
                    .write_event(Event::End(BytesEnd::new("if")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            }

            // Conclusion (effect)
            writer
                .write_event(Event::Start(BytesStart::new("then")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            writer
                .write_event(Event::Start(BytesStart::new("Conclusion")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            let conclusion_text = format!(
                "{}: {}",
                statute.effect.effect_type, statute.effect.description
            );
            writer
                .write_event(Event::Text(BytesText::new(&conclusion_text)))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            writer
                .write_event(Event::End(BytesEnd::new("Conclusion")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            writer
                .write_event(Event::End(BytesEnd::new("then")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Discretion as metadata
            if let Some(ref discretion) = statute.discretion_logic {
                report.add_warning(format!(
                    "Discretion '{}' added as remark element",
                    discretion
                ));

                writer
                    .write_event(Event::Start(BytesStart::new("Remark")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                writer
                    .write_event(Event::Text(BytesText::new(&format!(
                        "DISCRETION: {}",
                        discretion
                    ))))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                writer
                    .write_event(Event::End(BytesEnd::new("Remark")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            }

            writer
                .write_event(Event::End(BytesEnd::new("LegalRule")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            report.statutes_converted += 1;
        }

        // Close Statements
        writer
            .write_event(Event::End(BytesEnd::new("Statements")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Close root
        writer
            .write_event(Event::End(BytesEnd::new("legalruleml")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        let output = String::from_utf8(writer.into_inner().into_inner())
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        Ok((output, report))
    }
}

impl FormatExporter for LegalRuleMLExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::LegalRuleML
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
    use legalis_core::{ComparisonOp, Condition};

    #[test]
    fn test_rule_type_conversion() {
        assert_eq!(RuleType::Strict.to_lrml(), "strict");
        assert_eq!(RuleType::Defeasible.to_lrml(), "defeasible");
        assert_eq!(RuleType::from_lrml("strict"), Some(RuleType::Strict));
        assert_eq!(
            RuleType::from_lrml("defeasible"),
            Some(RuleType::Defeasible)
        );
    }

    #[test]
    fn test_legalruleml_importer_validate() {
        let importer = LegalRuleMLImporter::new();
        assert!(importer.validate("<LegalRuleML><Rule></Rule></LegalRuleML>"));
        assert!(importer.validate("<Rule><Premise>test</Premise></Rule>"));
        assert!(!importer.validate("STATUTE foo: \"bar\" {}"));
    }

    #[test]
    fn test_legalruleml_import_basic() {
        let importer = LegalRuleMLImporter::new();
        let source = r#"
        <legalruleml xmlns="http://docs.oasis-open.org/legalruleml/ns/v1.0/">
            <Statements>
                <LegalRule key="rule1" type="strict">
                    <Name>Adult Rights Rule</Name>
                    <if>
                        <Premise>age >= 18</Premise>
                    </if>
                    <then>
                        <Conclusion>Person has full legal capacity</Conclusion>
                    </then>
                </LegalRule>
            </Statements>
        </legalruleml>
        "#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(statutes.len(), 1);
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].id, "rule1");
        assert_eq!(statutes[0].title, "Adult Rights Rule");
    }

    #[test]
    fn test_legalruleml_exporter_basic() {
        let exporter = LegalRuleMLExporter::new();
        let statute = Statute::new(
            "voting-rights",
            "Voting Rights Rule",
            Effect::new(EffectType::Grant, "Right to vote"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        let (output, report) = exporter.export(&[statute]).unwrap();

        assert!(output.contains("<legalruleml"));
        assert!(output.contains("Voting Rights Rule"));
        assert!(output.contains("age"));
        assert!(output.contains("18"));
        assert_eq!(report.statutes_converted, 1);
    }

    #[test]
    fn test_legalruleml_roundtrip() {
        let exporter = LegalRuleMLExporter::new();
        let importer = LegalRuleMLImporter::new();

        let statute = Statute::new(
            "test-rule",
            "Test Legal Rule",
            Effect::new(EffectType::Grant, "Test effect"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 21,
        });

        // Export
        let (xml_output, _) = exporter.export(&[statute]).unwrap();

        // Import back
        let (imported, _) = importer.import(&xml_output).unwrap();

        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].title, "Test Legal Rule");
        assert_eq!(imported[0].preconditions.len(), 1);
    }

    #[test]
    fn test_legalruleml_multiple_premises() {
        let exporter = LegalRuleMLExporter::new();
        let statute = Statute::new(
            "multi-cond",
            "Multi Condition Rule",
            Effect::new(EffectType::Grant, "Grant"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        })
        .with_precondition(Condition::Income {
            operator: ComparisonOp::LessThan,
            value: 50000,
        });

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("<Premise>age"));
        assert!(output.contains("<Premise>income"));
    }
}
