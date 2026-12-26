//! From a JSON-LD document to canonical N-Quads, refusing documents of which
//! a part would be dropped on the way.

use super::ContextSet;
use crate::credential_proof::{ProofError, malformed};
use oxixml_jsonld::{
    ClosureLoader, JsonLdErrorCode, JsonLdOptions, JsonValue, LoadDocumentError,
    LoadDocumentOptions, RemoteDocument,
};
use oxixml_model::{BlankNode, Literal, NamedNode};
use serde_json::{Value, json};

/// Terms that no context defines get IRIs that begin with this one. The top
/// level domain `invalid` belongs to nobody (RFC 2606).
const UNDEFINED: &str = "https://undefined.invalid/";
/// Takes the place of a text that JSON-LD could take for a keyword.
const PLACEHOLDER: &str = "https://placeholder.invalid/";

/// Most bytes of a document.
const MAX_BYTES: usize = 4 << 20;
/// Most levels of a document.
const MAX_DEPTH: usize = 64;

/// The canonical N-Quads (RDFC-1.0) of a document.
pub(super) fn canonical_n_quads(
    document: &Value,
    contexts: &ContextSet,
) -> Result<String, ProofError> {
    check_json(document, contexts, 0)?;
    let bytes = serde_json::to_vec(document).map_err(malformed)?;
    if bytes.len() > MAX_BYTES {
        return Err(malformed("the document is too large"));
    }
    let quads = to_rdf(&bytes, contexts)?;
    check_expansion(&expand(&bytes, contexts)?)?;
    // Text such as "@home" is dropped where an identifier is expected, but
    // stays where text is.
    let mut replaced = document.clone();
    if replace_keywords(&mut replaced) {
        let bytes = serde_json::to_vec(&replaced).map_err(malformed)?;
        if to_rdf(&bytes, contexts)?.len() != quads.len() {
            return Err(malformed("an identifier or type that begins with @"));
        }
    }
    let canonical = oxixml_canon::canonicalize_quads(quads).map_err(malformed)?;
    Ok(canonical.into_canonical_n_quads())
}

