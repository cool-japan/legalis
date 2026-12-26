//! RuleML (Rule Markup Language) import/export.
//!
//! An `Implies` rule of RuleML 1.0 is a statute: the formula of `if` (or
//! `body`) are its preconditions, the atom of `then` (or `head`) is its
//! effect. An atom without a second argument says that the fact holds; with a
//! constant it says that the fact has this value; `eq`, `neq`, `gt`, `geq`,
//! `lt` and `leq` compare a variable with a constant. `Neg` is negation;
//! negation as failure (`Naf`) is not, and is kept as text.

use crate::{ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat};
use legalis_core::Statute;

mod rules;

pub struct RuleMLImporter;
impl RuleMLImporter {
    pub fn new() -> Self {
        Self
    }
}
impl Default for RuleMLImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for RuleMLImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::RuleML
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        rules::read(source)
    }

    fn validate(&self, source: &str) -> bool {
        source.trim_start().starts_with('<') && source.contains("RuleML")
    }
}

pub struct RuleMLExporter;
impl RuleMLExporter {
    pub fn new() -> Self {
        Self
    }
}
impl Default for RuleMLExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl RuleMLExporter {
    /// Writes one `Implies` for each statute: its preconditions as the atoms
    /// of `if`, its effect as the atom of `then`.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::RuleML);
        let mut output = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<RuleML xmlns="http://ruleml.org/spec">
  <Assert>
"#,
        );

        for statute in statutes {
            output.push_str(&rules::write(statute)?);
        }

        output.push_str("  </Assert>\n</RuleML>\n");
        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for RuleMLExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::RuleML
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
    fn test_ruleml_import_export() {
        let importer = RuleMLImporter::new();
        let exporter = RuleMLExporter::new();

        let ruleml =
            r#"<RuleML><Implies><then><Atom><Rel>a</Rel></Atom></then></Implies></RuleML>"#;
        let (statutes, _) = importer.import(ruleml).unwrap();
        assert_eq!(statutes.len(), 1);

        let (output, _) = exporter.export(&statutes).unwrap();
        assert!(output.contains("RuleML"));
    }
}
