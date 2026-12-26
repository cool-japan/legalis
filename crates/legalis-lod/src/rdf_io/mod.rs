//! Reading and writing RDF: Turtle, N-Triples, RDF/XML, JSON-LD and TriG.
//!
//! Every writer of the crate goes through this module. A [`Triple`] holds
//! strings; before anything is written each of its terms is resolved
//! ([`PrefixMap::expand`]) and checked, so a document that is written can be
//! read back and says exactly what the triples said. A term that is not an
//! IRI, a blank node label or a language tag is refused with
//! [`LodError::InvalidUri`].
//!
//! Output is deterministic: subjects appear in the order of their first
//! triple, statements in input order, prefixes sorted, and a statement that
//! is repeated is written once.
//!
//! The readers are those of the `oxixml` crates. They never load a remote
//! JSON-LD context. A document that would expand to far more than its own
//! size is refused, and so are entities of RDF/XML that refer to others.

mod bounds;
mod json_ld;
mod prefixes;
mod turtle;
mod xml;

pub use prefixes::PrefixMap;

pub(crate) use json_ld::{
    context as json_ld_context, named_graph as json_ld_graph, nodes as json_ld_nodes,
    rooted as json_ld_rooted,
};
pub(crate) use turtle::{header as turtle_header, subjects as turtle_subjects};
pub(crate) use xml::{header as xml_header, subjects as xml_subjects};

use crate::types::{LodError, LodResult, Namespaces, RdfFormat, RdfValue, Triple};
use oxixml_model as model;
use std::collections::HashSet;

/// A statement in a graph of a dataset.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Quad {
    /// Name of the graph (an IRI, a prefixed name or `_:label`); `None` for
    /// the default graph.
    pub graph: Option<String>,
    /// The statement.
    pub triple: Triple,
}

impl Quad {
    /// A statement of the default graph.
    #[must_use]
    pub fn new(triple: Triple) -> Self {
        Self {
            graph: None,
            triple,
        }
    }

    /// A statement of the graph called `graph`.
    #[must_use]
    pub fn in_graph(graph: impl Into<String>, triple: Triple) -> Self {
        Self {
            graph: Some(graph.into()),
            triple,
        }
    }
}

/// Statements sharing a subject, in order.
pub(crate) struct SubjectGroup {
    pub(crate) subject: model::NamedOrBlankNode,
    pub(crate) statements: Vec<(model::NamedNode, model::Term)>,
}

/// Groups by subject in order of first appearance, without repetitions.
pub(crate) fn group(triples: &[Triple], prefixes: &PrefixMap) -> LodResult<Vec<SubjectGroup>> {
    let mut index = std::collections::HashMap::new();
    let mut groups: Vec<SubjectGroup> = Vec::new();
    let mut seen = HashSet::new();
    for triple in triples {
        let triple = prefixes.to_model(triple)?;
        if !seen.insert(triple.clone()) {
            continue;
        }
        let at = *index.entry(triple.subject.clone()).or_insert_with(|| {
            groups.push(SubjectGroup {
                subject: triple.subject.clone(),
                statements: Vec::new(),
            });
            groups.len() - 1
        });
        if let Some(group) = groups.get_mut(at) {
            group.statements.push((triple.predicate, triple.object));
        }
    }
    Ok(groups)
}

