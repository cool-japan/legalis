//! FORMEX format support.
//!
//! FORMEX (Formalized Exchange of Electronic Publications) is the EU's standard
//! for publishing in the Official Journal of the European Union.
//!
//! Format characteristics:
//! - XML-based structure for EU official documents
//! - Structured sections, articles, and paragraphs
//! - Multilingual support
//! - Publication metadata
//! - Citation and reference system
//!
//! Reference: <https://op.europa.eu/en/web/eu-vocabularies/formex>

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, prose, xml_tree,
};
use legalis_core::{Effect, EffectType, Statute};
use quick_xml::escape::escape;

/// What an article says: of the sentence that the exporter writes the effect,
/// else the whole content.
fn statement(content: &str) -> &str {
    let sentence = content
        .strip_prefix("The party ")
        .and_then(|rest| rest.strip_suffix('.'))
        .filter(|rest| !rest.contains(". "));
    let verbs = [
        "may ",
        "shall not ",
        "shall transfer ",
        "shall change ",
        "shall apply ",
        "shall ",
    ];
    sentence
        .and_then(|rest| verbs.iter().find_map(|verb| rest.strip_prefix(verb)))
        .unwrap_or(content)
}

/// FORMEX format importer.
pub struct FormexImporter;

impl FormexImporter {
    /// Creates a new FORMEX importer.
    pub fn new() -> Self {
        Self
    }

    /// Number, title and content of every article.
    fn extract_articles(
        source: &str,
        before: usize,
    ) -> InteropResult<Vec<(String, String, String)>> {
        let document = xml_tree::read(source)?;
        Ok(document
            .find_all(&["ARTICLE"])
            .into_iter()
            .enumerate()
            .map(|(n, article)| {
                let number = article
                    .text_of("NO.P")
                    .unwrap_or_else(|| (before + n + 1).to_string());
                let title = article.text_of("TITRE").unwrap_or_default();
                // Paragraphs, points and all: every text that is not one of
                // the two above.
                let content = article.text_without(&["NO.P", "TITRE"]);
                (number, title, content)
            })
            .collect())
    }

    fn article_to_statute(
        &self,
        number: &str,
        title: &str,
        content: &str,
        report: &mut ConversionReport,
    ) -> Statute {
        let conditions = prose::conditions(content, report);

        let statute_id = format!(
            "article-{}",
            number
                .to_lowercase()
                .replace(|c: char| !c.is_alphanumeric(), "-")
        );

        let statute_title = if title.is_empty() {
            format!("Article {}", number)
        } else {
            format!("Article {} - {}", number, title)
        };

        let effect_type = prose::modality(content, &format!("'{statute_title}'"), report);

        let mut effect = Effect::new(effect_type, statement(content));
        effect
            .parameters
            .insert("content".to_string(), content.to_string());
        effect
            .parameters
            .insert("article_number".to_string(), number.to_string());

        let mut statute = Statute::new(&statute_id, &statute_title, effect);

        for condition in conditions {
            statute = statute.with_precondition(condition);
        }

        statute
    }

    /// Reads a part of a document, after a number of records.
    pub(crate) fn import_from(
        &self,
        source: &str,
        before: usize,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Formex, LegalFormat::Legalis);

        let articles = Self::extract_articles(source, before)?;

        let mut statutes = Vec::new();

        for (number, title, content) in articles {
            let statute = self.article_to_statute(&number, &title, &content, &mut report);
            statutes.push(statute);
        }

        report.statutes_converted = statutes.len();

        if statutes.is_empty() {
            report.add_warning("No valid FORMEX articles found");
        }

        Ok((statutes, report))
    }
}

impl Default for FormexImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for FormexImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Formex
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (statutes, report) = self.import_from(source, 0)?;
        if statutes.is_empty() {
            crate::check_marks(self, source)?;
        }
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // FORMEX documents contain specific XML tags
        source.contains("<ARTICLE") || source.contains("<ACT") || source.contains("<FORMEX")
    }
}

/// FORMEX format exporter.
pub struct FormexExporter;

impl FormexExporter {
    /// Creates a new FORMEX exporter.
    pub fn new() -> Self {
        Self
    }

