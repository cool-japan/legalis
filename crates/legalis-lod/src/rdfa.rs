//! RDFa (RDF in Attributes) output for HTML embedding.
//!
//! This module provides utilities to generate RDFa markup that can be embedded
//! in HTML documents, allowing semantic web data to be included in web pages.

use crate::{LodResult, Namespaces, RdfValue, Triple};
use std::collections::BTreeMap;

/// RDFa version to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RdfaVersion {
    /// RDFa 1.0
    V1_0,
    /// RDFa 1.1 (recommended)
    #[default]
    V1_1,
}

/// RDFa exporter.
#[derive(Debug)]
pub struct RdfaExporter {
    version: RdfaVersion,
    namespaces: Namespaces,
    use_prefix_attr: bool,
}

impl Default for RdfaExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl RdfaExporter {
    /// Creates a new RDFa exporter with default settings.
    pub fn new() -> Self {
        Self {
            version: RdfaVersion::default(),
            namespaces: Namespaces::default(),
            use_prefix_attr: true,
        }
    }

    /// Creates a new RDFa exporter with custom namespaces.
    pub fn with_namespaces(namespaces: Namespaces) -> Self {
        Self {
            version: RdfaVersion::default(),
            namespaces,
            use_prefix_attr: true,
        }
    }

    /// Sets the RDFa version.
    pub fn with_version(mut self, version: RdfaVersion) -> Self {
        self.version = version;
        self
    }

    /// Sets whether to use prefix attribute.
    pub fn with_prefix_attr(mut self, use_prefix: bool) -> Self {
        self.use_prefix_attr = use_prefix;
        self
    }

    /// Exports triples as RDFa embedded in HTML.
    pub fn export_as_html(&self, triples: &[Triple], title: &str) -> LodResult<String> {
        let mut html = String::new();

        // HTML document header
        html.push_str("<!DOCTYPE html>\n");
        html.push_str("<html");

        if self.use_prefix_attr {
            html.push_str(" prefix=\"");
            let prefixes: Vec<String> = Namespaces::standard_prefixes()
                .iter()
                .map(|(prefix, uri)| format!("{}: {}", prefix, uri))
                .collect();
            html.push_str(&prefixes.join(" "));
            html.push('"');
        }

        html.push_str(">\n<head>\n");
        html.push_str(&format!("  <title>{}</title>\n", escape_html(title)));
        html.push_str("  <meta charset=\"UTF-8\">\n");
        html.push_str("  <style>\n");
        html.push_str("    body { font-family: Arial, sans-serif; margin: 20px; }\n");
        html.push_str("    .resource { border: 1px solid #ccc; margin: 10px 0; padding: 15px; }\n");
        html.push_str("    .property { margin: 5px 0; }\n");
        html.push_str("    .property-name { font-weight: bold; color: #0066cc; }\n");
        html.push_str("    .property-value { margin-left: 20px; }\n");
        html.push_str("  </style>\n");
        html.push_str("</head>\n<body>\n");
        html.push_str(&format!("  <h1>{}</h1>\n", escape_html(title)));

        // Group triples by subject
        let mut by_subject: BTreeMap<&str, Vec<&Triple>> = BTreeMap::new();
        for triple in triples {
            by_subject.entry(&triple.subject).or_default().push(triple);
        }

        // Generate RDFa for each subject
        for (subject, subject_triples) in by_subject {
            html.push_str(&self.export_resource(subject, &subject_triples)?);
        }

        html.push_str("</body>\n</html>\n");
        Ok(html)
    }

    /// Exports a single resource as an RDFa div. Every triple is written once.
    fn export_resource(&self, subject: &str, triples: &[&Triple]) -> LodResult<String> {
        let mut html = format!(
            "  <div class=\"resource\" about=\"{}\"",
            escape_html(subject)
        );
        let types: Vec<String> = triples
            .iter()
            .filter(|t| t.predicate == "rdf:type")
            .filter_map(|t| match &t.object {
                RdfValue::Uri(uri) => Some(self.curie_or_uri(uri)),
                _ => None,
            })
            .collect();
        if !types.is_empty() {
            html.push_str(&format!(" typeof=\"{}\"", escape_html(&types.join(" "))));
        }
        html.push_str(">\n");

        // Display title/label if available
        let title = triples.iter().position(|t| {
            matches!(
                t.predicate.as_str(),
                "eli:title" | "dcterms:title" | "rdfs:label"
            ) && matches!(t.object, RdfValue::Literal(..))
        });
        if let Some(title) = title.and_then(|at| triples.get(at)) {
            html.push_str(&format!(
                "    <h2{}</h2>\n",
                self.property(&title.predicate, &title.object, None)
            ));
        }

        for (at, triple) in triples.iter().enumerate() {
            let is_type =
                triple.predicate == "rdf:type" && matches!(triple.object, RdfValue::Uri(_));
            if is_type || Some(at) == title {
                continue;
            }
            html.push_str("    <div class=\"property\">\n");
            html.push_str(&format!(
                "      <span class=\"property-name\">{}:</span>\n",
                escape_html(&self.curie_or_uri(&triple.predicate))
            ));
            html.push_str(&format!(
                "      <span class=\"property-value\"{}</span>\n",
                self.property(&triple.predicate, &triple.object, None)
            ));
            html.push_str("    </div>\n");
        }

        html.push_str("  </div>\n");
        Ok(html)
    }