/// Writes one graph.
///
/// For [`RdfFormat::TriG`] the statements form the default graph; use
/// [`write_quads`] to name one.
///
/// # Errors
///
/// [`LodError::InvalidUri`] for a term that is not valid RDF, and
/// [`LodError::SerializationError`] for a statement the syntax cannot
/// express (an XML-forbidden control character or a predicate that is not an
/// XML name in RDF/XML).
pub fn write(format: RdfFormat, triples: &[Triple], namespaces: &Namespaces) -> LodResult<String> {
    let prefixes = PrefixMap::new(namespaces)?;
    match format {
        RdfFormat::Turtle => {
            let mut out = turtle_header(&prefixes);
            out.push_str(&turtle_subjects(&group(triples, &prefixes)?, &prefixes, ""));
            Ok(out)
        }
        RdfFormat::NTriples => n_triples(triples, &prefixes),
        RdfFormat::RdfXml => {
            let mut out = xml_header(&prefixes);
            out.push_str(&xml_subjects(&group(triples, &prefixes)?, &prefixes)?);
            out.push_str("</rdf:RDF>\n");
            Ok(out)
        }
        RdfFormat::JsonLd => json_ld::document(&[(None, triples.to_vec())], &prefixes),
        RdfFormat::TriG => trig(&[(None, triples.to_vec())], &prefixes),
    }
}

/// The full IRI of a name with a standard prefix; `None` for any other text.
pub(crate) fn standard_iri(text: &str) -> Option<String> {
    let (prefix, local) = text.split_once(':')?;
    Namespaces::standard_prefixes()
        .into_iter()
        .find(|(known, _)| *known == prefix && !local.starts_with("//"))
        .map(|(_, iri)| format!("{iri}{local}"))
}

/// Turtle for the functions of 0.1.6 that cannot report an error: every
/// term is escaped so that it stays one term, but an IRI may be other than
/// the text that was given.
pub(crate) fn sanitized_turtle(triples: &[Triple]) -> String {
    fn name(text: &str) -> String {
        if let Some(label) = text.strip_prefix("_:") {
            return format!(
                "_:b{}",
                legalis_crypto::encoding::hex_encode(label.as_bytes())
            );
        }
        crate::iri::iri_ref(standard_iri(text).as_deref().unwrap_or(text))
    }
    let mut out = String::new();
    for triple in triples {
        let object = match &triple.object {
            RdfValue::Uri(text) => name(text),
            RdfValue::BlankNode(label) => name(&format!("_:{label}")),
            RdfValue::Literal(text, language) => {
                let mut literal = crate::iri::string_literal(text);
                if let Some(language) = language {
                    literal.push('@');
                    literal.extend(language.chars().filter(|c| c.is_ascii_alphabetic()));
                }
                literal
            }
            RdfValue::TypedLiteral(text, datatype) => {
                format!("{}^^{}", crate::iri::string_literal(text), name(datatype))
            }
        };
        out.push_str(&format!(
            "{} {} {object} .\n",
            name(&triple.subject),
            name(&triple.predicate)
        ));
    }
    out
}

/// Writes a dataset.
///
/// # Errors
///
/// As [`write()`]; also [`LodError::unsupported`] when a statement is in a
/// named graph and the format has none (only TriG and JSON-LD do).
pub fn write_quads(
    format: RdfFormat,
    quads: &[Quad],
    namespaces: &Namespaces,
) -> LodResult<String> {
    let mut graphs: Vec<(Option<String>, Vec<Triple>)> = Vec::new();
    let mut index = std::collections::HashMap::new();
    for quad in quads {
        let at = *index.entry(quad.graph.clone()).or_insert_with(|| {
            graphs.push((quad.graph.clone(), Vec::new()));
            graphs.len() - 1
        });
        if let Some((_, triples)) = graphs.get_mut(at) {
            triples.push(quad.triple.clone());
        }
    }
    let prefixes = PrefixMap::new(namespaces)?;
    match format {
        RdfFormat::TriG => trig(&graphs, &prefixes),
        RdfFormat::JsonLd => json_ld::document(&graphs, &prefixes),
        RdfFormat::Turtle | RdfFormat::NTriples | RdfFormat::RdfXml => {
            if graphs.iter().any(|(name, _)| name.is_some()) {
                return Err(LodError::unsupported(format!(
                    "named graphs in {}",
                    format.mime_type()
                )));
            }
            let triples = graphs.pop().map(|(_, t)| t).unwrap_or_default();
            write(format, &triples, namespaces)
        }
    }
}

