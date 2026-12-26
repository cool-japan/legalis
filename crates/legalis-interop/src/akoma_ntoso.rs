//! Akoma Ntoso format support.
//!
//! Akoma Ntoso (Architecture for Knowledge-Oriented Management of African
//! Normative Texts using Open Standards and Ontologies) is an XML standard
//! for legislative and parliamentary documents.
//!
//! Key features:
//! - Hierarchical document structure (act, bill, section, article)
//! - Semantic markup for legal concepts
//! - Metadata and identification system
//! - Multi-language support

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    condition_expr::excerpt, prose, xml_tree,
};
use legalis_core::{Condition, Effect, Statute};
use quick_xml::Writer;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use std::io::Cursor;

/// Akoma Ntoso format importer.
pub struct AkomaNtosoImporter {
    /// Whether to preserve metadata
    preserve_metadata: bool,
}

impl AkomaNtosoImporter {
    /// Creates a new Akoma Ntoso importer.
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

    /// Reads a part of a document, after a number of statutes.
    pub(crate) fn import_from(
        &self,
        source: &str,
        before: usize,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::AkomaNtoso, LegalFormat::Legalis);

        let statutes = provisions(source, "akn", before, &mut report)?;

        // Note unsupported features
        if source.contains("<condition") {
            report.add_unsupported("Akoma Ntoso condition elements");
        }
        if source.contains("<temporal") {
            report.add_unsupported("Akoma Ntoso temporal groups");
        }
        if source.contains("<lifecycle") {
            report.add_unsupported("Akoma Ntoso lifecycle events");
        }

        report.statutes_converted = statutes.len();
        Ok((statutes, report))
    }
}

/// The provisions of a document in the Akoma Ntoso vocabulary, which
/// LegalDocML shares: each article or section, or other numbered unit
/// outside of one, with all its text. `before` is the number of provisions
/// in the parts of the document that were read earlier.
pub(crate) fn provisions(
    source: &str,
    id_prefix: &str,
    before: usize,
    report: &mut ConversionReport,
) -> InteropResult<Vec<Statute>> {
    let document = xml_tree::read(source)?;
    let mut statutes = Vec::new();
    // A section made of articles is a chapter of them.
    let mut units = Vec::new();
    let mut open = document.find_all(&UNITS);
    open.reverse();
    while let Some(unit) = open.pop() {
        let mut inner = unit.find_all(&["article", "section"]);
        if inner.is_empty() {
            units.push(unit);
        } else {
            let own = unit.text_without(&["article", "section", "heading", "title", "num"]);
            if !own.is_empty() {
                report.add_unsupported(format!("text beside the provisions: {}", excerpt(&own)));
            }
            inner.reverse();
            open.extend(inner);
        }
    }
    for unit in units {
        let heading = unit
            .text_of("heading")
            .or_else(|| unit.text_of("title"))
            .unwrap_or_default();
        let content = unit.text_without(&["heading", "title", "num"]);
        if heading.is_empty() && content.is_empty() {
            continue;
        }
        let n = before + statutes.len() + 1;
        let id = match ["eId", "GUID", "id"].iter().find_map(|a| unit.attribute(a)) {
            Some(id) => id.to_lowercase().replace(['_', ' '], "-"),
            None => match unit.text_of("num") {
                Some(num) => num.to_lowercase().replace(['.', ' '], "-"),
                None => format!("{id_prefix}-{n}"),
            },
        };
        let title = if heading.is_empty() {
            format!("Article {n}")
        } else {
            heading
        };
        // The exporter states the effect in a paragraph of its own.
        let stated = unit.find_all(&["p"]).into_iter().rev();
        let effect_type = stated
            .filter_map(|p| prose::stated_effect(&p.text()))
            .next()
            .unwrap_or_else(|| prose::modality(&content, &format!("provision '{id}'"), report));
        let conditions = prose::conditions(&content, report);
        let description = if content.is_empty() { &title } else { &content };
        let mut statute = Statute::new(&id, &title, Effect::new(effect_type, description));
        statute.preconditions = conditions;
        statutes.push(statute);
    }
    Ok(statutes)
}

const UNITS: [&str; 4] = ["article", "section", "rule", "paragraph"];

impl Default for AkomaNtosoImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for AkomaNtosoImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::AkomaNtoso
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (statutes, report) = self.import_from(source, 0)?;
        if statutes.is_empty() {
            return Err(InteropError::ParseError(
                "No valid Akoma Ntoso articles/sections found".to_string(),
            ));
        }
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("<akomaNtoso") || source.contains("<act") || source.contains("<bill")
    }
}

/// Akoma Ntoso format exporter.
pub struct AkomaNtosoExporter {
    /// Document type (act, bill, etc.)
    doc_type: String,
    /// Country code for the document
    country: String,
}

