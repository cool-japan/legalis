//! RDF/XML text.

use super::{PrefixMap, SubjectGroup};
use crate::types::{LodError, LodResult};
use oxixml_model::{NamedNode, NamedOrBlankNode, Term, vocab::rdf, vocab::xsd};

/// Escapes text for an attribute value or element content.
///
/// # Errors
///
/// [`LodError::SerializationError`] for a character XML 1.0 cannot hold.
pub(crate) fn escape(text: &str) -> LodResult<String> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push_str(&format!("&#{};", u32::from(c))),
            '\u{0}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}' => {
                return Err(LodError::SerializationError(format!(
                    "XML cannot hold the character U+{:04X}",
                    u32::from(c)
                )));
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

pub(crate) fn header(prefixes: &PrefixMap) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rdf:RDF");
    for (prefix, iri) in prefixes.iter().filter(|(prefix, _)| !prefix.is_empty()) {
        // An IRI holds no quotation mark, angle bracket or control character.
        out.push_str(&format!(
            "\n    xmlns:{prefix}=\"{}\"",
            iri.replace('&', "&amp;")
        ));
    }
    out.push_str(&format!(
        "\n    xml:base=\"{}\">\n\n",
        prefixes.base().replace('&', "&amp;")
    ));
    out
}

fn is_name_start(c: char) -> bool {
    matches!(c, 'A'..='Z' | 'a'..='z' | '_' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}'
        | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}'
        | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}'
            | '\u{203F}'..='\u{2040}')
}

/// The element name of an IRI and the namespace declaration it needs.
fn element(iri: &NamedNode, prefixes: &PrefixMap) -> LodResult<(String, String)> {
    if let Some(name) = prefixes.compact(iri.as_str()) {
        return Ok((name, String::new()));
    }
    let text = iri.as_str();
    let mut split = None;
    for (at, c) in text.char_indices().rev() {
        if !is_name_char(c) {
            break;
        }
        if is_name_start(c) {
            split = Some(at);
        }
    }
    match split {
        Some(at) if at > 0 => {
            let (namespace, local) = text.split_at(at);
            Ok((
                format!("ns0:{local}"),
                format!(" xmlns:ns0=\"{}\"", escape(namespace)?),
            ))
        }
        _ => Err(LodError::SerializationError(format!(
            "RDF/XML cannot name an element after {iri}"
        ))),
    }
}

pub(crate) fn subjects(groups: &[SubjectGroup], prefixes: &PrefixMap) -> LodResult<String> {
    let mut out = String::new();
    for group in groups {
        // The first type that has a prefixed name becomes the element name.
        let typed = group.statements.iter().position(|(predicate, object)| {
            *predicate == rdf::TYPE
                && matches!(object, Term::NamedNode(iri) if is_type_name(iri, prefixes))
        });
        let name = typed
            .and_then(|at| match &group.statements[at].1 {
                Term::NamedNode(iri) => prefixes.compact(iri.as_str()),
                _ => None,
            })
            .unwrap_or_else(|| "rdf:Description".to_string());
        let about = match &group.subject {
            NamedOrBlankNode::NamedNode(iri) => {
                format!("rdf:about=\"{}\"", escape(iri.as_str())?)
            }
            NamedOrBlankNode::BlankNode(blank) => {
                format!("rdf:nodeID=\"{}\"", node_id(blank.as_str())?)
            }
        };
        out.push_str(&format!("  <{name} {about}>\n"));
        for (i, (predicate, object)) in group.statements.iter().enumerate() {
            if Some(i) == typed {
                continue;
            }
            out.push_str(&property(predicate, object, prefixes)?);
        }
        out.push_str(&format!("  </{name}>\n\n"));
    }
    Ok(out)
}

/// Whether an element named after the type means a typed node (the names of
/// the RDF syntax itself do not).
fn is_type_name(iri: &NamedNode, prefixes: &PrefixMap) -> bool {
    prefixes
        .compact(iri.as_str())
        .is_some_and(|name| !name.starts_with("rdf:"))
}

/// `rdf:nodeID` takes an XML name without a colon.
fn node_id(label: &str) -> LodResult<&str> {
    if label.starts_with(is_name_start) && label.chars().all(is_name_char) {
        Ok(label)
    } else {
        Err(LodError::SerializationError(format!(
            "RDF/XML cannot hold the blank node label {label:?}"
        )))
    }
}

fn property(predicate: &NamedNode, object: &Term, prefixes: &PrefixMap) -> LodResult<String> {
    let (name, declaration) = element(predicate, prefixes)?;
    #[allow(unreachable_patterns)]
    Ok(match object {
        Term::NamedNode(iri) => format!(
            "    <{name}{declaration} rdf:resource=\"{}\"/>\n",
            escape(iri.as_str())?
        ),
        Term::BlankNode(blank) => format!(
            "    <{name}{declaration} rdf:nodeID=\"{}\"/>\n",
            node_id(blank.as_str())?
        ),
        Term::Literal(literal) => {
            let attribute = if let Some(language) = literal.language() {
                format!(" xml:lang=\"{}\"", escape(language)?)
            } else if literal.datatype() == xsd::STRING {
                String::new()
            } else {
                format!(" rdf:datatype=\"{}\"", escape(literal.datatype().as_str())?)
            };
            format!(
                "    <{name}{declaration}{attribute}>{}</{name}>\n",
                escape(literal.value())?
            )
        }
        _ => return Err(LodError::unsupported("RDF 1.2 triple terms")),
    })
}