pub(crate) fn n_triples(triples: &[Triple], prefixes: &PrefixMap) -> LodResult<String> {
    let mut out = String::new();
    for triple in triples {
        out.push_str(&prefixes.to_model(triple)?.to_string());
        out.push_str(" .\n");
    }
    Ok(out)
}

fn trig(graphs: &[(Option<String>, Vec<Triple>)], prefixes: &PrefixMap) -> LodResult<String> {
    let mut out = turtle_header(prefixes);
    for (name, triples) in graphs {
        out.push_str(&trig_block(name.as_deref(), triples, prefixes)?);
    }
    Ok(out)
}

/// One `{ ... }` block of a TriG document.
pub(crate) fn trig_block(
    name: Option<&str>,
    triples: &[Triple],
    prefixes: &PrefixMap,
) -> LodResult<String> {
    let mut out = String::new();
    if let Some(name) = name {
        out.push_str(&prefixes.subject(name)?.to_string());
        out.push(' ');
    }
    out.push_str("{\n");
    out.push_str(&turtle_subjects(
        &group(triples, prefixes)?,
        prefixes,
        "    ",
    ));
    out.push_str("}\n\n");
    Ok(out)
}

/// Reads one graph. Terms come back as full IRIs (see
/// [`PrefixMap::compact_triple`] for the prefixed names the exporters use)
/// and blank node subjects as `_:label`.
///
/// # Errors
///
/// [`LodError::SerializationError`] with the position of a syntax error, and
/// [`LodError::unsupported`] when the document holds a named graph (use
/// [`parse_quads`]).
pub fn parse(format: RdfFormat, text: &str, base: Option<&str>) -> LodResult<Vec<Triple>> {
    parse_quads(format, text, base)?
        .into_iter()
        .map(only_graph)
        .collect()
}

fn only_graph(quad: Quad) -> LodResult<Triple> {
    match quad.graph {
        None => Ok(quad.triple),
        Some(name) => Err(LodError::unsupported(format!(
            "reading the named graph {name} as a single graph"
        ))),
    }
}

fn syntax(format: RdfFormat, error: impl std::fmt::Display) -> LodError {
    LodError::SerializationError(format!("{} syntax: {error}", format.mime_type()))
}

/// Reads a dataset. In a format without named graphs every statement is in
/// the default graph.
///
/// # Errors
///
/// [`LodError::SerializationError`] with the position of a syntax error, or
/// when the document expands to more than 64 MiB and 100 times its size, and
/// [`LodError::InvalidUri`] when `base` is not an absolute IRI.
pub fn parse_quads(format: RdfFormat, text: &str, base: Option<&str>) -> LodResult<Vec<Quad>> {
    macro_rules! based {
        ($parser:expr) => {
            match base {
                None => $parser,
                Some(base) => $parser
                    .with_base_iri(base)
                    .map_err(|e| LodError::InvalidUri(format!("{base:?}: {e}")))?,
            }
        };
    }
    let mut output = bounds::Output::of(text);
    macro_rules! collect {
        ($iterator:expr) => {
            $iterator
                .map(|item| output.admit(read_item(item.map_err(|e| syntax(format, e))?)?))
                .collect()
        };
    }
    match format {
        RdfFormat::Turtle => {
            collect!(based!(oxixml_turtle::TurtleParser::new()).for_slice(text))
        }
        RdfFormat::NTriples => collect!(oxixml_turtle::NTriplesParser::new().for_slice(text)),
        RdfFormat::TriG => collect!(based!(oxixml_turtle::TriGParser::new()).for_slice(text)),
        RdfFormat::RdfXml => {
            bounds::check_xml(text, base)?;
            collect!(based!(oxixml_rdfxml::RdfXmlParser::new()).for_slice(text))
        }
        RdfFormat::JsonLd => {
            bounds::check_json_ld(text, base)?;
            collect!(based!(oxixml_jsonld::JsonLdParser::new()).for_slice(text))
        }
    }
}