    /// The attributes for a property and its value, the end of the start tag
    /// and the text.
    fn property(&self, predicate: &str, object: &RdfValue, text: Option<&str>) -> String {
        let (attribute, own_text) = match object {
            RdfValue::Uri(uri) => (Some(("resource", uri.clone())), self.curie_or_uri(uri)),
            RdfValue::BlankNode(id) => (Some(("resource", format!("_:{id}"))), format!("_:{id}")),
            RdfValue::Literal(s, Some(lang)) => (Some(("lang", lang.clone())), s.clone()),
            RdfValue::Literal(s, None) => (None, s.clone()),
            RdfValue::TypedLiteral(s, datatype) => {
                (Some(("datatype", self.curie_or_uri(datatype))), s.clone())
            }
        };
        let mut html = format!(
            " property=\"{}\"",
            escape_html(&self.curie_or_uri(predicate))
        );
        if let Some((name, value)) = attribute {
            html.push_str(&format!(" {name}=\"{}\"", escape_html(&value)));
        }
        // The text is the value of a literal; another one to be displayed
        // must not change it.
        let is_literal = matches!(object, RdfValue::Literal(..) | RdfValue::TypedLiteral(..));
        if is_literal && text.is_some() {
            html.push_str(&format!(" content=\"{}\"", escape_html(&own_text)));
        }
        html.push('>');
        html.push_str(&escape_html(text.unwrap_or(&own_text)));
        html
    }

    /// Converts a URI to a CURIE (Compact URI) if possible, otherwise returns the full URI.
    fn curie_or_uri(&self, uri: &str) -> String {
        // Check if already a CURIE
        if uri.contains(':') && !uri.starts_with("http://") && !uri.starts_with("https://") {
            return uri.to_string();
        }

        // Try to create a CURIE
        for (prefix, ns) in Namespaces::standard_prefixes() {
            if let Some(suffix) = uri.strip_prefix(ns) {
                return format!("{}:{}", prefix, suffix);
            }
        }

        // Check custom namespaces
        for (prefix, ns) in &self.namespaces.custom {
            if let Some(suffix) = uri.strip_prefix(ns) {
                return format!("{}:{}", prefix, suffix);
            }
        }

        // Return full URI
        uri.to_string()
    }

    /// Exports only the RDFa markup (without HTML wrapper).
    pub fn export_rdfa_fragment(&self, triples: &[Triple]) -> LodResult<String> {
        let mut html = String::new();

        // Group triples by subject
        let mut by_subject: BTreeMap<&str, Vec<&Triple>> = BTreeMap::new();
        for triple in triples {
            by_subject.entry(&triple.subject).or_default().push(triple);
        }

        // Generate RDFa for each subject
        for (subject, subject_triples) in by_subject {
            html.push_str(&self.export_resource(subject, &subject_triples)?);
        }

        Ok(html)
    }

    /// Generates an inline RDFa span for a single triple.
    pub fn export_inline_property(
        &self,
        predicate: &str,
        object: &RdfValue,
        display_text: Option<&str>,
    ) -> String {
        format!(
            "<span{}</span>",
            self.property(predicate, object, display_text)
        )
    }
}

