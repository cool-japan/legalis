//! XBRL (eXtensible Business Reporting Language) format support.
//!
//! XBRL is an XML-based standard for digital business reporting used worldwide.
//! It supports:
//! - Financial statements
//! - Regulatory reporting
//! - Business performance metrics
//! - Taxonomies for different reporting frameworks (US-GAAP, IFRS, etc.)
//!
//! The importer reads XBRL 2.1 instance documents (contexts, units, item
//! facts, segment and scenario members) and the JSON form of [`XbrlInstance`].
//! Nothing that a document does not state is filled in. Tuples and the period
//! `forever` are refused. Taxonomies are not loaded, so the instance is not
//! validated against them.
//!
//! The exporter writes an XBRL 2.1 instance. Every statute is one fact and
//! needs the effect parameters `concept` (`prefix:name`), `concept_namespace`,
//! `value`, `entity`, `entity_scheme`, `schema` and either `instant_date` or
//! `start_date` and `end_date` (whole `xs:date` or `xs:dateTime` values, in
//! order); a number also `unit` and `decimals`. A missing
//! one is an error ([`InteropError::missing_field_name`]). `dimensions` holds
//! the members of the segment of the context and `scenario_dimensions` those
//! of its scenario, each as a JSON object of qualified names.

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::Statute;
#[cfg(test)]
use legalis_core::{Effect, EffectType};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

mod date;
mod read;
mod write;

/// XBRL instance document
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XbrlInstance {
    /// Document metadata
    pub metadata: XbrlMetadata,
    /// Context definitions
    pub contexts: Vec<XbrlContext>,
    /// Facts (data points)
    pub facts: Vec<XbrlFact>,
}

/// XBRL metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XbrlMetadata {
    /// Document identifier
    pub document_id: String,
    /// Entity identifier
    pub entity_id: String,
    /// Reporting period
    pub period: String,
    /// Taxonomy schema reference
    pub schema_ref: String,
    /// Currency (e.g., "USD", "EUR")
    pub currency: Option<String>,
}

/// XBRL context (defines the circumstances of a fact)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XbrlContext {
    /// Context ID
    pub id: String,
    /// Entity identifier
    pub entity: String,
    /// Time period
    pub period: XbrlPeriod,
    /// Scenario/segment dimensions
    pub dimensions: HashMap<String, String>,
}

/// XBRL period
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum XbrlPeriod {
    /// Instant in time
    Instant { date: String },
    /// Duration between two dates
    Duration { start: String, end: String },
}

/// XBRL fact (a single data point)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XbrlFact {
    /// Concept name (from taxonomy)
    pub concept: String,
    /// Context reference
    pub context_ref: String,
    /// Value
    pub value: String,
    /// Unit (e.g., "USD", "shares", "pure")
    pub unit: Option<String>,
    /// Decimals precision
    pub decimals: Option<i32>,
}

/// XBRL importer
pub struct XbrlImporter;

impl XbrlImporter {
    /// Creates a new XBRL importer
    pub fn new() -> Self {
        Self
    }

    fn parse_xbrl(&self, source: &str) -> InteropResult<read::Parsed> {
        if source.trim_start().starts_with('<') {
            return read::instance(source);
        }
        // The JSON form of `XbrlInstance`.
        let instance = serde_json::from_str::<XbrlInstance>(source)
            .map_err(|e| InteropError::ParseError(format!("Not a valid XBRL document: {e}")))?;
        Ok(read::Parsed::from(instance))
    }
}

impl Default for XbrlImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for XbrlImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Xbrl
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let parsed = self.parse_xbrl(source)?;
        read::statutes(parsed)
    }

    fn validate(&self, source: &str) -> bool {
        // Check for XBRL-specific markers
        source.contains("<xbrl")
            || source.contains("http://www.xbrl.org/2003/instance")
            || source.contains("\"schema_ref\"")
            || source.contains("\"facts\"")
    }
}

/// XBRL exporter
pub struct XbrlExporter;

impl XbrlExporter {
    /// Creates a new XBRL exporter
    pub fn new() -> Self {
        Self
    }
}

impl Default for XbrlExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl XbrlExporter {
    /// Writes an XBRL 2.1 instance with one item fact for each statute.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Xbrl);
        let output = write::instance(statutes)?;
        report.statutes_converted = statutes.len();
        Ok((output, report))
    }
}

