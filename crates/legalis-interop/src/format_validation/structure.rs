//! The structure of a document, before anything is read from it.

use super::{ValidationIssue, ValidationSeverity};
use crate::LegalFormat;
use crate::schema::{self, Root};

/// The document element of an XML format.
#[derive(Debug, Clone, Copy)]
pub(super) struct Vocabulary {
    /// Local names of the document element: the ones of the standard, those
    /// this crate writes, and the parts of a document its importer reads.
    /// Empty where every exchange defines its own.
    roots: &'static [&'static str],
    /// How the namespaces of the standard begin (its versions differ in the
    /// end). Empty where the crate knows of none.
    namespaces: &'static [&'static str],
}

/// How a document is written.
#[derive(Debug, Clone, Copy)]
pub(super) enum Syntax {
    Xml(Vocabulary),
    Json,
    /// A grammar of its own, checked by the importer.
    Text,
}

const fn xml(roots: &'static [&'static str], namespaces: &'static [&'static str]) -> Syntax {
    Syntax::Xml(Vocabulary { roots, namespaces })
}

pub(super) fn looks_like_xml(source: &str) -> bool {
    source
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<')
}

/// How `source`, a document of `format`, is written. Some formats have an XML
/// and a JSON form.
pub(super) fn syntax_of(source: &str, format: LegalFormat) -> Syntax {
    let xml_or_json = |vocabulary| {
        if looks_like_xml(source) {
            vocabulary
        } else {
            Syntax::Json
        }
    };
    match format {
        LegalFormat::AkomaNtoso => xml(
            &["akomaNtoso", "act", "bill"],
            &[
                "http://docs.oasis-open.org/legaldocml/ns/akn/",
                "http://www.akomantoso.org/",
            ],
        ),
        LegalFormat::LegalDocML => xml(
            &["legalDoc", "akomaNtoso", "section"],
            &["http://docs.oasis-open.org/legaldocml/ns/"],
        ),
        LegalFormat::LegalRuleML => xml(
            &["LegalRuleML", "legalruleml"],
            &["http://docs.oasis-open.org/legalruleml/ns/"],
        ),
        LegalFormat::LKIF => xml(&["lkif"], &["http://www.estrellaproject.org/"]),
        LegalFormat::LegalCite => xml(&["LegalCiteDocument", "legalCite"], &[]),
        LegalFormat::MetaLex => xml(&["MetaLexDocument", "metalex"], &[]),
        LegalFormat::Mpeg21Rel => xml(&["Mpeg21RelDocument", "license", "licenseGroup"], &[]),
        LegalFormat::CreativeCommons => xml(&["CcRdfDocument", "RDF", "License"], &[]),
        LegalFormat::Bpmn => xml(&["definitions"], &["http://www.omg.org/spec/BPMN/"]),
        LegalFormat::Dmn => xml(
            &["definitions"],
            &[
                "https://www.omg.org/spec/DMN/",
                "http://www.omg.org/spec/DMN/",
            ],
        ),
        LegalFormat::Cmmn => xml(&["definitions"], &["http://www.omg.org/spec/CMMN/"]),
        LegalFormat::RuleML => xml(
            &["RuleML"],
            &["http://ruleml.org/spec", "http://www.ruleml.org/"],
        ),
        LegalFormat::Formex => xml(
            &["FORMEX", "ACT", "ARTICLE", "CONS.ACT", "ANNEX", "GENERAL"],
            &[],
        ),
        // An exchange has a document element of its own.
        LegalFormat::Niem => xml(&[], &[]),
        LegalFormat::Xbrl => xml_or_json(xml(&["xbrl"], &["http://www.xbrl.org/2003/instance"])),
        LegalFormat::RegML => xml_or_json(xml(&["RegML", "regml"], &[])),
        LegalFormat::MsWordLegal => xml_or_json(xml(&["package", "wordDocument", "document"], &[])),
        LegalFormat::CommonForm
        | LegalFormat::ClauseIo
        | LegalFormat::FinReg
        | LegalFormat::MiFID2
        | LegalFormat::Basel3
        | LegalFormat::SapLegal
        | LegalFormat::SalesforceContract
        | LegalFormat::DocuSign
        | LegalFormat::PdfLegal
        | LegalFormat::LlmNative
        | LegalFormat::Embedding
        | LegalFormat::NeuralDocument
        | LegalFormat::AttentionMarkup
        | LegalFormat::SemanticChunk
        | LegalFormat::PreservationArchive
        | LegalFormat::VrArAnnotation
        | LegalFormat::SpatialDocument3D
        | LegalFormat::Holographic
        | LegalFormat::MetaverseLegal => Syntax::Json,
        LegalFormat::Catala
        | LegalFormat::Stipula
        | LegalFormat::L4
        | LegalFormat::Legalis
        | LegalFormat::Spdx
        | LegalFormat::Sbvr
        | LegalFormat::OpenLaw
        | LegalFormat::Cicero
        | LegalFormat::ContractExpress
        | LegalFormat::Solidity
        | LegalFormat::Vyper
        | LegalFormat::Cadence
        | LegalFormat::Move
        | LegalFormat::SpatialMarkup => Syntax::Text,
    }
}

