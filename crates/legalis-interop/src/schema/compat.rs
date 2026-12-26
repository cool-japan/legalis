//! Whether every document of one schema is a document of another.

use super::{Schema, SchemaType, ValidationResult};
use crate::InteropResult;

#[cfg(feature = "schema")]
mod simple;
#[cfg(feature = "schema")]
mod xsd;

/// Schema compatibility checker.
///
/// The question is one of direction: a target schema is compatible with a
/// source schema when *every* document that is valid under the source is
/// valid under the target. Ask again with the schemas exchanged for the
/// other direction.
///
/// ```
/// # #[cfg(feature = "schema")] {
/// use legalis_interop::schema::{Schema, SchemaCompatibilityChecker, SchemaType};
///
/// let schema = |content: &str, version: &str| Schema {
///     schema_type: SchemaType::JsonSchema,
///     content: content.into(),
///     version: version.into(),
/// };
/// let old = schema(r#"{"type": "object", "properties": {"age": {"type": "integer"}}}"#, "1");
/// let new = schema(r#"{"type": "object", "properties": {"age": {"type": "number"}}}"#, "2");
/// let checker = SchemaCompatibilityChecker::new();
/// assert!(checker.check_compatibility(&old, &new)?.valid);
/// assert!(!checker.check_compatibility(&new, &old)?.valid);
/// # }
/// # Ok::<(), legalis_interop::InteropError>(())
/// ```
pub struct SchemaCompatibilityChecker;

/// The answer of [`SchemaCompatibilityChecker::compare`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Compatibility {
    /// Every document of the source is valid under the target.
    Compatible,
    /// The target refuses something that the source allows.
    Breaking,
    /// Neither was shown.
    Undecided,
}

/// What [`SchemaCompatibilityChecker::compare`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaComparison {
    /// What the source allows and the target refuses.
    pub breaking: Vec<String>,
    /// Where the schemas differ in a way that is not decided, and why.
    pub undecided: Vec<String>,
}

impl SchemaComparison {
    /// The answer as a whole.
    #[must_use]
    pub fn outcome(&self) -> Compatibility {
        if !self.breaking.is_empty() {
            Compatibility::Breaking
        } else if !self.undecided.is_empty() {
            Compatibility::Undecided
        } else {
            Compatibility::Compatible
        }
    }
}

impl SchemaCompatibilityChecker {
    /// Creates a new schema compatibility checker.
    pub fn new() -> Self {
        Self
    }

    /// Checks whether documents of `source_schema` can be used where
    /// `target_schema` is expected. The result is valid only when
    /// [`Self::compare`] shows that they can; its errors are the differences,
    /// and those that could not be decided begin with "undecided: ". A
    /// difference between the version labels is a warning.
    ///
    /// # Errors
    ///
    /// As [`Self::compare`].
    pub fn check_compatibility(
        &self,
        source_schema: &Schema,
        target_schema: &Schema,
    ) -> InteropResult<ValidationResult> {
        let comparison = self.compare(source_schema, target_schema)?;
        let mut errors = comparison.breaking;
        let undecided = comparison.undecided.iter();
        errors.extend(undecided.map(|note| format!("undecided: {note}")));
        let mut result = if errors.is_empty() {
            ValidationResult::success()
        } else {
            ValidationResult::failure(errors)
        };
        if source_schema.version != target_schema.version {
            result = result.with_warning(format!(
                "Schema versions differ: {} vs {}",
                source_schema.version, target_schema.version
            ));
        }
        Ok(result)
    }

