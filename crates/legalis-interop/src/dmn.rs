//! DMN (Decision Model and Notation) import/export - OMG standard for decision modeling.
//!
//! A statute is a decision with a decision table of one rule: its conditions
//! are the inputs, its effect and the parameters of the effect the outputs.
//! Conditions are written in FEEL, the expression language of DMN. In the
//! other direction every rule of a decision table becomes a statute, with
//! the outputs as parameters of its effect.
//!
//! What DMN has no place for - the id, the version, the validity dates and
//! the like - is in extension elements that the importer reads back and other
//! tools ignore. Conditions that FEEL cannot say (a described circumstance, a
//! region, a relationship) are inputs with a yes or no answer and the text of
//! the condition as their description.

use crate::{ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, loss};
use legalis_core::Statute;

mod export;
mod feel;
mod import;
#[cfg(test)]
mod tests;

/// The namespace of DMN 1.3.
const MODEL: &str = "https://www.omg.org/spec/DMN/20191111/MODEL/";
/// The namespace of the extension elements. The number is the version of
/// their form.
const EXTENSION: &str = "urn:legalis:dmn:1";
/// The input that [`legalis_core::Condition::DateRange`] is about.
const EVALUATION_DATE: &str = "evaluation date";
/// The input that [`legalis_core::Condition::Duration`] is about.
const ELAPSED_PERIOD: &str = "elapsed period";
/// Begins the inputs that [`legalis_core::Condition::Percentage`] is about.
const PERCENTAGE_OF: &str = "percentage of ";

/// DMN importer: decision tables with FEEL conditions. The report names
/// everything that is not understood.
pub struct DmnImporter;
impl DmnImporter {
    pub fn new() -> Self {
        Self
    }
}
impl Default for DmnImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for DmnImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Dmn
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        import::read(source)
    }

    fn validate(&self, source: &str) -> bool {
        source.trim_start().starts_with('<')
            && (source.contains("dmn") || source.contains("decision"))
    }
}

/// DMN 1.3 exporter.
pub struct DmnExporter;
impl DmnExporter {
    pub fn new() -> Self {
        Self
    }
}
impl Default for DmnExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for DmnExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Dmn
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        loss::with_report(statutes, self.format(), export::write)
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        loss::unrepresented(statute, self.format(), export::write)
    }
}
