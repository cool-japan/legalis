//! XML against XML Schema and RELAX NG.

use super::model::Model;
use super::{Schema, SchemaType};
use crate::{InteropError, InteropResult};
use oxixml_dom::build::EntityPolicy;
use oxixml_dom::{BuilderOptions, Document, NodeId, NodeKind};
use oxixml_relaxng::{RelaxNg, RelaxNgBuilder};
use oxixml_schema::{ResolvedSchema, SchemaError, SchemaSet, XsdVersion};
use std::collections::HashMap;

/// Location of the registered schema, for the messages about it.
const MAIN: &str = "schema";

/// Finds schema documents among those that were given, and nowhere else.
#[derive(Debug, Clone)]
struct Given(HashMap<String, String>);

impl Given {
    /// By the location as written, or without the `./` in front of it.
    fn find(&self, location: &str) -> Option<(&String, &String)> {
        let short = location.trim_start_matches("./");
        self.0
            .get_key_value(location)
            .or_else(|| self.0.get_key_value(short))
    }
}

impl oxixml_schema::SchemaResolver for Given {
    fn resolve(
        &mut self,
        location: &str,
        _base: Option<&str>,
    ) -> Result<Option<ResolvedSchema>, SchemaError> {
        match self.find(location) {
            Some((uri, text)) => Ok(Some(ResolvedSchema {
                uri: uri.clone(),
                text: text.clone(),
            })),
            // A schema that is incomplete would accept or refuse documents
            // for the wrong reason.
            None => Err(SchemaError::new(
                "src-resolve",
                format!("the schema document '{location}' is not given; nothing is fetched"),
            )),
        }
    }
}

impl oxixml_relaxng::SchemaResolver for Given {
    fn resolve(&self, uri: &str) -> Result<String, oxixml_relaxng::ResolveError> {
        let location = uri.strip_prefix(BASE).unwrap_or(uri);
        let found = self.find(location).map(|(_, text)| text.clone());
        found.ok_or_else(|| {
            oxixml_relaxng::ResolveError::new(format!(
                "the schema document '{location}' is not given; nothing is fetched"
            ))
        })
    }
}

/// What relative locations in a RELAX NG schema are resolved against.
const BASE: &str = "given:///";

fn not_a_schema(what: &str, error: &dyn std::fmt::Display) -> InteropError {
    InteropError::ValidationError(format!("the {what} cannot be used: {error}"))
}

/// Compiles an XML Schema: as version 1.0, or as 1.1 when it is not one.
pub(super) fn compile(
    text: &str,
    documents: &HashMap<String, String>,
) -> InteropResult<oxixml_schema::Schema> {
    compile_as(XsdVersion::V1_0, text, documents).or_else(|error| {
        compile_as(XsdVersion::V1_1, text, documents)
            .map_err(|_| not_a_schema("XML Schema", &error))
    })
}

pub(super) fn compile_as(
    version: XsdVersion,
    text: &str,
    documents: &HashMap<String, String>,
) -> Result<oxixml_schema::Schema, SchemaError> {
    let mut set = SchemaSet::new()
        .with_version(version)
        .with_resolver(Box::new(Given(documents.clone())));
    set.add_document(Some(MAIN), text)?;
    set.compile()
}

fn compile_relax_ng(text: &str, documents: &HashMap<String, String>) -> InteropResult<RelaxNg> {
    let builder = RelaxNgBuilder::new()
        .base_uri(BASE)
        .resolver(Box::new(Given(documents.clone())));
    let is_xml = text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<');
    let compiled = if !is_xml {
        builder.compile_compact(text)
    } else if text.contains("http://relaxng.org/ns/structure/1.0") {
        builder.compile_xml(text)
    } else {
        return Err(InteropError::UnsupportedFeature(
            "a custom schema for XML has to be RELAX NG, in the XML or the compact syntax"
                .to_string(),
        ));
    };
    compiled.map_err(|e| not_a_schema("RELAX NG schema", &e))
}

/// Parses `xml` as a conforming processor does: everything that XML 1.0 and
/// its namespaces call not well-formed is an error, a reference to an entity
/// without a declaration included.
pub(super) fn parse(xml: &str) -> Result<Document, String> {
    let options = BuilderOptions::new()
        .with_source_positions(true)
        .with_entity_policy(EntityPolicy::Strict)
        .with_well_formedness_checks(true);
    oxixml_dom::build::parse_str_with(xml, &options).map_err(|error| {
        let place = error.position().map(|p| place(p.line, p.column));
        let place = place.unwrap_or_default();
        format!("{place}not well-formed XML: {error}")
    })
}