    fn statute_to_article(&self, statute: &Statute, number: usize) -> String {
        let mut xml = String::new();

        xml.push_str("<ARTICLE>\n");

        // Article number
        xml.push_str(&format!("  <NO.P>{}</NO.P>\n", number));

        // Title
        xml.push_str(&format!(
            "  <TITRE>{}</TITRE>\n",
            escape(statute.title.as_str())
        ));

        // Content
        let content = statute
            .effect
            .parameters
            .get("content")
            .cloned()
            .unwrap_or_else(|| {
                let effect_verb = match statute.effect.effect_type {
                    EffectType::Grant => "may",
                    EffectType::Obligation => "shall",
                    EffectType::Prohibition => "shall not",
                    EffectType::Revoke => "void",
                    EffectType::MonetaryTransfer => "shall transfer",
                    EffectType::StatusChange => "shall change",
                    EffectType::Custom => "shall apply",
                };
                format!("The party {} {}.", effect_verb, statute.effect.description)
            });

        xml.push_str(&format!(
            "  <ALINEA>{}</ALINEA>\n",
            escape(content.as_str())
        ));

        xml.push_str("</ARTICLE>\n");

        xml
    }
}

impl Default for FormexExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormexExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Formex);
        let mut output = String::new();

        // FORMEX document structure
        output.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        output.push_str("<FORMEX>\n");
        output.push_str("  <ACT>\n");
        output.push_str("    <ENACTING.TERMS>\n");

        for (i, statute) in statutes.iter().enumerate() {
            prose::report_effect(statute, &mut report);
            output.push_str(&format!(
                "      {}",
                self.statute_to_article(statute, i + 1)
            ));
        }

        output.push_str("    </ENACTING.TERMS>\n");
        output.push_str("  </ACT>\n");
        output.push_str("</FORMEX>\n");

        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for FormexExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Formex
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
    fn test_formex_import_simple() {
        let importer = FormexImporter::new();

        let source = r#"<FORMEX>
  <ACT>
    <ENACTING.TERMS>
      <ARTICLE>
        <NO.P>1</NO.P>
        <TITRE>Scope</TITRE>
        <ALINEA>This regulation shall apply to all Member States.</ALINEA>
      </ARTICLE>
    </ENACTING.TERMS>
  </ACT>
</FORMEX>"#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
        assert!(statutes[0].title.contains("Article 1"));
    }

    #[test]
    fn test_formex_export_simple() {
        let exporter = FormexExporter::new();

        let mut effect = Effect::new(EffectType::Obligation, "comply with regulation");
        effect.parameters.insert(
            "content".to_string(),
            "Member States shall ensure compliance.".to_string(),
        );

        let statute = Statute::new("article-1", "Article 1 - Compliance", effect);

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("<FORMEX>"));
        assert!(output.contains("<ARTICLE>"));
        assert!(output.contains("<NO.P>1</NO.P>"));
    }

    #[test]
    fn test_formex_validate() {
        let importer = FormexImporter::new();

        assert!(importer.validate("<FORMEX><ACT></ACT></FORMEX>"));
        assert!(importer.validate("<ARTICLE><NO.P>1</NO.P></ARTICLE>"));
        assert!(!importer.validate("plain text"));
    }

    #[test]
    fn test_formex_roundtrip() {
        let importer = FormexImporter::new();
        let exporter = FormexExporter::new();

        let effect = Effect::new(EffectType::Grant, "access rights");
        let statute = Statute::new("article-1", "Article 1", effect);

        let (exported, _) = exporter.export(&[statute]).unwrap();
        let (imported, _) = importer.import(&exported).unwrap();

        assert_eq!(imported.len(), 1);
        assert!(imported[0].title.contains("Article 1"));
    }

    #[test]
    fn an_article_comes_back_with_its_duty() {
        let own = Statute::new(
            "ban",
            "Sales",
            Effect::new(EffectType::Prohibition, "sell alcohol"),
        );
        let (text, _) = FormexExporter::new().export(&[own]).unwrap();
        let (read, _) = FormexImporter::new().import(&text).unwrap();
        assert_eq!(read[0].effect.effect_type, EffectType::Prohibition);
        assert_eq!(read[0].effect.description, "sell alcohol");
    }
}
