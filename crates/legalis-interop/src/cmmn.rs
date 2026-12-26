//! CMMN (Case Management Model and Notation) import/export - OMG standard for case management.
//!
//! Every task and milestone of a case plan is a statute. The entry criteria
//! of its plan item are alternatives; within one sentry the on-parts and the
//! if-part all have to hold. Exit criteria end a task and are no
//! preconditions; the report names them.

use crate::xml_write::{self, Ids};
use crate::{ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat};
use legalis_core::Statute;

mod model;

pub struct CmmnImporter;
impl CmmnImporter {
    pub fn new() -> Self {
        Self
    }
}
impl Default for CmmnImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for CmmnImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Cmmn
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        model::read(source)
    }

    fn validate(&self, source: &str) -> bool {
        source.trim_start().starts_with('<') && (source.contains("cmmn") || source.contains("case"))
    }
}

pub struct CmmnExporter;
impl CmmnExporter {
    pub fn new() -> Self {
        Self
    }
}
impl Default for CmmnExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl CmmnExporter {
    /// Writes one case for each statute: a task for the effect, entered when
    /// the sentry with the preconditions is satisfied.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Cmmn);
        let mut ids = Ids::default();
        let mut output = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="http://www.omg.org/spec/CMMN/20151109/MODEL"
             xmlns:legalis="urn:legalis:cmmn:1"
             id="Definitions_1" targetNamespace="urn:legalis:cmmn:1">
"#,
        );
        ids.id("Definitions_1");

        for statute in statutes {
            let case = ids.id(&statute.id);
            let [plan, item, task, sentry] = ["plan", "item", "task", "sentry"]
                .map(|prefix| ids.id(&format!("{prefix}_{}", statute.id)));
            let title = xml_write::escape(&statute.title)?;
            let description = xml_write::escape(&statute.effect.description)?;
            let original = xml_write::escape(&statute.id)?;
            let effect = xml_write::effect_name(&statute.effect.effect_type);
            let (criterion, guard) = match xml_write::expression(statute)? {
                Some(text) => (
                    format!(
                        "\n        <entryCriterion id=\"{}\" sentryRef=\"{sentry}\"/>\n      ",
                        ids.id(&format!("criterion_{}", statute.id))
                    ),
                    format!(
                        "\n      <sentry id=\"{sentry}\"><ifPart><condition>{}</condition></ifPart></sentry>",
                        xml_write::escape(&text)?
                    ),
                ),
                None => (String::new(), String::new()),
            };
            output.push_str(&format!(
                r#"  <case id="{case}" name="{title}" legalis:legalisId="{original}">
    <casePlanModel id="{plan}">
      <planItem id="{item}" definitionRef="{task}">{criterion}</planItem>{guard}
      <task id="{task}" name="{description}" legalis:legalisEffect="{effect}"/>
    </casePlanModel>
  </case>
"#
            ));
        }

        output.push_str("</definitions>\n");
        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for CmmnExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Cmmn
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
    fn test_cmmn_import_export() {
        let importer = CmmnImporter::new();
        let exporter = CmmnExporter::new();

        let cmmn = r#"<definitions><case id="test" name="Test"/></definitions>"#;
        let (statutes, _) = importer.import(cmmn).unwrap();
        assert_eq!(statutes.len(), 1);

        let (output, _) = exporter.export(&statutes).unwrap();
        assert!(output.contains("case"));
    }
}