/// The document element of a well-formed document.
pub(super) fn root(xml: &str) -> Result<super::Root, String> {
    let document = parse(xml)?;
    let element = document
        .document_element()
        .and_then(|node| document.element(node))
        .ok_or("the document has no document element")?;
    Ok(super::Root {
        name: element.local_name().to_string(),
        namespace: Some(element.namespace_uri().unwrap_or_default().to_string()),
    })
}

/// The errors of `xml`; none when it is valid.
pub(super) fn validate(
    schema: &Schema,
    documents: &HashMap<String, String>,
    xml: &str,
) -> InteropResult<Vec<String>> {
    match schema.schema_type {
        SchemaType::Xsd => {
            let compiled = compile(&schema.content, documents)?;
            let document = match parse(xml) {
                Ok(document) => document,
                Err(error) => return Ok(vec![error]),
            };
            let outcome = compiled.validate_document(&document);
            let describe = |error: &oxixml_schema::ValidationError| {
                let node = node_at(&document, error.path());
                let children = node.filter(|_| error.code().starts_with("cvc-complex-type.2.4."));
                let found = children.and_then(|n| expected(&compiled, &outcome.psvi, &document, n));
                let (child, note) = found.map_or((None, String::new()), |(child, names)| {
                    (child, format!("; expected: {names}"))
                });
                let position = child
                    .or(node)
                    .and_then(|node| document.source_position(node))
                    .map(|p| place(p.line, p.column))
                    .unwrap_or_default();
                let (path, code) = (error.path(), error.code());
                format!("{position}{path}: {}{note} [{code}]", error.message())
            };
            let errors: Vec<String> = outcome.errors.iter().map(describe).collect();
            if errors.is_empty() && !outcome.valid {
                return Ok(vec!["the document is not valid".to_string()]);
            }
            Ok(errors)
        }
        SchemaType::Custom => {
            let compiled = compile_relax_ng(&schema.content, documents)?;
            let errors = compiled.validate(xml).err().unwrap_or_default();
            let describe = |error: &oxixml_relaxng::RelaxNgError| {
                let position = error.position();
                if position.is_unknown() {
                    return error.message().to_string();
                }
                format!(
                    "line {}, column {}: {}",
                    position.line,
                    position.column,
                    error.message()
                )
            };
            Ok(errors.iter().map(describe).collect())
        }
        SchemaType::JsonSchema => Err(InteropError::ValidationError(
            "a JSON Schema does not describe XML".to_string(),
        )),
    }
}

/// The first child of an element that its content model does not allow (none
/// when a child is missing at the end), and what is allowed there.
fn expected(
    schema: &oxixml_schema::Schema,
    psvi: &oxixml_schema::Psvi,
    document: &Document,
    node: NodeId,
) -> Option<(Option<NodeId>, String)> {
    let model = Model::of(schema.complex_type(psvi.element(node)?.type_definition?)?);
    let mut state = model.start();
    for child in document.children(node) {
        let Some(element) = document.element(child) else {
            continue;
        };
        match model.read(
            schema,
            &state,
            element.namespace_uri(),
            element.local_name(),
        ) {
            Some(next) => state = next,
            None => return Some((Some(child), model.expected(schema, &state))),
        }
    }
    (!model.accepts(&state)).then(|| (None, model.expected(schema, &state)))
}

/// `line` and `column` count from 0, the message from 1.
fn place(line: u64, column: u64) -> String {
    format!("line {}, column {}: ", line + 1, column + 1)
}

/// The node at a path such as `/a[1]/b[2]/@c`.
fn node_at(document: &Document, path: &str) -> Option<NodeId> {
    let mut steps = path.split('/').filter(|step| !step.is_empty());
    let mut node = document.document_element()?;
    steps.next()?;
    for step in steps {
        if let Some(name) = step.strip_prefix('@') {
            return document.get_attribute_node(node, name).or(Some(node));
        }
        let (name, index) = match step.strip_suffix(']').and_then(|s| s.rsplit_once('[')) {
            Some((name, index)) => (name, index.parse::<usize>().ok()?),
            None => (step, 1),
        };
        node = document
            .children(node)
            .filter(|child| document.kind(*child) == Some(NodeKind::Element))
            .filter(|child| {
                let element = document.element(*child);
                element.is_some_and(|e| e.qualified_name() == name)
            })
            .nth(index.checked_sub(1)?)?;
    }
    Some(node)
}
