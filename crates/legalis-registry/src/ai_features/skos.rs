//! Loading a SKOS thesaurus from RDF/XML (cargo feature `skos`).
//!
//! The document is parsed into RDF triples with oxixml-rdfxml (the full
//! RDF/XML 1.1 grammar); the triples read are `skos:prefLabel`,
//! `skos:altLabel`, `skos:broader`, `skos:narrower` and `skos:related`
//! (namespace `http://www.w3.org/2004/02/skos/core#`); everything else is
//! ignored. `skos:hiddenLabel` is deliberately not read: SKOS reserves it
//! for text matching, not for display (section 5.6.3).
//!
//! Limits, checked before or while parsing: at most [`MAX_SKOS_BYTES`] of
//! input, [`MAX_SKOS_TRIPLES`] triples and [`MAX_LABEL_BYTES`] per label.
//! Internal DTD entities (used by some RDF/XML files to abbreviate
//! namespaces) are accepted only when they are plain text: no external,
//! parameter or nested entities, and the text they expand to, summed over
//! all references, at most [`MAX_ENTITY_EXPANSION_BYTES`]. Anything else is
//! refused before the parser sees it.

use std::collections::HashMap;

use oxixml_model::{NamedOrBlankNode, Term};
use oxixml_rdfxml::RdfXmlParser;

use super::thesaurus::{SkosConcept, Thesaurus};
use crate::error::{ServiceError, ServiceResult};

/// The SKOS namespace.
pub const SKOS_NAMESPACE: &str = "http://www.w3.org/2004/02/skos/core#";

/// Largest RDF/XML document read.
pub const MAX_SKOS_BYTES: usize = 64 * 1024 * 1024;
/// Largest number of triples read.
pub const MAX_SKOS_TRIPLES: usize = 5_000_000;
/// Longest label kept, in bytes; longer labels make the document invalid.
pub const MAX_LABEL_BYTES: usize = 4096;
/// Largest total size of internal entity expansions.
pub const MAX_ENTITY_EXPANSION_BYTES: usize = 16 * 1024 * 1024;

fn invalid(what: impl Into<String>) -> ServiceError {
    ServiceError::invalid(format!("SKOS RDF/XML: {}", what.into()))
}

/// Checks the internal DTD entity declarations of `text` (see the module
/// documentation).
fn check_entities(text: &str) -> ServiceResult<()> {
    let mut entities: HashMap<&str, usize> = HashMap::new();
    let mut rest = text;
    while let Some(position) = rest.find("<!ENTITY") {
        rest = &rest[position + "<!ENTITY".len()..];
        let body = rest.trim_start();
        if body.starts_with('%') {
            return Err(invalid("parameter entities are not accepted"));
        }
        let name_end = body
            .find(char::is_whitespace)
            .ok_or_else(|| invalid("malformed entity declaration"))?;
        let name = &body[..name_end];
        let after = body[name_end..].trim_start();
        let quote = after
            .chars()
            .next()
            .filter(|c| *c == '"' || *c == '\'')
            .ok_or_else(|| {
                invalid(format!(
                    "entity {name}: only internal text entities are accepted"
                ))
            })?;
        let value_body = &after[1..];
        let value_end = value_body
            .find(quote)
            .ok_or_else(|| invalid(format!("entity {name}: unterminated value")))?;
        let value = &value_body[..value_end];
        if value.contains('&') || value.contains('%') || value.contains('<') {
            return Err(invalid(format!(
                "entity {name}: references or markup inside entity values are not accepted"
            )));
        }
        if !value_body[value_end + 1..].trim_start().starts_with('>') {
            return Err(invalid(format!("entity {name}: malformed declaration")));
        }
        entities.insert(name, value.len());
    }
    let mut expansion = 0usize;
    for (name, length) in entities {
        let reference = format!("&{name};");
        let uses = text.matches(&reference).count();
        expansion = expansion.saturating_add(uses.saturating_mul(length));
    }
    if expansion > MAX_ENTITY_EXPANSION_BYTES {
        return Err(invalid(format!(
            "entity expansion of {expansion} bytes exceeds {MAX_ENTITY_EXPANSION_BYTES}"
        )));
    }
    Ok(())
}

