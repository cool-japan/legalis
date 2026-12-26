//! SBVR (Semantics of Business Vocabulary and Business Rules) import/export - OMG standard.
//!
//! Read are rule statements in SBVR Structured English that open with a
//! modal keyword: `It is obligatory that` (obligation), `It is prohibited
//! that` (prohibition), `It is permitted that` (permission) and their
//! negations. `necessary`, `possible` and `impossible` are alethic and say
//! nothing about duties; they become custom effects. A clause after `if`,
//! `only if` or `unless` is the condition.

use crate::{ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat};
use legalis_core::Statute;

mod rules;

pub struct SbvrImporter;
impl SbvrImporter {
    pub fn new() -> Self {
        Self
    }
}
impl Default for SbvrImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for SbvrImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Sbvr
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        rules::read(source)
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("sbvr") || rules::has_rule(source)
    }
}

pub struct SbvrExporter;
impl SbvrExporter {
    pub fn new() -> Self {
        Self
    }
}
impl Default for SbvrExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl SbvrExporter {
    /// Writes one rule statement for each statute, one paragraph each.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Sbvr);
        let mut output = String::from("SBVR Business Vocabulary and Rules\n\n");

        for statute in statutes {
            output.push_str(&rules::write(statute)?);
            output.push_str("\n\n");
        }

        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for SbvrExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Sbvr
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
    fn test_sbvr_import_export() {
        let importer = SbvrImporter::new();
        let exporter = SbvrExporter::new();

        let sbvr = "It is obligatory that users verify their identity";
        let (statutes, _) = importer.import(sbvr).unwrap();
        assert_eq!(statutes.len(), 1);

        let (output, _) = exporter.export(&statutes).unwrap();
        assert!(output.contains("SBVR"));
    }
}
