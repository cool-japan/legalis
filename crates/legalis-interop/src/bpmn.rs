//! BPMN (Business Process Model and Notation) import/export.
//!
//! BPMN is an OMG standard for business process modeling.
//! This module provides conversion between BPMN process models and Legalis statutes.
//!
//! Every activity of a process is a statute. Its preconditions are the
//! conditions on the way from a start event to it; alternative ways are
//! joined with `OR`, the branches that a parallel gateway joins with `AND`.

use crate::xml_write::{self, Ids};
use crate::{ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat};
use legalis_core::Statute;

#[cfg(test)]
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

mod graph;

/// BPMN format importer.
pub struct BpmnImporter;

impl BpmnImporter {
    /// Creates a new BPMN importer.
    pub fn new() -> Self {
        Self
    }
}

impl Default for BpmnImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for BpmnImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Bpmn
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        graph::read(source)
    }

    fn validate(&self, source: &str) -> bool {
        source.trim_start().starts_with('<')
            && (source.contains("bpmn") || source.contains("definitions"))
    }
}

/// BPMN format exporter.
pub struct BpmnExporter;

impl BpmnExporter {
    /// Creates a new BPMN exporter.
    pub fn new() -> Self {
        Self
    }
}

impl Default for BpmnExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl BpmnExporter {
    /// Writes one process for each statute: a start event, a flow that
    /// carries the preconditions, a task for the effect and an end event.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Bpmn);
        let mut ids = Ids::default();
        let mut output = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
             xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
             xmlns:legalis="urn:legalis:bpmn:1"
             id="Definitions_1" targetNamespace="urn:legalis:bpmn:1">
"#,
        );
        ids.id("Definitions_1");

        for statute in statutes {
            let process = ids.id(&statute.id);
            let [start, task, end, first, second] = ["start", "task", "end", "flow1", "flow2"]
                .map(|prefix| ids.id(&format!("{prefix}_{}", statute.id)));
            let title = xml_write::escape(&statute.title)?;
            let description = xml_write::escape(&statute.effect.description)?;
            let original = xml_write::escape(&statute.id)?;
            let effect = xml_write::effect_name(&statute.effect.effect_type);
            let condition = match xml_write::expression(statute)? {
                Some(text) => format!(
                    "\n      <conditionExpression xsi:type=\"tFormalExpression\">{}</conditionExpression>\n    </sequenceFlow>",
                    xml_write::escape(&text)?
                ),
                None => String::new(),
            };
            let close = if condition.is_empty() { "/>" } else { ">" };
            output.push_str(&format!(
                r#"  <process id="{process}" name="{title}" isExecutable="false" legalis:legalisId="{original}">
    <startEvent id="{start}" name="Start"/>
    <userTask id="{task}" name="{description}" legalis:legalisEffect="{effect}"/>
    <endEvent id="{end}" name="End"/>
    <sequenceFlow id="{first}" sourceRef="{start}" targetRef="{task}"{close}{condition}
    <sequenceFlow id="{second}" sourceRef="{task}" targetRef="{end}"/>
  </process>
"#
            ));
        }

        output.push_str("</definitions>\n");

        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for BpmnExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Bpmn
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
    fn test_bpmn_importer_validate() {
        let importer = BpmnImporter::new();

        let valid_bpmn = r#"<?xml version="1.0"?>
<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL">
  <process id="proc1" name="Test Process"/>
</definitions>"#;

        assert!(importer.validate(valid_bpmn));
        assert!(!importer.validate("not xml"));
    }

    #[test]
    fn test_bpmn_import() {
        let importer = BpmnImporter::new();

        let bpmn = r#"<?xml version="1.0"?>
<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL">
  <process id="approval_process" name="Document Approval">
    <startEvent id="start"/>
    <userTask id="review" name="Review Document"/>
    <endEvent id="end"/>
  </process>
</definitions>"#;

        let (statutes, report) = importer.import(bpmn).unwrap();

        assert_eq!(report.source_format, Some(LegalFormat::Bpmn));
        assert!(!statutes.is_empty());
        assert_eq!(statutes[0].id, "approval_process");
        assert_eq!(statutes[0].title, "Document Approval");
    }

    #[test]
    fn test_bpmn_export() {
        let exporter = BpmnExporter::new();

        let statute = Statute::new(
            "test_process",
            "Test Process",
            Effect::new(EffectType::Grant, "execute"),
        );

        let (output, report) = exporter.export(&[statute]).unwrap();

        assert!(output.contains("<?xml"));
        assert!(output.contains("definitions"));
        assert!(output.contains("process"));
        assert!(output.contains(r#"id="test_process""#));
        assert!(output.contains(r#"name="Test Process""#));
        assert!(output.contains("startEvent"));
        assert!(output.contains("userTask"));
        assert!(output.contains("endEvent"));
        assert_eq!(report.statutes_converted, 1);
    }

    #[test]
    fn test_bpmn_roundtrip() {
        let exporter = BpmnExporter::new();
        let importer = BpmnImporter::new();

        let statute = Statute::new(
            "roundtrip_test",
            "Roundtrip Test",
            Effect::new(EffectType::Grant, "process"),
        );

        let (bpmn_output, _) = exporter.export(&[statute]).unwrap();
        let (imported_statutes, _) = importer.import(&bpmn_output).unwrap();

        assert_eq!(imported_statutes.len(), 1);
        assert_eq!(imported_statutes[0].id, "roundtrip_test");
    }

    #[test]
    fn test_bpmn_can_represent() {
        let exporter = BpmnExporter::new();

        let simple_statute = Statute::new("simple", "Simple", Effect::new(EffectType::Grant, "x"));
        let limitations = exporter.can_represent(&simple_statute);
        assert!(limitations.is_empty(), "{limitations:?}");

        // Any number of preconditions is written; an exception has no place.
        let mut complex_statute =
            Statute::new("complex", "Complex", Effect::new(EffectType::Grant, "x"))
                .with_precondition(Condition::Age {
                    operator: ComparisonOp::GreaterOrEqual,
                    value: 18,
                })
                .with_precondition(Condition::Custom {
                    description: "cond1".to_string(),
                });
        assert!(exporter.can_represent(&complex_statute).is_empty());
        complex_statute
            .exceptions
            .push(legalis_core::StatuteException::new(
                "e",
                "except",
                Condition::has_attribute("zexempt"),
            ));

        let limitations = exporter.can_represent(&complex_statute);
        assert!(!limitations.is_empty());
    }
}