pub(super) fn check(source: &str, format: LegalFormat) -> Vec<ValidationIssue> {
    let issues = match syntax_of(source, format) {
        Syntax::Xml(vocabulary) => check_xml(source, vocabulary),
        Syntax::Json => check_json(source, format),
        Syntax::Text => None,
    };
    issues.into_iter().collect()
}

fn error(code: &str, message: impl Into<String>) -> ValidationIssue {
    ValidationIssue::new(ValidationSeverity::Error, code, message)
}

fn check_xml(source: &str, vocabulary: Vocabulary) -> Option<ValidationIssue> {
    if !looks_like_xml(source) {
        return Some(error("XML001", "Document does not start with XML tag"));
    }
    let Root { name, namespace } = match schema::root(source) {
        Ok(root) => root,
        Err(message) => {
            let place = message
                .split_once(": ")
                .filter(|(p, _)| p.starts_with("line "));
            let (place, message) = place.map_or((None, message.as_str()), |(p, m)| (Some(p), m));
            let issue = error("XML002", message)
                .with_suggestion("Check that all tags are properly closed and nested");
            return Some(match place {
                Some(place) => issue.with_location(place),
                None => issue,
            });
        }
    };
    if !vocabulary.roots.is_empty() && !vocabulary.roots.contains(&name.as_str()) {
        return Some(
            error(
                "XML003",
                format!("The document element '{name}' is not one of the format"),
            )
            .with_suggestion(format!("Expected: {}", vocabulary.roots.join(", "))),
        );
    }
    let namespace = namespace?;
    let known = |start: &&str| namespace.starts_with(*start);
    if vocabulary.namespaces.is_empty() || vocabulary.namespaces.iter().any(known) {
        return None;
    }
    let shown = if namespace.is_empty() {
        "no namespace".to_string()
    } else {
        format!("the namespace '{namespace}'")
    };
    Some(
        ValidationIssue::new(
            ValidationSeverity::Warning,
            "XML004",
            format!("The document element is in {shown}, which is not the one of the standard"),
        )
        .with_suggestion(format!(
            "The namespaces of the standard begin with {}",
            vocabulary.namespaces.join(" or ")
        )),
    )
}

fn check_json(source: &str, format: LegalFormat) -> Option<ValidationIssue> {
    match serde_json::from_str::<serde_json::Value>(source) {
        Ok(value) if value.is_object() => None,
        // Several templates are an array.
        Ok(value) if value.is_array() && format == LegalFormat::ClauseIo => None,
        Ok(_) => Some(error("JSON002", "The document is not a JSON object")),
        Err(e) => Some(
            error("JSON001", format!("Invalid JSON: {e}"))
                .with_location(format!("line {}, column {}", e.line(), e.column()))
                .with_suggestion("Check JSON syntax"),
        ),
    }
}
