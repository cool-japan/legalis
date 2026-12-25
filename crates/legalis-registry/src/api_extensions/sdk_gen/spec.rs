//! The operations an SDK is generated from, read from an OpenAPI 3
//! document.
//!
//! Everything taken from the document that ends up in generated code is
//! checked here: operation ids and parameter names are plain identifiers,
//! paths use URL path characters only, and descriptions are reduced to a
//! safe character set before they become comments. A document that breaks
//! these rules is refused rather than escaped, so no generated program can
//! be steered by its input.

use serde_json::{Map, Value};

/// Largest OpenAPI document accepted.
pub const MAX_OPENAPI_BYTES: usize = 4 * 1024 * 1024;
/// Most operations accepted from one document.
pub const MAX_OPENAPI_OPERATIONS: usize = 512;
/// Longest identifier (operation id, parameter name) accepted.
pub const MAX_IDENTIFIER_LEN: usize = 64;
/// Longest operation path accepted.
pub const MAX_PATH_LEN: usize = 512;
/// Longest description kept for a doc comment.
pub const MAX_DOC_LEN: usize = 200;
const MAX_REF_DEPTH: usize = 8;

/// The statute operations of the legalis-api REST interface (version 1),
/// as an OpenAPI 3 document. [`super::SdkGenerator::generate`] generates
/// from it.
pub const LEGALIS_API_STATUTE_OPENAPI: &str = r##"{
  "openapi": "3.0.3",
  "info": {"title": "Legalis-RS API", "version": "1"},
  "paths": {
    "/api/v1/statutes": {
      "get": {
        "operationId": "listStatutes",
        "summary": "Lists all statutes with summary information.",
        "security": [{"ApiKeyAuth": []}, {"BearerAuth": []}],
        "responses": {"200": {"description": "List of statutes", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/StatuteListResponse"}}}}}
      },
      "post": {
        "operationId": "createStatute",
        "summary": "Creates a statute; the body is {\"statute\": {...}}.",
        "security": [{"ApiKeyAuth": []}, {"BearerAuth": []}],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object"}}}},
        "responses": {"201": {"description": "Created", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/StatuteResponse"}}}}}
      }
    },
    "/api/v1/statutes/search": {
      "get": {
        "operationId": "searchStatutes",
        "summary": "Searches statutes by title and precondition count, with offset pagination.",
        "security": [{"ApiKeyAuth": []}, {"BearerAuth": []}],
        "parameters": [
          {"name": "title", "in": "query", "schema": {"type": "string"}},
          {"name": "has_discretion", "in": "query", "schema": {"type": "boolean"}},
          {"name": "min_preconditions", "in": "query", "schema": {"type": "integer"}},
          {"name": "max_preconditions", "in": "query", "schema": {"type": "integer"}},
          {"name": "limit", "in": "query", "schema": {"type": "integer"}},
          {"name": "offset", "in": "query", "schema": {"type": "integer"}}
        ],
        "responses": {"200": {"description": "Matching statutes", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/StatuteListResponse"}}}}}
      }
    },
    "/api/v1/statutes/{id}": {
      "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
      "get": {
        "operationId": "getStatute",
        "summary": "Gets a statute by its id.",
        "security": [{"ApiKeyAuth": []}, {"BearerAuth": []}],
        "responses": {"200": {"description": "The statute", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/StatuteResponse"}}}}}
      },
      "delete": {
        "operationId": "deleteStatute",
        "summary": "Deletes a statute.",
        "security": [{"ApiKeyAuth": []}, {"BearerAuth": []}],
        "responses": {"204": {"description": "Deleted"}}
      }
    },
    "/api/v1/statutes/{id}/versions": {
      "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
      "get": {
        "operationId": "getStatuteVersions",
        "summary": "Lists the versions of a statute.",
        "security": [{"ApiKeyAuth": []}, {"BearerAuth": []}],
        "responses": {"200": {"description": "Versions", "content": {"application/json": {"schema": {"type": "object", "properties": {"data": {"type": "object"}}}}}}}
      }
    }
  },
  "components": {
    "schemas": {
      "StatuteResponse": {"type": "object", "properties": {"data": {"type": "object"}}},
      "StatuteListResponse": {
        "type": "object",
        "properties": {"data": {"type": "object", "properties": {"statutes": {"type": "array", "items": {"$ref": "#/components/schemas/StatuteSummary"}}}}}
      },
      "StatuteSummary": {
        "type": "object",
        "required": ["id", "title", "has_discretion", "precondition_count"],
        "properties": {
          "id": {"type": "string"},
          "title": {"type": "string"},
          "has_discretion": {"type": "boolean"},
          "precondition_count": {"type": "integer"}
        }
      }
    }
  }
}"##;

/// An HTTP method of an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub(super) fn upper(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }

    pub(super) fn pascal(self) -> &'static str {
        match self {
            Self::Get => "Get",
            Self::Post => "Post",
            Self::Put => "Put",
            Self::Patch => "Patch",
            Self::Delete => "Delete",
        }
    }
}

/// The type of a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParamType {
    Str,
    Int,
    Number,
    Bool,
}

/// A query parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct QueryParam {
    pub(super) name: String,
    pub(super) ty: ParamType,
    pub(super) required: bool,
}

/// What a successful answer carries, after the legalis-api envelope
/// (`{"data": ..., "meta": ...}`) is taken off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Returns {
    /// Nothing (204).
    Empty,
    /// The whole body (no `data` envelope).
    Raw,
    /// `data`.
    Data,
    /// The array `data.<field>`; `summaries` when its items are statute
    /// summaries.
    List { field: String, summaries: bool },
}

/// One operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Operation {
    /// The operation id (camelCase in legalis-api).
    pub(super) id: String,
    pub(super) method: Method,
    /// The path template, e.g. `/api/v1/statutes/{id}`.
    pub(super) path: String,
    /// The path parameters in template order.
    pub(super) path_params: Vec<String>,
    pub(super) query: Vec<QueryParam>,
    pub(super) has_body: bool,
    pub(super) returns: Returns,
    /// A description reduced to safe characters, or empty.
    pub(super) doc: String,
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && s.len() <= MAX_IDENTIFIER_LEN
}

/// Keeps letters, digits, spaces and plain punctuation; everything else
/// (quotes, backslashes, comment markers, line breaks, braces) becomes a
/// space. The result is safe inside any comment form of the generated
/// languages.
pub(super) fn doc_text(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " .,:;()'-_".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let mut text = words.join(" ");
    text.truncate(MAX_DOC_LEN);
    // A trailing quote could still close a string in some comment forms.
    text.trim_end_matches('\'').to_string()
}

fn check_path(path: &str) -> Result<Vec<String>, String> {
    if !path.starts_with('/') || path.len() > MAX_PATH_LEN {
        return Err(format!("unsupported operation path {path:?}"));
    }
    let mut params = Vec::new();
    for segment in path.split('/').skip(1) {
        if let Some(inner) = segment.strip_prefix('{') {
            let name = inner
                .strip_suffix('}')
                .ok_or_else(|| format!("unsupported path segment {segment:?}"))?;
            if !is_identifier(name) {
                return Err(format!("unsupported path parameter {name:?}"));
            }
            params.push(name.to_string());
        } else if !segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._~".contains(c))
        {
            return Err(format!("unsupported path segment {segment:?}"));
        }
    }
    Ok(params)
}

fn resolve<'a>(root: &'a Value, mut schema: &'a Value) -> Result<&'a Value, String> {
    for _ in 0..MAX_REF_DEPTH {
        match schema.get("$ref").and_then(Value::as_str) {
            None => return Ok(schema),
            Some(reference) => {
                let name = reference
                    .strip_prefix("#/components/schemas/")
                    .ok_or_else(|| format!("unsupported $ref {reference:?}"))?;
                schema = root
                    .get("components")
                    .and_then(|c| c.get("schemas"))
                    .and_then(|s| s.get(name))
                    .ok_or_else(|| format!("unresolved $ref {reference:?}"))?;
            }
        }
    }
    Err("$ref chain too deep".to_string())
}

fn is_summary(root: &Value, items: &Value) -> Result<bool, String> {
    let schema = resolve(root, items)?;
    let properties = schema.get("properties").and_then(Value::as_object);
    Ok(properties.is_some_and(|p| {
        ["id", "title", "has_discretion", "precondition_count"]
            .iter()
            .all(|k| p.contains_key(*k))
    }))
}

fn returns(root: &Value, operation: &Map<String, Value>) -> Result<Returns, String> {
    let Some(responses) = operation.get("responses").and_then(Value::as_object) else {
        return Ok(Returns::Raw);
    };
    let mut success: Vec<(&String, &Value)> = responses
        .iter()
        .filter(|(code, _)| code.len() == 3 && code.starts_with('2'))
        .collect();
    success.sort_by(|a, b| a.0.cmp(b.0));
    let Some((code, response)) = success.first() else {
        return Ok(Returns::Raw);
    };
    let schema = response
        .get("content")
        .and_then(|c| c.get("application/json"))
        .and_then(|j| j.get("schema"));
    let Some(schema) = schema else {
        return Ok(if code.as_str() == "204" {
            Returns::Empty
        } else {
            Returns::Raw
        });
    };
    let schema = resolve(root, schema)?;
    let Some(data) = schema.get("properties").and_then(|p| p.get("data")) else {
        return Ok(Returns::Raw);
    };
    let data = resolve(root, data)?;
    if let Some(properties) = data.get("properties").and_then(Value::as_object)
        && properties.len() == 1
        && let Some((field, inner)) = properties.iter().next()
    {
        let inner = resolve(root, inner)?;
        if inner.get("type").and_then(Value::as_str) == Some("array") && is_identifier(field) {
            let summaries = match inner.get("items") {
                Some(items) => is_summary(root, items)?,
                None => false,
            };
            return Ok(Returns::List {
                field: field.clone(),
                summaries,
            });
        }
    }
    Ok(Returns::Data)
}

fn parameters(
    root: &Value,
    lists: &[Option<&Value>],
) -> Result<(Vec<String>, Vec<QueryParam>), String> {
    let mut path = Vec::new();
    let mut query: Vec<QueryParam> = Vec::new();
    for list in lists.iter().flatten() {
        let Some(list) = list.as_array() else {
            return Err("parameters must be an array".to_string());
        };
        for parameter in list {
            if parameter.get("$ref").is_some() {
                return Err("parameter $ref is not supported".to_string());
            }
            let name = parameter
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| is_identifier(n))
                .ok_or_else(|| format!("unsupported parameter name in {parameter}"))?;
            let ty = match parameter
                .get("schema")
                .map(|s| resolve(root, s))
                .transpose()?
                .and_then(|s| s.get("type"))
                .and_then(Value::as_str)
            {
                Some("integer") => ParamType::Int,
                Some("number") => ParamType::Number,
                Some("boolean") => ParamType::Bool,
                _ => ParamType::Str,
            };
            match parameter.get("in").and_then(Value::as_str) {
                Some("path") => path.push(name.to_string()),
                Some("query") => {
                    query.retain(|q| q.name != name);
                    query.push(QueryParam {
                        name: name.to_string(),
                        ty,
                        required: parameter
                            .get("required")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    });
                }
                // Header and cookie parameters are left to the caller.
                _ => {}
            }
        }
    }
    Ok((path, query))
}

