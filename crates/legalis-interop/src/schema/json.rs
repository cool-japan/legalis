//! JSON against JSON Schema.

use super::{Schema, SchemaType};
use crate::{InteropError, InteropResult};
use jsonschema::{Retrieve, Uri};
use serde_json::Value;
use std::collections::HashMap;

/// Finds schema documents among those that were given, and nowhere else.
pub(super) struct Given(HashMap<String, Value>);

impl Given {
    pub(super) fn new(documents: &HashMap<String, String>) -> InteropResult<Self> {
        let parse = |(uri, text): (&String, &String)| {
            let value = serde_json::from_str(text).map_err(|e| {
                InteropError::ValidationError(format!("the schema document '{uri}': {e}"))
            })?;
            Ok((uri.trim_end_matches('#').to_string(), value))
        };
        documents
            .iter()
            .map(parse)
            .collect::<InteropResult<_>>()
            .map(Self)
    }
}

impl Retrieve for Given {
    fn retrieve(
        &self,
        uri: &Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let uri = uri.as_str();
        let found = self.0.get(uri.trim_end_matches('#')).or_else(|| {
            // A relative reference in a schema without an `$id`.
            self.0.get(uri.strip_prefix("json-schema:///")?)
        });
        found.cloned().ok_or_else(|| {
            format!("the schema document '{uri}' is not given; nothing is fetched").into()
        })
    }
}

/// Reads the text of a JSON Schema.
pub(super) fn parse(schema: &Schema) -> InteropResult<Value> {
    if schema.schema_type != SchemaType::JsonSchema {
        return Err(InteropError::ValidationError(format!(
            "a schema of the type {:?} does not describe JSON",
            schema.schema_type
        )));
    }
    serde_json::from_str(&schema.content)
        .map_err(|e| InteropError::ValidationError(format!("the JSON Schema is not JSON: {e}")))
}

/// The errors of `json`; none when it is valid.
pub(super) fn validate(
    schema: &Schema,
    documents: &HashMap<String, String>,
    json: &str,
) -> InteropResult<Vec<String>> {
    let schema = parse(schema)?;
    let validator = jsonschema::options()
        .with_retriever(Given::new(documents)?)
        .build(&schema)
        .map_err(|e| {
            let at = e.schema_path().to_string();
            InteropError::ValidationError(format!("the JSON Schema cannot be used: {e} ({at})"))
        })?;
    let instance: Value = match serde_json::from_str(json) {
        Ok(value) => value,
        Err(error) => return Ok(vec![format!("Invalid JSON: {error}")]),
    };
    let describe = |error: jsonschema::ValidationError<'_>| {
        let path = error.instance_path().to_string();
        let path = if path.is_empty() { "/" } else { &path };
        format!("{path}: {error} [{}]", error.schema_path())
    };
    Ok(validator.iter_errors(&instance).map(describe).collect())
}