    /// Compares what the schemas allow.
    ///
    /// JSON Schemas are compared as sets of values. XML Schemas are compared
    /// declaration by declaration, from every global element and through
    /// every type that `xsi:type` can select; a difference is reported also
    /// when an assertion or an identity constraint of the source would never
    /// let it occur. Two custom schemas are only compared for equality.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`](crate::InteropError::ValidationError)
    /// when one of the schemas is not a valid schema, or refers to another
    /// document. Without the feature `schema`, an error for which
    /// [`InteropError::is_unsupported_by_build`](crate::InteropError::is_unsupported_by_build)
    /// is true.
    pub fn compare(
        &self,
        source_schema: &Schema,
        target_schema: &Schema,
    ) -> InteropResult<SchemaComparison> {
        let mut comparison = SchemaComparison::default();
        match (source_schema.schema_type, target_schema.schema_type) {
            (SchemaType::Xsd, SchemaType::Xsd) => compare_xsd(source_schema, target_schema),
            (SchemaType::JsonSchema, SchemaType::JsonSchema) => {
                compare_json(source_schema, target_schema)
            }
            (SchemaType::Custom, SchemaType::Custom) => {
                if source_schema.content != target_schema.content {
                    let note = "custom schemas with a different text are not compared";
                    comparison.undecided.push(note.to_string());
                }
                Ok(comparison)
            }
            (source, target) => {
                let note = format!("Schema types differ: {source:?} vs {target:?}");
                comparison.breaking.push(note);
                Ok(comparison)
            }
        }
    }
}

impl Default for SchemaCompatibilityChecker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(feature = "schema"))]
fn compare_xsd(_: &Schema, _: &Schema) -> InteropResult<SchemaComparison> {
    Err(super::without_schema_support())
}

#[cfg(not(feature = "schema"))]
fn compare_json(_: &Schema, _: &Schema) -> InteropResult<SchemaComparison> {
    Err(super::without_schema_support())
}

#[cfg(feature = "schema")]
fn compare_xsd(source: &Schema, target: &Schema) -> InteropResult<SchemaComparison> {
    use oxixml_schema::XsdVersion::V1_1;
    let none = std::collections::HashMap::new();
    let mut one = super::xsd::compile(&source.content, &none)?;
    let mut other = super::xsd::compile(&target.content, &none)?;
    // Some built-in types have other values in version 1.1.
    if one.version() != other.version() {
        let again = |schema: &Schema| {
            super::xsd::compile_as(V1_1, &schema.content, &none).map_err(|e| {
                crate::InteropError::ValidationError(format!(
                    "one of the schemas needs XML Schema 1.1 and the other cannot be used \
                     with it: {e}"
                ))
            })
        };
        one = again(source)?;
        other = again(target)?;
    }
    Ok(xsd::compare(
        (&one, &source.content),
        (&other, &target.content),
    ))
}

#[cfg(feature = "schema")]
fn compare_json(source: &Schema, target: &Schema) -> InteropResult<SchemaComparison> {
    use crate::InteropError;
    use jsonschema::canonical::{self, Containment};

    let read = |schema: &Schema| {
        let value = super::json::parse(schema)?;
        let given = super::json::Given::new(&std::collections::HashMap::new())?;
        canonical::options()
            .with_retriever(given)
            .canonicalize(&value)
            .map_err(|e| {
                InteropError::ValidationError(format!("the JSON Schema cannot be used: {e}"))
            })
    };
    let (one, other) = (read(source)?, read(target)?);
    let mut comparison = SchemaComparison::default();
    match other.covers(&one) {
        Ok(Containment::Yes) => {}
        Ok(Containment::No) => {
            let values = match one.subtract(&other) {
                Ok(difference) => {
                    crate::condition_expr::excerpt(&difference.to_json_schema().to_string())
                }
                Err(_) => "they cannot be described by a schema".to_string(),
            };
            comparison.breaking.push(format!(
                "the source allows values that the target refuses: {values}"
            ));
        }
        Ok(Containment::Unknown(reason)) => {
            let reason = reason.as_str().replace('_', " ");
            comparison
                .undecided
                .push(format!("the comparison gave up: {reason}"));
        }
        Err(error) => comparison.undecided.push(error.to_string()),
    }
    Ok(comparison)
}

#[cfg(all(test, feature = "schema"))]
mod tests;