impl AkomaNtosoExporter {
    /// Creates a new Akoma Ntoso exporter.
    pub fn new() -> Self {
        Self {
            doc_type: "act".to_string(),
            country: "un".to_string(),
        }
    }

    /// Sets the document type.
    pub fn with_doc_type(mut self, doc_type: impl Into<String>) -> Self {
        self.doc_type = doc_type.into();
        self
    }

    /// Sets the country code.
    pub fn with_country(mut self, country: impl Into<String>) -> Self {
        self.country = country.into();
        self
    }

    /// Converts a condition to Akoma Ntoso comment format.
    fn condition_to_comment(condition: &Condition) -> String {
        match condition {
            Condition::Age { operator, value } => {
                format!("Age {} {}", operator, value)
            }
            Condition::Income { operator, value } => {
                format!("Income {} {}", operator, value)
            }
            Condition::And(left, right) => {
                let l = Self::condition_to_comment(left);
                let r = Self::condition_to_comment(right);
                format!("{} AND {}", l, r)
            }
            Condition::Or(left, right) => {
                let l = Self::condition_to_comment(left);
                let r = Self::condition_to_comment(right);
                format!("{} OR {}", l, r)
            }
            Condition::Not(inner) => {
                let i = Self::condition_to_comment(inner);
                format!("NOT {}", i)
            }
            Condition::AttributeEquals { key, value } => {
                format!("{} = {}", key, value)
            }
            Condition::HasAttribute { key } => {
                format!("{} exists", key)
            }
            _ => format!("{:?}", condition),
        }
    }
}