fn subject_name(subject: &NamedOrBlankNode) -> String {
    match subject {
        NamedOrBlankNode::NamedNode(node) => node.as_str().to_string(),
        NamedOrBlankNode::BlankNode(node) => format!("_:{}", node.as_str()),
    }
}

fn language_matches(tag: Option<&str>, wanted: Option<&str>) -> bool {
    match (wanted, tag) {
        (None, _) | (_, None) => true,
        (Some(wanted), Some(tag)) => {
            let tag = tag.to_ascii_lowercase();
            let wanted = wanted.to_ascii_lowercase();
            tag == wanted || tag.split('-').next() == Some(wanted.as_str())
        }
    }
}

impl Thesaurus {
    /// Reads the SKOS concepts of an RDF/XML document. With `language`,
    /// only labels in that language (or its regional variants, `en` taking
    /// `en-GB`) and labels without a language tag are kept.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a document that is not valid
    /// RDF/XML, exceeds a limit or declares entities that are not accepted
    /// (see the module documentation).
    pub fn from_skos_rdf_xml(document: &[u8], language: Option<&str>) -> ServiceResult<Self> {
        if document.len() > MAX_SKOS_BYTES {
            return Err(invalid(format!(
                "document of {} bytes exceeds {MAX_SKOS_BYTES}",
                document.len()
            )));
        }
        let text = std::str::from_utf8(document).map_err(|e| invalid(format!("not UTF-8: {e}")))?;
        check_entities(text)?;

        let mut concepts: Vec<SkosConcept> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut triples = 0usize;
        for triple in RdfXmlParser::new().for_slice(document) {
            let triple = triple.map_err(|e| invalid(e.to_string()))?;
            triples += 1;
            if triples > MAX_SKOS_TRIPLES {
                return Err(invalid(format!("more than {MAX_SKOS_TRIPLES} triples")));
            }
            let Some(property) = triple.predicate.as_str().strip_prefix(SKOS_NAMESPACE) else {
                continue;
            };
            if !matches!(
                property,
                "prefLabel" | "altLabel" | "broader" | "narrower" | "related"
            ) {
                continue;
            }
            let subject = subject_name(&triple.subject);
            let slot = match index.get(&subject) {
                Some(&slot) => slot,
                None => {
                    concepts.push(SkosConcept {
                        uri: subject.clone(),
                        ..SkosConcept::default()
                    });
                    index.insert(subject, concepts.len() - 1);
                    concepts.len() - 1
                }
            };
            let concept = &mut concepts[slot];
            match (property, &triple.object) {
                ("prefLabel" | "altLabel", Term::Literal(literal)) => {
                    let value = literal.value().trim();
                    if value.len() > MAX_LABEL_BYTES {
                        return Err(invalid(format!(
                            "label longer than {MAX_LABEL_BYTES} bytes"
                        )));
                    }
                    if value.is_empty() || !language_matches(literal.language(), language) {
                        continue;
                    }
                    let target = if property == "prefLabel" {
                        &mut concept.pref_labels
                    } else {
                        &mut concept.alt_labels
                    };
                    if !target.iter().any(|l| l == value) {
                        target.push(value.to_string());
                    }
                }
                ("broader" | "narrower" | "related", Term::NamedNode(node)) => {
                    let target = match property {
                        "broader" => &mut concept.broader,
                        "narrower" => &mut concept.narrower,
                        _ => &mut concept.related,
                    };
                    target.push(node.as_str().to_string());
                }
                _ => {}
            }
        }
        let mut thesaurus = Thesaurus::new();
        for concept in concepts {
            thesaurus.add_concept(concept);
        }
        Ok(thesaurus)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const EUROVOC_LIKE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE rdf:RDF [
  <!ENTITY skos "http://www.w3.org/2004/02/skos/core#">
]>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:skos="http://www.w3.org/2004/02/skos/core#">
  <skos:Concept rdf:about="http://eurovoc.europa.eu/4585">
    <skos:prefLabel xml:lang="en">taxation</skos:prefLabel>
    <skos:prefLabel xml:lang="fr">fiscalité</skos:prefLabel>
    <skos:altLabel xml:lang="en">tax system</skos:altLabel>
    <skos:altLabel xml:lang="en-GB">levy</skos:altLabel>
    <skos:hiddenLabel xml:lang="en">taxxation</skos:hiddenLabel>
    <skos:related rdf:resource="http://eurovoc.europa.eu/1234"/>
    <skos:broader rdf:resource="&skos;unused"/>
  </skos:Concept>
  <rdf:Description rdf:about="http://eurovoc.europa.eu/1234">
    <skos:prefLabel xml:lang="en">public revenue</skos:prefLabel>
  </rdf:Description>
</rdf:RDF>"#;

    #[test]
    fn reads_labels_relations_and_languages() {
        let thesaurus =
            Thesaurus::from_skos_rdf_xml(EUROVOC_LIKE.as_bytes(), Some("en")).expect("parses");
        assert_eq!(thesaurus.len(), 2);
        let concept = thesaurus
            .concept("http://eurovoc.europa.eu/4585")
            .expect("concept");
        assert_eq!(concept.pref_labels, vec!["taxation"]);
        assert_eq!(concept.alt_labels, vec!["tax system", "levy"]);
        assert_eq!(
            concept.broader,
            vec!["http://www.w3.org/2004/02/skos/core#unused"]
        );
        assert_eq!(thesaurus.synonyms("taxation"), vec!["tax system", "levy"]);
        assert!(
            thesaurus.lookup("taxxation").is_empty(),
            "hidden labels are not synonyms"
        );
        assert_eq!(thesaurus.related("levy"), vec!["public revenue"]);
        let all = Thesaurus::from_skos_rdf_xml(EUROVOC_LIKE.as_bytes(), None).expect("parses");
        assert!(all.lookup("fiscalité").len() == 1);
    }

    #[test]
    fn refuses_dangerous_or_invalid_documents() {
        let laughs = r#"<?xml version="1.0"?>
<!DOCTYPE rdf:RDF [
  <!ENTITY a "aaaaaaaaaa">
  <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
]>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"/>"#;
        assert!(Thesaurus::from_skos_rdf_xml(laughs.as_bytes(), None).is_err());
        let external = r#"<!DOCTYPE x [<!ENTITY e SYSTEM "file:///etc/passwd">]><x/>"#;
        assert!(Thesaurus::from_skos_rdf_xml(external.as_bytes(), None).is_err());
        let parameter = r#"<!DOCTYPE x [<!ENTITY % e "x">]><x/>"#;
        assert!(Thesaurus::from_skos_rdf_xml(parameter.as_bytes(), None).is_err());
        assert!(Thesaurus::from_skos_rdf_xml(b"<rdf:RDF", None).is_err());
        assert!(Thesaurus::from_skos_rdf_xml(&[0xff, 0xfe], None).is_err());
        let wide = format!(
            r#"<?xml version="1.0"?><!DOCTYPE r [<!ENTITY w "{}">]><r>{}</r>"#,
            "x".repeat(4096),
            "&w;".repeat(5000)
        );
        assert!(Thesaurus::from_skos_rdf_xml(wide.as_bytes(), None).is_err());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]
        // Mutations of a valid document never panic: they parse or are refused.
        #[test]
        fn mutated_documents_never_panic(
            edits in proptest::collection::vec((any::<usize>(), any::<u8>(), 0u8..3), 1..8)
        ) {
            let mut bytes = EUROVOC_LIKE.as_bytes().to_vec();
            for (position, byte, kind) in edits {
                if bytes.is_empty() {
                    break;
                }
                let at = position % bytes.len();
                match kind {
                    0 => bytes[at] = byte,
                    1 => { bytes.remove(at); }
                    _ => bytes.insert(at, byte),
                }
            }
            let _ = Thesaurus::from_skos_rdf_xml(&bytes, Some("en"));
        }
    }
}