impl FormatExporter for XbrlExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Xbrl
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
    fn test_xbrl_json_import() {
        let source = r#"{
            "metadata": {
                "document_id": "test-xbrl",
                "entity_id": "COMPANY-001",
                "period": "2024",
                "schema_ref": "http://www.xbrl.org/2003/xbrl-instance-2003-12-31.xsd",
                "currency": "USD"
            },
            "contexts": [
                {
                    "id": "ctx-2024",
                    "entity": "COMPANY-001",
                    "period": {
                        "type": "Instant",
                        "date": "2024-12-31"
                    },
                    "dimensions": {}
                }
            ],
            "facts": [
                {
                    "concept": "us-gaap:Assets",
                    "context_ref": "ctx-2024",
                    "value": "1000000",
                    "unit": "USD",
                    "decimals": 0
                }
            ]
        }"#;

        let importer = XbrlImporter::new();
        let (statutes, report) = importer.import(source).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
        assert!(statutes[0].id.contains("Assets"));
    }

    #[test]
    fn test_xbrl_export() {
        let mut effect = Effect::new(EffectType::Obligation, "Report Assets");
        effect
            .parameters
            .insert("concept".to_string(), "us-gaap:Assets".to_string());
        effect
            .parameters
            .insert("value".to_string(), "5000000".to_string());
        effect
            .parameters
            .insert("unit".to_string(), "USD".to_string());

        let mut statute = Statute::new("assets", "Assets Reporting", effect);

        statute
            .effect
            .parameters
            .insert("entity".to_string(), "COMPANY-001".to_string());
        statute
            .effect
            .parameters
            .insert("period".to_string(), "2024".to_string());
        statute
            .effect
            .parameters
            .insert("currency".to_string(), "USD".to_string());
        statute
            .effect
            .parameters
            .insert("context_id".to_string(), "ctx-2024".to_string());
        statute
            .effect
            .parameters
            .insert("instant_date".to_string(), "2024-12-31".to_string());
        for (name, value) in [
            ("concept_namespace", "http://fasb.org/us-gaap/2024"),
            ("entity_scheme", "http://www.sec.gov/CIK"),
            ("schema", "https://example.com/taxonomy.xsd"),
            ("decimals", "0"),
            ("unit", "USD"),
        ] {
            statute
                .effect
                .parameters
                .insert(name.to_string(), value.to_string());
        }

        let exporter = XbrlExporter::new();
        let (output, report) = exporter.export(&[statute]).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("us-gaap:Assets"));
        assert!(output.contains("5000000"));
        assert!(output.contains("COMPANY-001"));
    }

    const INSTANCE: &str = r#"
        <xbrl xmlns="http://www.xbrl.org/2003/instance" xmlns:us="urn:gaap"
              xmlns:link="http://www.xbrl.org/2003/linkbase"
              xmlns:xlink="http://www.w3.org/1999/xlink"
              xmlns:iso4217="http://www.xbrl.org/2003/iso4217"
              xmlns:xbrldi="http://xbrl.org/2006/xbrldi">
            <link:schemaRef xlink:type="simple" xlink:href="taxonomy.xsd"/>
            <context id="ctx1">
                <entity>
                    <identifier scheme="http://www.sec.gov/CIK">0001234567</identifier>
                    <segment><xbrldi:explicitMember dimension="us:Region">us:Asia</xbrldi:explicitMember></segment>
                </entity>
                <period><startDate>2020-01-01</startDate><endDate>2020-12-31</endDate></period>
            </context>
            <context id="ctx2">
                <entity><identifier scheme="urn:x">B</identifier></entity>
                <period><instant>2021-06-30</instant></period>
            </context>
            <unit id="usd"><measure>iso4217:USD</measure></unit>
            <us:Assets contextRef="ctx1" unitRef="usd" decimals="-3">10000000</us:Assets>
            <us:Assets contextRef="ctx2" unitRef="usd" decimals="INF">7</us:Assets>
            <us:Note contextRef="ctx2">a &lt;b&gt;</us:Note>
        </xbrl>
        "#;

    #[test]
    fn test_xbrl_xml_import() {
        let (statutes, _) = XbrlImporter::new().import(INSTANCE).unwrap();
        assert_eq!(statutes.len(), 3);
        let parameter = |n: usize, name: &str| statutes[n].effect.parameters.get(name).cloned();
        let some = |text: &str| Some(text.to_string());
        assert_eq!(parameter(0, "entity"), some("0001234567"));
        assert_eq!(parameter(1, "entity"), some("B"));
        assert_eq!(parameter(0, "start_date"), some("2020-01-01"));
        assert_eq!(parameter(1, "instant_date"), some("2021-06-30"));
        assert_eq!(parameter(0, "decimals"), some("-3"));
        assert_eq!(
            parameter(0, "dimensions"),
            some(r#"{"us:Region":"us:Asia"}"#)
        );
        assert_eq!(parameter(2, "value"), some("a <b>"));
        assert_eq!(parameter(2, "unit"), None);
        assert_ne!(statutes[0].id, statutes[1].id);

        // What the importer reads, the exporter writes back.
        let (written, _) = XbrlExporter::new().export(&statutes).unwrap();
        let (back, _) = XbrlImporter::new().import(&written).unwrap();
        for (a, b) in statutes.iter().zip(&back) {
            for name in [
                "concept",
                "value",
                "unit",
                "decimals",
                "entity",
                "entity_scheme",
                "instant_date",
                "start_date",
                "end_date",
                "dimensions",
                "schema",
            ] {
                assert_eq!(
                    a.effect.parameters.get(name),
                    b.effect.parameters.get(name),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn an_incomplete_instance_is_refused() {
        for (from, to) in [
            ("<instant>2021-06-30</instant>", ""),
            ("<instant>2021-06-30</instant>", "<forever/>"),
            ("contextRef=\"ctx2\" unitRef", "contextRef=\"no\" unitRef"),
            (
                "unitRef=\"usd\" decimals=\"INF\"",
                "unitRef=\"no\" decimals=\"INF\"",
            ),
            ("decimals=\"INF\"", ""),
            ("2021-06-30", "soon"),
            ("<identifier scheme=\"urn:x\">B</identifier>", ""),
        ] {
            let broken = INSTANCE.replacen(from, to, 1);
            assert_ne!(broken, INSTANCE, "{from}");
            assert!(XbrlImporter::new().import(&broken).is_err(), "{to}");
        }
    }

    #[test]
    fn a_missing_field_is_named() {
        let statute = Statute::new("a", "a", Effect::new(EffectType::Obligation, "x"));
        let error = XbrlExporter::new().export(&[statute]).unwrap_err();
        assert!(error.missing_field_name().is_some(), "{error}");
    }

    #[test]
    fn test_xbrl_validate() {
        let importer = XbrlImporter::new();

        let valid_json = r#"{"metadata": {}, "facts": []}"#;
        assert!(importer.validate(valid_json));

        let valid_xml = r#"<xbrl xmlns="http://www.xbrl.org/2003/instance"></xbrl>"#;
        assert!(importer.validate(valid_xml));

        let invalid = "not xbrl";
        assert!(!importer.validate(invalid));
    }
}
