//! JSON-LD 1.1 documents.

use super::{PrefixMap, SubjectGroup, group};
use crate::types::{LodError, LodResult, Triple};
use oxixml_model::{NamedOrBlankNode, Term, vocab::rdf, vocab::xsd};
use serde_json::{Map, Value, json};

/// The `@context`: one entry per prefix.
pub(crate) fn context(prefixes: &PrefixMap) -> Value {
    let mut map = Map::new();
    for (prefix, iri) in prefixes.iter().filter(|(prefix, _)| !prefix.is_empty()) {
        let usable = iri.ends_with([':', '/', '?', '#', '[', ']', '@']);
        let value = if usable {
            json!(iri)
        } else {
            json!({ "@id": iri, "@prefix": true })
        };
        map.insert(prefix.to_string(), value);
    }
    Value::Object(map)
}

/// A prefixed name, or the IRI itself where it cannot be read as one.
fn name(iri: &str, prefixes: &PrefixMap) -> LodResult<String> {
    if let Some(name) = prefixes.compact(iri) {
        return Ok(name);
    }
    if let Some((scheme, rest)) = iri.split_once(':')
        && !rest.starts_with("//")
        && prefixes.namespace(scheme).is_some()
    {
        return Err(LodError::SerializationError(format!(
            "JSON-LD would read <{iri}> with the prefix {scheme:?}"
        )));
    }
    Ok(iri.to_string())
}

fn subject_id(subject: &NamedOrBlankNode, prefixes: &PrefixMap) -> LodResult<String> {
    match subject {
        NamedOrBlankNode::NamedNode(iri) => name(iri.as_str(), prefixes),
        NamedOrBlankNode::BlankNode(blank) => Ok(blank.to_string()),
    }
}

fn object(value: &Term, prefixes: &PrefixMap) -> LodResult<Value> {
    #[allow(unreachable_patterns)]
    Ok(match value {
        Term::NamedNode(iri) => json!({ "@id": name(iri.as_str(), prefixes)? }),
        Term::BlankNode(blank) => json!({ "@id": blank.to_string() }),
        Term::Literal(literal) => {
            if let Some(language) = literal.language() {
                json!({ "@value": literal.value(), "@language": language })
            } else if literal.datatype() == xsd::STRING {
                json!(literal.value())
            } else {
                json!({
                    "@value": literal.value(),
                    "@type": name(literal.datatype().as_str(), prefixes)?,
                })
            }
        }
        _ => return Err(LodError::unsupported("RDF 1.2 triple terms")),
    })
}

fn push(map: &mut Map<String, Value>, key: &str, value: Value) {
    match map.get_mut(key) {
        None => {
            map.insert(key.to_string(), value);
        }
        Some(Value::Array(items)) => items.push(value),
        Some(first) => {
            let earlier = first.take();
            *first = Value::Array(vec![earlier, value]);
        }
    }
}

/// One node object per subject.
pub(crate) fn nodes(
    groups: &[SubjectGroup],
    prefixes: &PrefixMap,
) -> LodResult<Vec<Map<String, Value>>> {
    let mut out = Vec::with_capacity(groups.len());
    for group in groups {
        let mut map = Map::new();
        map.insert(
            "@id".to_string(),
            json!(subject_id(&group.subject, prefixes)?),
        );
        for (predicate, value) in &group.statements {
            match value {
                Term::NamedNode(class) if *predicate == rdf::TYPE => {
                    push(&mut map, "@type", json!(name(class.as_str(), prefixes)?));
                }
                _ => {
                    let key = name(predicate.as_str(), prefixes)?;
                    push(&mut map, &key, object(value, prefixes)?);
                }
            }
        }
        out.push(map);
    }
    Ok(out)
}

pub(crate) fn pretty(value: &Value) -> LodResult<String> {
    serde_json::to_string_pretty(value).map_err(|e| LodError::SerializationError(e.to_string()))
}

/// The object of a named graph.
pub(crate) fn named_graph(
    graph: &str,
    nodes: Vec<Map<String, Value>>,
    prefixes: &PrefixMap,
) -> LodResult<Value> {
    Ok(json!({
        "@id": subject_id(&prefixes.subject(graph)?, prefixes)?,
        "@graph": nodes,
    }))
}

/// A document of `@context` and `@graph`.
pub(super) fn document(
    graphs: &[(Option<String>, Vec<Triple>)],
    prefixes: &PrefixMap,
) -> LodResult<String> {
    let mut items = Vec::new();
    for (graph_name, triples) in graphs {
        let nodes = nodes(&group(triples, prefixes)?, prefixes)?;
        match graph_name {
            None => items.extend(nodes.into_iter().map(Value::Object)),
            Some(graph_name) => items.push(named_graph(graph_name, nodes, prefixes)?),
        }
    }
    pretty(&json!({ "@context": context(prefixes), "@graph": items }))
}

/// A document whose root is the node of `root`; the other nodes follow in
/// `@included`.
pub(crate) fn rooted(root: &str, triples: &[Triple], prefixes: &PrefixMap) -> LodResult<String> {
    let id = subject_id(&prefixes.subject(root)?, prefixes)?;
    let mut others = Vec::new();
    let mut document = Map::new();
    document.insert("@context".to_string(), context(prefixes));
    for node in nodes(&group(triples, prefixes)?, prefixes)? {
        if node.get("@id").and_then(Value::as_str) == Some(id.as_str()) {
            document.extend(node);
        } else {
            others.push(Value::Object(node));
        }
    }
    if !others.is_empty() {
        document.insert("@included".to_string(), Value::Array(others));
    }
    pretty(&Value::Object(document))
}