/// Escapes HTML special characters.
pub(crate) fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_triples() -> Vec<Triple> {
        vec![
            Triple {
                subject: "https://example.org/statute/1".to_string(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("legalis:Statute".to_string()),
            },
            Triple {
                subject: "https://example.org/statute/1".to_string(),
                predicate: "eli:title".to_string(),
                object: RdfValue::string("Adult Rights Act"),
            },
            Triple {
                subject: "https://example.org/statute/1".to_string(),
                predicate: "dcterms:identifier".to_string(),
                object: RdfValue::string("adult-rights"),
            },
        ]
    }

    #[test]
    fn test_rdfa_export() {
        let exporter = RdfaExporter::new();
        let triples = sample_triples();
        let html = exporter.export_as_html(&triples, "Test Statute").unwrap();

        assert!(html.contains("<!DOCTYPE html>"));
        assert!(html.contains("prefix="));
        assert!(html.contains("about=\"https://example.org/statute/1\""));
        assert!(html.contains("typeof=\"legalis:Statute\""));
        assert!(html.contains("Adult Rights Act"));
    }

    #[test]
    fn test_rdfa_fragment() {
        let exporter = RdfaExporter::new();
        let triples = sample_triples();
        let html = exporter.export_rdfa_fragment(&triples).unwrap();

        assert!(!html.contains("<!DOCTYPE html>"));
        assert!(html.contains("about=\"https://example.org/statute/1\""));
        assert!(html.contains("typeof=\"legalis:Statute\""));
    }

    #[test]
    fn test_inline_property() {
        let exporter = RdfaExporter::new();
        let html =
            exporter.export_inline_property("dcterms:title", &RdfValue::string("Test Title"), None);

        assert!(html.contains("<span property=\"dcterms:title\">"));
        assert!(html.contains("Test Title"));
        assert!(html.contains("</span>"));
    }

    #[test]
    fn test_inline_property_with_language() {
        let exporter = RdfaExporter::new();
        let html = exporter.export_inline_property(
            "dcterms:title",
            &RdfValue::lang_string("Test Title", "en"),
            None,
        );

        assert!(html.contains("lang=\"en\""));
        assert!(html.contains("Test Title"));
    }

    #[test]
    fn test_curie_conversion() {
        let exporter = RdfaExporter::new();
        assert_eq!(
            exporter.curie_or_uri("http://purl.org/dc/terms/title"),
            "dcterms:title"
        );
        assert_eq!(exporter.curie_or_uri("dcterms:title"), "dcterms:title");
        assert_eq!(
            exporter.curie_or_uri("https://example.org/custom"),
            "https://example.org/custom"
        );
    }

    #[test]
    fn test_escape_html() {
        assert_eq!(escape_html("<script>"), "&lt;script&gt;");
        assert_eq!(escape_html("A & B"), "A &amp; B");
        assert_eq!(escape_html("'quote'"), "&#39;quote&#39;");
    }

    #[test]
    fn nothing_leaves_its_attribute() {
        let evil = "x\"><script>alert(1)</script>";
        let values = [
            RdfValue::Uri(evil.to_string()),
            RdfValue::BlankNode(evil.to_string()),
            RdfValue::Literal(evil.to_string(), Some(evil.to_string())),
            RdfValue::TypedLiteral(evil.to_string(), evil.to_string()),
        ];
        let triples: Vec<Triple> = values
            .iter()
            .flat_map(|object| {
                [evil, "rdf:type", "eli:title"].map(|predicate| Triple {
                    subject: evil.to_string(),
                    predicate: predicate.to_string(),
                    object: object.clone(),
                })
            })
            .collect();
        let exporter = RdfaExporter::new();
        let html = exporter.export_as_html(&triples, evil).unwrap();
        assert!(!html.contains("<script"), "{html}");
        for object in &values {
            let html = exporter.export_inline_property(evil, object, Some(evil));
            assert!(!html.contains("<script"), "{html}");
        }
    }

    #[test]
    fn no_triple_is_left_out() {
        let triple = |predicate: &str, object| Triple {
            subject: "https://example.org/s".to_string(),
            predicate: predicate.to_string(),
            object,
        };
        let html = RdfaExporter::new()
            .export_rdfa_fragment(&[
                triple("rdf:type", RdfValue::Uri("eli:LegalResource".into())),
                triple("rdf:type", RdfValue::Uri("legalis:Statute".into())),
                triple("eli:title", RdfValue::lang_string("Act", "en")),
                triple("eli:title", RdfValue::lang_string("Gesetz", "de")),
                triple("rdfs:label", RdfValue::string("Label")),
            ])
            .unwrap();
        assert!(html.contains("typeof=\"eli:LegalResource legalis:Statute\""));
        assert!(html.contains("<h2 property=\"eli:title\" lang=\"en\">Act</h2>"));
        assert!(html.contains("lang=\"de\">Gesetz<"));
        assert!(html.contains("property=\"rdfs:label\">Label<"));
    }
}