/// What can be seen in the JSON: members and values that expansion passes
/// over, and contexts that are not known.
fn check_json(value: &Value, contexts: &ContextSet, depth: usize) -> Result<(), ProofError> {
    if depth > MAX_DEPTH {
        return Err(malformed("the document is nested too deeply"));
    }
    match value {
        Value::Null => Err(malformed("a member without a value (null)")),
        Value::Number(number) => check_number(number),
        Value::Array(items) if items.is_empty() => Err(malformed("an empty list")),
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| check_json(item, contexts, depth + 1)),
        Value::Object(members) => {
            for (name, member) in members {
                match name.as_str() {
                    "@context" => check_context(member, contexts)?,
                    "@id" | "@type" | "@value" | "@language" | "@list" | "@set" => {
                        check_json(member, contexts, depth + 1)?;
                    }
                    _ if name.starts_with('@') || name.starts_with("_:") => {
                        return Err(malformed(format!("the member {name:?}")));
                    }
                    _ => check_json(member, contexts, depth + 1)?,
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_context(context: &Value, contexts: &ContextSet) -> Result<(), ProofError> {
    let known = |entry: &Value| match entry.as_str() {
        Some(url) if contexts.document(url).is_some() => Ok(()),
        Some(url) => Err(malformed(format!("the context {url} is not known"))),
        None => Err(malformed("a context that is no URL")),
    };
    match context {
        Value::Array(entries) if !entries.is_empty() => entries.iter().try_for_each(known),
        entry => known(entry),
    }
}

fn load(
    contexts: &ContextSet,
) -> ClosureLoader<
    impl Fn(&str, &LoadDocumentOptions) -> Result<RemoteDocument, LoadDocumentError> + use<'_>,
> {
    ClosureLoader::new(|url: &str, _: &LoadDocumentOptions| {
        contexts
            .document(url)
            .map(|text| RemoteDocument::new(text.as_bytes(), url))
            .ok_or_else(|| {
                LoadDocumentError::new(
                    format!("the context {url} is not known"),
                    JsonLdErrorCode::LoadingRemoteContextFailed,
                )
            })
    })
}

fn to_rdf(document: &[u8], contexts: &ContextSet) -> Result<Vec<oxixml_model::Quad>, ProofError> {
    let loader = load(contexts);
    let document = JsonValue::from_slice(document).map_err(malformed)?;
    let options = JsonLdOptions::new().with_loader(&loader);
    oxixml_jsonld::to_rdf(document, &options).map_err(malformed)
}

/// Checks that members are written with their short names.
///
/// The signature covers what a document means: `validUntil` may be replaced
/// by its full IRI, or stand at another place that speaks of the same thing.
/// Whoever reads the member would then miss it. So every value that the
/// document gives its subject for one of these IRIs has to be one of the
/// member with the short name.
pub(super) fn check_members(
    document: &Value,
    names: &[(&str, &str)],
    contexts: &ContextSet,
) -> Result<(), ProofError> {
    let bytes = serde_json::to_vec(document).map_err(malformed)?;
    let expanded = expand(&bytes, contexts)?;
    let root = match expanded.as_array().map(Vec::as_slice) {
        Some([Value::Object(root)]) => root,
        _ => return Err(malformed("the document does not speak of one thing")),
    };
    let id = root.get("@id").and_then(Value::as_str);
    if id.is_some_and(|id| id.starts_with("_:")) {
        return Err(malformed("the identifier of the document is a blank node"));
    }
    let count = |value: Option<&Value>| match value {
        None => 0,
        Some(Value::Array(items)) => items.len(),
        Some(_) => 1,
    };
    for (short, iri) in names {
        if count(root.get(*iri)) != count(document.get(*short)) {
            return Err(malformed(format!("{iri} is not only written as {short:?}")));
        }
    }
    let mut open: Vec<&Value> = root.values().collect();
    while let Some(value) = open.pop() {
        match value {
            Value::Array(items) => open.extend(items),
            Value::Object(members) => {
                if id.is_some() && members.get("@id").and_then(Value::as_str) == id {
                    for (short, iri) in names {
                        if members.contains_key(*iri) {
                            return Err(malformed(format!(
                                "{short:?} of the document stands at another place"
                            )));
                        }
                    }
                }
                open.extend(members.values());
            }
            _ => {}
        }
    }
    Ok(())
}

/// JSON-LD writes 16 digits of a number, and other programs read integers
/// exactly up to 2^53. Beyond that two numbers would have one signature.
fn check_number(number: &serde_json::Number) -> Result<(), ProofError> {
    const EXACT: u64 = (1 << 53) - 1;
    let exact = if let Some(n) = number.as_i64() {
        n.unsigned_abs() <= EXACT
    } else if let Some(n) = number.as_u64() {
        n <= EXACT
    } else {
        number
            .as_f64()
            .is_some_and(|n| format!("{n:.15e}").parse() == Ok(n))
    };
    if exact {
        Ok(())
    } else {
        Err(malformed(format!(
            "the number {number} has too many digits; write it as a text"
        )))
    }
}

/// Expands the document so that what no context defines stays, under
/// [`UNDEFINED`].
fn expand(document: &[u8], contexts: &ContextSet) -> Result<Value, ProofError> {
    let loader = load(contexts);
    let document = JsonValue::from_slice(document).map_err(malformed)?;
    let vocabulary = serde_json::to_vec(&json!({ "@vocab": UNDEFINED })).map_err(malformed)?;
    let mut options = JsonLdOptions::new()
        .with_loader(&loader)
        .with_base(UNDEFINED);
    options.expand_context = Some(JsonValue::from_slice(&vocabulary).map_err(malformed)?);
    let expanded = oxixml_jsonld::expand(document, &options).map_err(malformed)?;
    serde_json::from_str(&expanded.to_json_string()).map_err(malformed)
}

fn check_iri(text: &str) -> Result<(), ProofError> {
    if let Some(term) = text.strip_prefix(UNDEFINED) {
        return Err(malformed(format!("no context defines {term:?}")));
    }
    NamedNode::new(text)
        .map(|_| ())
        .map_err(|e| malformed(format!("{text:?}: {e}")))
}

fn check_identifier(value: &Value) -> Result<(), ProofError> {
    let text = value
        .as_str()
        .ok_or_else(|| malformed(format!("{value} is no identifier")))?;
    match text.strip_prefix("_:") {
        Some(label) => BlankNode::new(label).map(|_| ()).map_err(malformed),
        None => check_iri(text),
    }
}

/// Everything in an expanded document has to have a place in RDF.
fn check_expansion(value: &Value) -> Result<(), ProofError> {
    let members = match value {
        Value::Array(items) => return items.iter().try_for_each(check_expansion),
        Value::Object(members) => members,
        other => return Err(malformed(format!("the value {other} without a property"))),
    };
    let is_value = members.contains_key("@value");
    for (name, member) in members {
        match name.as_str() {
            // Checked together with their types here.
            "@value" => {}
            "@type" if is_value => {
                if member != "@json" {
                    check_iri(member.as_str().unwrap_or_default())?;
                }
            }
            "@type" => match member {
                Value::Array(types) => types.iter().try_for_each(check_identifier)?,
                one => check_identifier(one)?,
            },
            "@id" => check_identifier(member)?,
            "@language" => {
                Literal::new_language_tagged_literal("", member.as_str().unwrap_or_default())
                    .map_err(malformed)?;
            }
            "@list" | "@set" | "@graph" => check_expansion(member)?,
            _ if name.starts_with('@') => {
                return Err(malformed(format!("{name}, which has no place in RDF")));
            }
            _ => {
                check_iri(name)?;
                check_expansion(member)?;
            }
        }
    }
    Ok(())
}

/// Replaces every text that has the form of a keyword. Whether there was one.
fn replace_keywords(value: &mut Value) -> bool {
    match value {
        Value::String(text) => {
            let keyword = text.strip_prefix('@').is_some_and(|rest| {
                !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphabetic())
            });
            if keyword {
                *text = format!("{PLACEHOLDER}{}", &text[1..]);
            }
            keyword
        }
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |found, item| replace_keywords(item) | found),
        Value::Object(members) => members
            .iter_mut()
            .filter(|(name, member)| {
                *name != "@context" && !(*name == "@type" && **member == "@json")
            })
            .fold(false, |found, (_, member)| replace_keywords(member) | found),
        _ => false,
    }
}