/// Reads one graph of a JSON-LD document whose remote contexts `context`
/// knows by their URLs.
///
/// # Errors
///
/// As [`parse`]; a context that is not known is a syntax error.
#[cfg(feature = "ldn")]
pub(crate) fn parse_json_ld_with(
    text: &str,
    base: &str,
    context: fn(&str) -> Option<&'static str>,
) -> LodResult<Vec<Triple>> {
    use oxixml_jsonld::{JsonLdErrorCode, JsonLdParser, LoadDocumentError, RemoteDocument};
    let format = RdfFormat::JsonLd;
    let load = move |url: &str, _: &oxixml_jsonld::LoadDocumentOptions| {
        context(url)
            .map(|text| RemoteDocument::new(text.as_bytes(), url))
            .ok_or_else(|| {
                LoadDocumentError::new(
                    format!("the context {url} is not known"),
                    JsonLdErrorCode::LoadingRemoteContextFailed,
                )
            })
    };
    bounds::check_json_ld(text, Some(base))?;
    let mut output = bounds::Output::of(text);
    JsonLdParser::new()
        .with_base_iri(base)
        .map_err(|e| LodError::InvalidUri(format!("{base:?}: {e}")))?
        .for_slice(text)
        .with_loader(oxixml_jsonld::ClosureLoader::new(load))
        .map(|item| only_graph(output.admit(read_item(item.map_err(|e| syntax(format, e))?)?)?))
        .collect()
}

fn subject_text(subject: &model::NamedOrBlankNode) -> String {
    match subject {
        model::NamedOrBlankNode::NamedNode(node) => node.as_str().to_string(),
        model::NamedOrBlankNode::BlankNode(node) => node.to_string(),
    }
}

/// Converts a term of the RDF model. The value carries full IRIs.
pub(crate) fn from_model_term(term: &model::Term) -> LodResult<RdfValue> {
    // Another crate of the build may switch on RDF 1.2 triple terms.
    #[allow(unreachable_patterns)]
    Ok(match term {
        model::Term::NamedNode(node) => RdfValue::Uri(node.as_str().to_string()),
        model::Term::BlankNode(node) => RdfValue::BlankNode(node.as_str().to_string()),
        model::Term::Literal(literal) => {
            if let Some(language) = literal.language() {
                RdfValue::lang_string(literal.value(), language)
            } else if literal.datatype() == model::vocab::xsd::STRING {
                RdfValue::string(literal.value())
            } else {
                RdfValue::TypedLiteral(
                    literal.value().to_string(),
                    literal.datatype().as_str().to_string(),
                )
            }
        }
        _ => return Err(LodError::unsupported("RDF 1.2 triple terms")),
    })
}

pub(crate) fn from_model_triple(triple: &model::Triple) -> LodResult<Triple> {
    Ok(Triple {
        subject: subject_text(&triple.subject),
        predicate: triple.predicate.as_str().to_string(),
        object: from_model_term(&triple.object)?,
    })
}

/// What the readers yield: triples or quads.
trait Statement {
    fn into_quad(self) -> model::Quad;
}

impl Statement for model::Quad {
    fn into_quad(self) -> model::Quad {
        self
    }
}

impl Statement for model::Triple {
    fn into_quad(self) -> model::Quad {
        self.in_graph(model::GraphName::DefaultGraph)
    }
}

fn read_item(item: impl Statement) -> LodResult<Quad> {
    from_model_quad(item.into_quad())
}

fn from_model_quad(quad: model::Quad) -> LodResult<Quad> {
    let graph = match &quad.graph_name {
        model::GraphName::DefaultGraph => None,
        model::GraphName::NamedNode(node) => Some(node.as_str().to_string()),
        model::GraphName::BlankNode(node) => Some(node.to_string()),
    };
    Ok(Quad {
        graph,
        triple: from_model_triple(&quad.into_triple())?,
    })
}

#[cfg(test)]
mod tests;