impl Default for AkomaNtosoExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl AkomaNtosoExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::AkomaNtoso);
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
        let mut root = BytesStart::new("akomaNtoso");
        root.push_attribute(("xmlns", "http://docs.oasis-open.org/legaldocml/ns/akn/3.0"));
        writer
            .write_event(Event::Start(root))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Document type element (act, bill, etc.)
        let doc_start = BytesStart::new(self.doc_type.as_str());
        writer
            .write_event(Event::Start(doc_start))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Meta section
        writer
            .write_event(Event::Start(BytesStart::new("meta")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Identification
        let mut ident = BytesStart::new("identification");
        ident.push_attribute(("source", "#legalis"));
        writer
            .write_event(Event::Start(ident))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // FRBRWork
        writer
            .write_event(Event::Start(BytesStart::new("FRBRWork")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        let mut frbrthis = BytesStart::new("FRBRthis");
        frbrthis.push_attribute((
            "value",
            format!("/akn/{}/{}/main", self.country, self.doc_type).as_str(),
        ));
        writer
            .write_event(Event::Empty(frbrthis))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        let mut frbrcountry = BytesStart::new("FRBRcountry");
        frbrcountry.push_attribute(("value", self.country.as_str()));
        writer
            .write_event(Event::Empty(frbrcountry))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        writer
            .write_event(Event::End(BytesEnd::new("FRBRWork")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        writer
            .write_event(Event::End(BytesEnd::new("identification")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        writer
            .write_event(Event::End(BytesEnd::new("meta")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Body section
        writer
            .write_event(Event::Start(BytesStart::new("body")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Convert each statute to an article
        for (i, statute) in statutes.iter().enumerate() {
            let mut article = BytesStart::new("article");
            article.push_attribute(("eId", statute.id.as_str()));
            writer
                .write_event(Event::Start(article))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Article number
            writer
                .write_event(Event::Start(BytesStart::new("num")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            writer
                .write_event(Event::Text(BytesText::new(&format!("Article {}", i + 1))))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            writer
                .write_event(Event::End(BytesEnd::new("num")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Heading (title)
            writer
                .write_event(Event::Start(BytesStart::new("heading")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            writer
                .write_event(Event::Text(BytesText::new(&statute.title)))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            writer
                .write_event(Event::End(BytesEnd::new("heading")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Content paragraph with conditions
            if !statute.preconditions.is_empty() {
                let mut para = BytesStart::new("paragraph");
                para.push_attribute(("eId", format!("{}_para1", statute.id).as_str()));
                writer
                    .write_event(Event::Start(para))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                writer
                    .write_event(Event::Start(BytesStart::new("content")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                writer
                    .write_event(Event::Start(BytesStart::new("p")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                let conditions: Vec<String> = statute
                    .preconditions
                    .iter()
                    .map(Self::condition_to_comment)
                    .collect();

                let condition_text = format!("When: {}", conditions.join(" AND "));
                writer
                    .write_event(Event::Text(BytesText::new(&condition_text)))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                writer
                    .write_event(Event::End(BytesEnd::new("p")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                writer
                    .write_event(Event::End(BytesEnd::new("content")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                writer
                    .write_event(Event::End(BytesEnd::new("paragraph")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            }

            // Effect paragraph
            let mut effect_para = BytesStart::new("paragraph");
            effect_para.push_attribute(("eId", format!("{}_effect", statute.id).as_str()));
            writer
                .write_event(Event::Start(effect_para))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            writer
                .write_event(Event::Start(BytesStart::new("content")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            writer
                .write_event(Event::Start(BytesStart::new("p")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            let effect_text = format!(
                "Effect: {} - {}",
                statute.effect.effect_type, statute.effect.description
            );
            writer
                .write_event(Event::Text(BytesText::new(&effect_text)))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            writer
                .write_event(Event::End(BytesEnd::new("p")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            writer
                .write_event(Event::End(BytesEnd::new("content")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            writer
                .write_event(Event::End(BytesEnd::new("paragraph")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Discretion note if present
            if let Some(ref discretion) = statute.discretion_logic {
                report.add_warning(format!(
                    "Discretion '{}' added as remark element",
                    discretion
                ));

                let mut remark = BytesStart::new("remark");
                remark.push_attribute(("type", "discretion"));
                writer
                    .write_event(Event::Start(remark))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                writer
                    .write_event(Event::Text(BytesText::new(discretion)))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                writer
                    .write_event(Event::End(BytesEnd::new("remark")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            }

            writer
                .write_event(Event::End(BytesEnd::new("article")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            report.statutes_converted += 1;
        }

        // Close body
        writer
            .write_event(Event::End(BytesEnd::new("body")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Close document type
        writer
            .write_event(Event::End(BytesEnd::new(&self.doc_type)))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Close root
        writer
            .write_event(Event::End(BytesEnd::new("akomaNtoso")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        let output = String::from_utf8(writer.into_inner().into_inner())
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        Ok((output, report))
    }
}

impl FormatExporter for AkomaNtosoExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::AkomaNtoso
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
    use legalis_core::EffectType;

    #[test]
    fn test_akoma_ntoso_importer_validate() {
        let importer = AkomaNtosoImporter::new();
        assert!(importer.validate("<akomaNtoso><act></act></akomaNtoso>"));
        assert!(importer.validate("<act name=\"test\"></act>"));
        assert!(!importer.validate("STATUTE foo: \"bar\" {}"));
    }

    #[test]
    fn test_akoma_ntoso_import_basic() {
        let importer = AkomaNtosoImporter::new();
        let source = r#"
        <akomaNtoso xmlns="http://docs.oasis-open.org/legaldocml/ns/akn/3.0">
            <act>
                <body>
                    <article eId="art_1">
                        <num>Article 1</num>
                        <heading>Adult Rights</heading>
                        <paragraph>
                            <content>
                                <p>Any person aged 18 or older has full legal capacity.</p>
                            </content>
                        </paragraph>
                    </article>
                </body>
            </act>
        </akomaNtoso>
        "#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(statutes.len(), 1);
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].id, "art-1");
        assert_eq!(statutes[0].title, "Adult Rights");
    }

    #[test]
    fn test_akoma_ntoso_import_multiple_articles() {
        let importer = AkomaNtosoImporter::new();
        let source = r#"
        <akomaNtoso>
            <act>
                <body>
                    <article eId="art_1">
                        <heading>First Article</heading>
                    </article>
                    <article eId="art_2">
                        <heading>Second Article</heading>
                    </article>
                </body>
            </act>
        </akomaNtoso>
        "#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(statutes.len(), 2);
        assert_eq!(report.statutes_converted, 2);
    }

    #[test]
    fn test_akoma_ntoso_exporter_basic() {
        let exporter = AkomaNtosoExporter::new();
        let statute = Statute::new(
            "voting-rights",
            "Voting Rights Act",
            Effect::new(EffectType::Grant, "Right to vote"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        let (output, report) = exporter.export(&[statute]).unwrap();

        assert!(output.contains("<akomaNtoso"));
        assert!(output.contains("Voting Rights Act"));
        // XML escaping: >= becomes &gt;= in XML text
        assert!(output.contains("Age") && output.contains("18"));
        assert!(output.contains("Right to vote"));
        assert_eq!(report.statutes_converted, 1);
    }

    #[test]
    fn test_akoma_ntoso_roundtrip() {
        let exporter = AkomaNtosoExporter::new();
        let importer = AkomaNtosoImporter::new();

        let statute = Statute::new(
            "test-statute",
            "Test Statute Title",
            Effect::new(EffectType::Grant, "Test effect"),
        );

        // Export
        let (xml_output, _) = exporter.export(&[statute]).unwrap();

        // Import back
        let (imported, _) = importer.import(&xml_output).unwrap();

        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].title, "Test Statute Title");
    }

    #[test]
    fn test_akoma_ntoso_with_country() {
        let exporter = AkomaNtosoExporter::new()
            .with_country("jp")
            .with_doc_type("bill");

        let statute = Statute::new("test", "Test", Effect::new(EffectType::Grant, "test"));

        let (output, _) = exporter.export(&[statute]).unwrap();

        assert!(output.contains("<bill"));
        assert!(output.contains("/akn/jp/bill"));
    }
}
