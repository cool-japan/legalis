//! Parameterised statements and typed results.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::error::invalid_response;
use crate::error::NetError;

/// A Cypher statement with its parameters.
///
/// Values always travel as parameters (`$name` in the text); this module
/// deliberately has no helper that splices values into statement text.
///
/// ```
/// use legalis_net::neo4j::Statement;
///
/// let statement = Statement::new("MATCH (p:Person {id: $id}) RETURN p.name AS name")
///     .param("id", 42);
/// assert_eq!(statement.parameters()["id"], 42);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    text: String,
    parameters: Map<String, Value>,
}

impl Statement {
    /// A statement without parameters.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            parameters: Map::new(),
        }
    }

    /// Bind `$name` to `value`.
    pub fn param(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.parameters.insert(name.to_string(), value.into());
        self
    }

    /// Bind `$name` to any serialisable value.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] when `value` cannot be represented as
    /// JSON.
    pub fn param_serialized<T: serde::Serialize + ?Sized>(
        mut self,
        name: &str,
        value: &T,
    ) -> Result<Self, NetError> {
        let value = serde_json::to_value(value).map_err(|e| {
            NetError::invalid_request(format!("parameter {name} is not serialisable: {e}"))
        })?;
        self.parameters.insert(name.to_string(), value);
        Ok(self)
    }

    /// The statement text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The parameters.
    pub fn parameters(&self) -> &Map<String, Value> {
        &self.parameters
    }
}

/// One result row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    fields: std::sync::Arc<[String]>,
    values: Vec<Value>,
}

impl Row {
    /// The value of `field`, if the result has that field.
    pub fn value(&self, field: &str) -> Option<&Value> {
        self.fields
            .iter()
            .position(|f| f == field)
            .and_then(|i| self.values.get(i))
    }

    /// The value of `field`, deserialised into `T`.
    ///
    /// # Errors
    ///
    /// [`NetError::Neo4j`] with [`super::Neo4jError::InvalidResponse`] when
    /// the field is missing or has another type.
    pub fn get<T: DeserializeOwned>(&self, field: &str) -> Result<T, NetError> {
        let value = self
            .value(field)
            .ok_or_else(|| invalid_response(format!("no field {field:?} in the result")))?;
        T::deserialize(value).map_err(|e| invalid_response(format!("field {field:?}: {e}")))
    }

    /// The values, in field order.
    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// The row as a JSON object keyed by field name.
    pub fn to_object(&self) -> Map<String, Value> {
        self.fields
            .iter()
            .cloned()
            .zip(self.values.iter().cloned())
            .collect()
    }
}

/// The result of one statement.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    fields: Vec<String>,
    rows: Vec<Row>,
    bookmarks: Vec<String>,
}

impl QueryResult {
    pub(crate) fn new(
        fields: Vec<String>,
        rows: Vec<Vec<Value>>,
        bookmarks: Vec<String>,
    ) -> Result<Self, NetError> {
        let shared: std::sync::Arc<[String]> = fields.clone().into();
        let rows = rows
            .into_iter()
            .map(|values| {
                if values.len() == shared.len() {
                    Ok(Row {
                        fields: shared.clone(),
                        values,
                    })
                } else {
                    Err(invalid_response(format!(
                        "a row has {} values for {} fields",
                        values.len(),
                        shared.len()
                    )))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            fields,
            rows,
            bookmarks,
        })
    }

    /// The field (column) names.
    pub fn fields(&self) -> &[String] {
        &self.fields
    }

    /// The rows.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Bookmarks returned with an auto-commit result (Query API only).
    pub fn bookmarks(&self) -> &[String] {
        &self.bookmarks
    }

    /// Every row deserialised into `T` from an object keyed by field name.
    ///
    /// # Errors
    ///
    /// [`NetError::Neo4j`] with [`super::Neo4jError::InvalidResponse`] when
    /// a row does not fit `T`.
    pub fn deserialize_rows<T: DeserializeOwned>(&self) -> Result<Vec<T>, NetError> {
        self.rows
            .iter()
            .map(|row| {
                T::deserialize(Value::Object(row.to_object()))
                    .map_err(|e| invalid_response(format!("row: {e}")))
            })
            .collect()
    }
}