/// Reads the operations of an OpenAPI 3 document, sorted by path and
/// method.
pub(super) fn operations(document: &str) -> Result<Vec<Operation>, String> {
    if document.len() > MAX_OPENAPI_BYTES {
        return Err(format!(
            "OpenAPI document of {} bytes exceeds {MAX_OPENAPI_BYTES}",
            document.len()
        ));
    }
    let root: Value =
        serde_json::from_str(document).map_err(|e| format!("OpenAPI document: {e}"))?;
    let paths = root
        .get("paths")
        .and_then(Value::as_object)
        .ok_or_else(|| "OpenAPI document has no paths object".to_string())?;
    let mut operations = Vec::new();
    for (path, item) in paths {
        let template_params = check_path(path)?;
        let Some(item) = item.as_object() else {
            return Err(format!("path item {path:?} is not an object"));
        };
        for (key, method) in [
            ("get", Method::Get),
            ("post", Method::Post),
            ("put", Method::Put),
            ("patch", Method::Patch),
            ("delete", Method::Delete),
        ] {
            let Some(operation) = item.get(key).and_then(Value::as_object) else {
                continue;
            };
            if operations.len() >= MAX_OPENAPI_OPERATIONS {
                return Err(format!(
                    "more than {MAX_OPENAPI_OPERATIONS} operations in the document"
                ));
            }
            let id = operation
                .get("operationId")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{} {path} has no operationId", method.upper()))?;
            if !is_identifier(id) {
                return Err(format!("unsupported operationId {id:?}"));
            }
            let (declared_path, query) = parameters(
                &root,
                &[item.get("parameters"), operation.get("parameters")],
            )?;
            if let Some(extra) = declared_path.iter().find(|p| !template_params.contains(p)) {
                return Err(format!(
                    "path parameter {extra:?} of {id} is not in {path:?}"
                ));
            }
            let doc = operation
                .get("summary")
                .or_else(|| operation.get("description"))
                .and_then(Value::as_str)
                .map(doc_text)
                .unwrap_or_default();
            operations.push(Operation {
                id: id.to_string(),
                method,
                path: path.clone(),
                path_params: template_params.clone(),
                query,
                has_body: operation.get("requestBody").is_some(),
                returns: returns(&root, operation)?,
                doc,
            });
        }
    }
    operations.sort_by(|a, b| a.path.cmp(&b.path).then(a.method.cmp(&b.method)));
    let mut ids: Vec<String> = operations
        .iter()
        .map(|o| super::names::snake(&o.id))
        .collect();
    ids.sort();
    if let Some(pair) = ids.windows(2).find(|w| w[0] == w[1]) {
        return Err(format!("two operations are both named {:?}", pair[0]));
    }
    Ok(operations)
}
