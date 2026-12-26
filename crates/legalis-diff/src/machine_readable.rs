//! Machine-readable diff formats for external integrations.
//!
//! This module provides support for various machine-readable diff formats:
//! - JSON Patch (RFC 6902) and JSON Merge Patch (RFC 7386) over the JSON form
//!   of a statute, with functions that apply them
//! - OpenAPI diff specification
//! - GraphQL schema diff
//! - Protocol Buffers ([`encode_protobuf`], [`decode_protobuf`])

mod patch;
mod wire;

pub(crate) use patch::is_readable;
pub use patch::{
    apply_json_merge_patch, apply_json_patch, statute_json_merge_patch, statute_json_patch,
    try_to_json_merge_patch, try_to_json_patch,
};
pub use wire::{decode_protobuf, encode_protobuf};

use crate::{ChangeTarget, ChangeType, DiffError, DiffResult, StatuteDiff};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// JSON Patch operation (RFC 6902).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonPatchOp {
    /// The operation type (add, remove, replace, move, copy, test).
    pub op: String,
    /// The target path.
    pub path: String,
    /// The value (for add, replace, test operations). An explicit `null` is
    /// the value `null`, not the absence of one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub value: Option<Value>,
    /// The source path (for move and copy operations).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Reads a member that is there, whatever its value.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

/// JSON Patch document (array of operations).
pub type JsonPatch = Vec<JsonPatchOp>;

/// Converts a StatuteDiff to a JSON Patch (RFC 6902) for the JSON form of the
/// old statute.
///
/// A diff whose values or positions are not those [`crate::diff`] writes has
/// no patch: the result is then a single `test` operation that no statute
/// passes. [`try_to_json_patch`] tells why, and [`statute_json_patch`] works
/// from the statutes themselves.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, machine_readable::{apply_json_patch, to_json_patch}};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.title = "New Title".to_string();
///
/// let patch = to_json_patch(&diff(&old, &new).unwrap());
/// let patched = apply_json_patch(&serde_json::to_value(&old).unwrap(), &patch).unwrap();
/// assert_eq!(patched, serde_json::to_value(&new).unwrap());
/// ```
pub fn to_json_patch(diff: &StatuteDiff) -> JsonPatch {
    try_to_json_patch(diff).unwrap_or_else(|_| {
        vec![JsonPatchOp {
            op: "test".to_string(),
            path: "/id".to_string(),
            value: Some(Value::Null),
            from: None,
        }]
    })
}

/// JSON Merge Patch (RFC 7386) representation.
pub type JsonMergePatch = HashMap<String, Value>;

/// The members of a StatuteDiff that a JSON Merge Patch (RFC 7386) can carry.
///
/// Changes of single preconditions or exceptions are left out: a merge patch
/// replaces an array whole.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, machine_readable::try_to_json_merge_patch};
///
/// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.title = "New".to_string();
///
/// let patch = try_to_json_merge_patch(&diff(&old, &new).unwrap()).unwrap();
/// assert_eq!(patch["title"], "New");
/// ```
#[deprecated(
    since = "0.1.7",
    note = "leaves out precondition and exception changes; use try_to_json_merge_patch or statute_json_merge_patch"
)]
pub fn to_json_merge_patch(diff: &StatuteDiff) -> JsonMergePatch {
    let mut patch = Value::Object(serde_json::Map::new());
    for change in &diff.changes {
        // What cannot be expressed is left out, as documented.
        let _ = patch::add_member(&mut patch, change);
    }
    match patch {
        Value::Object(members) => members.into_iter().collect(),
        _ => HashMap::new(),
    }
}

/// OpenAPI diff specification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenApiDiff {
    /// OpenAPI version.
    pub openapi: String,
    /// Information about the diff.
    pub info: OpenApiInfo,
    /// The changes grouped by type.
    pub changes: OpenApiChanges,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenApiInfo {
    pub title: String,
    pub version: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenApiChanges {
    pub added: Vec<OpenApiChange>,
    pub removed: Vec<OpenApiChange>,
    pub modified: Vec<OpenApiChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenApiChange {
    pub path: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_value: Option<String>,
}

/// Converts a StatuteDiff to OpenAPI diff specification.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, machine_readable::to_openapi_diff};
///
/// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.title = "New".to_string();
///
/// let diff_result = diff(&old, &new).unwrap();
/// let openapi = to_openapi_diff(&diff_result, "1.0.0");
///
/// assert_eq!(openapi.openapi, "3.0.0");
/// ```
pub fn to_openapi_diff(diff: &StatuteDiff, version: &str) -> OpenApiDiff {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();

    for change in &diff.changes {
        let api_change = OpenApiChange {
            path: patch::pointer(&change.target),
            description: change.description.clone(),
            old_value: change.old_value.clone(),
            new_value: change.new_value.clone(),
        };

        match change.change_type {
            ChangeType::Added => added.push(api_change),
            ChangeType::Removed => removed.push(api_change),
            ChangeType::Modified | ChangeType::Reordered => modified.push(api_change),
        }
    }

    OpenApiDiff {
        openapi: "3.0.0".to_string(),
        info: OpenApiInfo {
            title: format!("Statute Diff: {}", diff.statute_id),
            version: version.to_string(),
            description: format!(
                "Diff showing changes to statute '{}' with {} total changes",
                diff.statute_id,
                diff.changes.len()
            ),
        },
        changes: OpenApiChanges {
            added,
            removed,
            modified,
        },
    }
}

/// GraphQL schema diff.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphQlSchemaDiff {
    /// The schema version.
    pub schema_version: String,
    /// Breaking changes.
    pub breaking_changes: Vec<GraphQlChange>,
    /// Non-breaking changes.
    pub non_breaking_changes: Vec<GraphQlChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphQlChange {
    /// The type of change (field, type, directive, etc.).
    pub change_kind: String,
    /// The path to the change.
    pub path: String,
    /// Description of the change.
    pub description: String,
    /// Criticality level.
    pub criticality: String,
}

/// Converts a StatuteDiff to GraphQL schema diff format.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, machine_readable::to_graphql_schema_diff};
///
/// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.effect = Effect::new(EffectType::Revoke, "Revoke");
///
/// let diff_result = diff(&old, &new).unwrap();
/// let graphql_diff = to_graphql_schema_diff(&diff_result);
///
/// assert!(!graphql_diff.breaking_changes.is_empty() || !graphql_diff.non_breaking_changes.is_empty());
/// ```
pub fn to_graphql_schema_diff(diff: &StatuteDiff) -> GraphQlSchemaDiff {
    let mut breaking_changes = Vec::new();
    let mut non_breaking_changes = Vec::new();

    for change in &diff.changes {
        let criticality = match change.change_type {
            ChangeType::Removed => "breaking",
            ChangeType::Modified => {
                if matches!(change.target, ChangeTarget::Effect) {
                    "breaking"
                } else {
                    "non-breaking"
                }
            }
            ChangeType::Added => "non-breaking",
            ChangeType::Reordered => "non-breaking",
        };

        let gql_change = GraphQlChange {
            change_kind: match &change.target {
                ChangeTarget::Title => "field".to_string(),
                ChangeTarget::Precondition { .. } => "field".to_string(),
                ChangeTarget::Effect => "type".to_string(),
                ChangeTarget::DiscretionLogic => "directive".to_string(),
                ChangeTarget::Metadata { .. } => "field".to_string(),
            },
            path: format!("Statute.{}", patch::pointer(&change.target)),
            description: change.description.clone(),
            criticality: criticality.to_string(),
        };

        if criticality == "breaking" {
            breaking_changes.push(gql_change);
        } else {
            non_breaking_changes.push(gql_change);
        }
    }

    GraphQlSchemaDiff {
        schema_version: "1.0.0".to_string(),
        breaking_changes,
        non_breaking_changes,
    }
}

/// Protocol Buffers message for diff serialization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtobufDiff {
    /// Statute ID.
    pub statute_id: String,
    /// Version information.
    pub version_info: Option<ProtobufVersionInfo>,
    /// List of changes.
    pub changes: Vec<ProtobufChange>,
    /// Impact assessment.
    pub impact: ProtobufImpact,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtobufVersionInfo {
    pub old_version: u32,
    pub new_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtobufChange {
    pub change_type: i32, // Enum: 0=Added, 1=Removed, 2=Modified, 3=Reordered
    pub target_type: i32, // Enum: 0=Title, 1=Precondition, 2=Effect, etc.
    pub target_index: i32,
    pub description: String,
    pub old_value: String,
    pub new_value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtobufImpact {
    pub severity: i32, // Enum: 0=None, 1=Minor, 2=Moderate, 3=Major, 4=Breaking
    pub affects_eligibility: bool,
    pub affects_outcome: bool,
    pub discretion_changed: bool,
    pub notes: Vec<String>,
}

/// Converts a StatuteDiff to Protocol Buffers format.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, machine_readable::to_protobuf};
///
/// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.title = "New".to_string();
///
/// let diff_result = diff(&old, &new).unwrap();
/// let proto = to_protobuf(&diff_result);
///
/// assert_eq!(proto.statute_id, "law");
/// ```
pub fn to_protobuf(diff: &StatuteDiff) -> ProtobufDiff {
    let version_info = diff.version_info.as_ref().map(|v| ProtobufVersionInfo {
        old_version: v.old_version.unwrap_or(0),
        new_version: v.new_version.unwrap_or(0),
    });

    let changes = diff
        .changes
        .iter()
        .map(|c| {
            let change_type = wire::change_type_number(c.change_type) as i32;

            let (target_type, target_index) = match &c.target {
                ChangeTarget::Title => (0, 0),
                ChangeTarget::Precondition { index } => (1, *index as i32),
                ChangeTarget::Effect => (2, 0),
                ChangeTarget::DiscretionLogic => (3, 0),
                ChangeTarget::Metadata { .. } => (4, 0),
            };

            ProtobufChange {
                change_type,
                target_type,
                target_index,
                description: c.description.clone(),
                old_value: c.old_value.clone().unwrap_or_default(),
                new_value: c.new_value.clone().unwrap_or_default(),
            }
        })
        .collect();

    let severity = wire::severity_number(diff.impact.severity) as i32;

    ProtobufDiff {
        statute_id: diff.statute_id.clone(),
        version_info,
        changes,
        impact: ProtobufImpact {
            severity,
            affects_eligibility: diff.impact.affects_eligibility,
            affects_outcome: diff.impact.affects_outcome,
            discretion_changed: diff.impact.discretion_changed,
            notes: diff.impact.notes.clone(),
        },
    }
}

/// Serializes a StatuteDiff to JSON Patch format as a JSON string.
///
/// # Errors
///
/// As [`try_to_json_patch`].
pub fn serialize_json_patch(diff: &StatuteDiff) -> DiffResult<String> {
    let patch = try_to_json_patch(diff)?;
    serde_json::to_string_pretty(&patch)
        .map_err(|e| DiffError::SerializationError(format!("JSON Patch: {}", e)))
}

/// Serializes a StatuteDiff to JSON Merge Patch format as a JSON string.
///
/// # Errors
///
/// As [`try_to_json_merge_patch`].
pub fn serialize_json_merge_patch(diff: &StatuteDiff) -> DiffResult<String> {
    let patch = try_to_json_merge_patch(diff)?;
    serde_json::to_string_pretty(&patch)
        .map_err(|e| DiffError::SerializationError(format!("JSON Merge Patch: {}", e)))
}

/// Serializes a StatuteDiff to OpenAPI format as a JSON string.
pub fn serialize_openapi(diff: &StatuteDiff, version: &str) -> DiffResult<String> {
    let openapi = to_openapi_diff(diff, version);
    serde_json::to_string_pretty(&openapi)
        .map_err(|e| DiffError::SerializationError(format!("OpenAPI: {}", e)))
}

/// Serializes a StatuteDiff to GraphQL schema diff format as a JSON string.
pub fn serialize_graphql(diff: &StatuteDiff) -> DiffResult<String> {
    let graphql = to_graphql_schema_diff(diff);
    serde_json::to_string_pretty(&graphql)
        .map_err(|e| DiffError::SerializationError(format!("GraphQL: {}", e)))
}

/// The [`ProtobufDiff`] view of a diff as JSON text. This is not the binary
/// encoding: that is [`encode_protobuf`].
#[deprecated(since = "0.1.7", note = "returns JSON text; use encode_protobuf")]
pub fn serialize_protobuf(diff: &StatuteDiff) -> DiffResult<String> {
    let proto = to_protobuf(diff);
    serde_json::to_string_pretty(&proto)
        .map_err(|e| DiffError::SerializationError(format!("Protobuf: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};
    use proptest::prelude::*;

    fn test_statute() -> Statute {
        Statute::new(
            "test",
            "Test Statute",
            Effect::new(EffectType::Grant, "Benefit"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        })
    }

    #[test]
    fn test_json_patch_title_change() {
        let old = test_statute();
        let mut new = old.clone();
        new.title = "New Title".to_string();

        let diff_result = diff(&old, &new).unwrap();
        let patch = to_json_patch(&diff_result);

        assert_eq!(patch.len(), 1);
        assert_eq!(patch[0].op, "replace");
        assert_eq!(patch[0].path, "/title");
    }

    #[test]
    #[allow(deprecated)]
    fn test_json_merge_patch() {
        let old = test_statute();
        let mut new = old.clone();
        new.title = "New Title".to_string();

        let diff_result = diff(&old, &new).unwrap();
        let merge_patch = to_json_merge_patch(&diff_result);

        assert!(merge_patch.contains_key("title"));
    }

    fn condition(kind: u8, value: u32) -> Condition {
        match kind {
            0 => Condition::age(ComparisonOp::GreaterOrEqual, value),
            1 => Condition::age(ComparisonOp::LessThan, value),
            _ => Condition::income(ComparisonOp::LessThan, u64::from(value)),
        }
    }

    type Shape = (
        Vec<(u8, u32)>,
        Vec<(u8, u8, u32)>,
        Option<u8>,
        u8,
        Option<u8>,
    );

    fn build((conditions, exceptions, discretion, version, parameter): &Shape) -> Statute {
        let mut statute = test_statute();
        statute.preconditions = conditions.iter().map(|&(k, v)| condition(k, v)).collect();
        for &(id, kind, value) in exceptions {
            let id = format!("e{id}");
            if statute.exceptions.iter().all(|e| e.id != id) {
                statute.exceptions.push(StatuteException::new(
                    id,
                    "exception",
                    condition(kind, value),
                ));
            }
        }
        statute.discretion_logic = discretion.map(|d| format!("consider {d}"));
        statute.temporal_validity.effective_date =
            discretion.and_then(|d| chrono::NaiveDate::from_ymd_opt(2026, 1, u32::from(d) + 1));
        statute.temporal_validity.enacted_at =
            parameter.and_then(|p| chrono::DateTime::from_timestamp(i64::from(p) * 3600, 0));
        statute.version = u32::from(*version);
        statute.jurisdiction = discretion.map(|d| format!("J/~{d}"));
        statute.applies_to = (0..*version).map(|i| format!("kind \"{i}\"")).collect();
        if let Some(p) = parameter {
            statute.effect = statute.effect.clone().with_parameter(format!("p{p}"), "1");
        }
        statute
    }

    fn shape() -> impl Strategy<Value = Shape> {
        (
            proptest::collection::vec((0u8..3, 0u32..4), 0..6),
            proptest::collection::vec((0u8..4, 0u8..3, 0u32..3), 0..4),
            proptest::option::of(0u8..3),
            0u8..3,
            proptest::option::of(0u8..3),
        )
    }

    proptest! {
        #[test]
        fn every_patch_turns_the_old_statute_into_the_new_one(a in shape(), b in shape()) {
            let (old, new) = (build(&a), build(&b));
            let document = serde_json::to_value(&old).unwrap();
            let expected = serde_json::to_value(&new).unwrap();
            let result = diff(&old, &new).unwrap();
            for patch in [
                statute_json_patch(&old, &new).unwrap(),
                to_json_patch(&result),
            ] {
                // Through the text, as a consumer would get it.
                let text = serde_json::to_string(&patch).unwrap();
                let read: JsonPatch = serde_json::from_str(&text).unwrap();
                prop_assert_eq!(apply_json_patch(&document, &read).unwrap(), expected.clone());
            }
            let merge = statute_json_merge_patch(&old, &new).unwrap();
            let merged: Statute =
                serde_json::from_value(apply_json_merge_patch(&document, &merge)).unwrap();
            prop_assert_eq!(serde_json::to_value(&merged).unwrap(), expected);
            if let Ok(merge) = try_to_json_merge_patch(&result) {
                let merged: Statute =
                    serde_json::from_value(apply_json_merge_patch(&document, &merge)).unwrap();
                prop_assert_eq!(
                    serde_json::to_value(&merged).unwrap(),
                    serde_json::to_value(&new).unwrap()
                );
            }
            prop_assert_eq!(
                serde_json::to_value(decode_protobuf(&encode_protobuf(&result)).unwrap()).unwrap(),
                serde_json::to_value(&result).unwrap()
            );
        }

        #[test]
        fn changed_protobuf_bytes_are_read_or_refused(
            at in any::<prop::sample::Index>(),
            byte in any::<u8>(),
        ) {
            let old = test_statute();
            let mut new = old.clone();
            new.title = "New".to_string();
            new.preconditions.clear();
            let mut bytes = encode_protobuf(&diff(&old, &new).unwrap());
            let at = at.index(bytes.len());
            bytes[at] = byte;
            let _ = decode_protobuf(&bytes);
        }
    }

    #[test]
    fn a_patch_cannot_grow_a_document_without_bound() {
        let document = serde_json::json!({"a": "x".repeat(1024)});
        let step = |op: &str, path: &str, from: &str| JsonPatchOp {
            op: op.to_string(),
            path: path.to_string(),
            value: None,
            from: Some(from.to_string()),
        };
        let doubling: Vec<_> = (0..64)
            .map(|i| step("copy", &format!("/c{i}"), ""))
            .collect();
        let error = apply_json_patch(&document, &doubling).unwrap_err();
        assert!(error.to_string().contains("too large"), "{error}");
        // Each copy puts the whole document one level further down.
        let nesting: Vec<_> = (0..600).map(|_| step("copy", "/a", "")).collect();
        assert!(apply_json_patch(&serde_json::json!({"a": 1}), &nesting).is_err());
    }

    proptest! {
        #[test]
        fn a_changed_patch_text_is_applied_or_refused(
            at in any::<prop::sample::Index>(),
            put in prop_oneof![
                Just(""), Just("\""), Just("/"), Just("~"), Just("9"), Just("-"),
                Just("move"), Just("copy"), Just(","), Just("}"),
            ],
            cut in 0usize..5,
        ) {
            let old = test_statute();
            let mut new = old.clone();
            new.title = "New".to_string();
            new.preconditions.clear();
            let patch = statute_json_patch(&old, &new).unwrap();
            let text: Vec<char> = serde_json::to_string(&patch).unwrap().chars().collect();
            let at = at.index(text.len());
            let changed: String = text[..at]
                .iter()
                .copied()
                .chain(put.chars())
                .chain(text[(at + cut).min(text.len())..].iter().copied())
                .collect();
            if let Ok(patch) = serde_json::from_str::<JsonPatch>(&changed) {
                let _ = apply_json_patch(&serde_json::to_value(&old).unwrap(), &patch);
            }
        }
    }

    #[test]
    fn the_bytes_are_those_of_the_schema() {
        // Assembled by hand from proto/statute_diff.proto: tag (field << 3 |
        // wire type), then the length or the number.
        let diff = StatuteDiff {
            statute_id: "a".to_string(),
            version_info: None,
            changes: vec![crate::Change {
                change_type: ChangeType::Removed,
                target: ChangeTarget::Precondition { index: 2 },
                description: "d".to_string(),
                old_value: Some(String::new()),
                new_value: None,
            }],
            impact: crate::ImpactAssessment {
                severity: crate::Severity::Major,
                affects_eligibility: true,
                ..Default::default()
            },
        };
        let expected: &[u8] = &[
            0x0a, 1, b'a', // statute_id
            0x1a, 11, // changes, 11 bytes
            0x08, 1, 0x10, 1, 0x18, 2, // removed, precondition, index 2
            0x2a, 1, b'd', // description
            0x32, 0, // old_value, present and empty
            0x22, 4, 0x08, 3, 0x10, 1, // impact: major, eligibility
        ];
        assert_eq!(encode_protobuf(&diff), expected);
        assert!(decode_protobuf(&[0x1a, 2, 0x08, 9]).is_err());
        assert!(decode_protobuf(&[0x0a, 1, b'a']).is_err());
    }

    #[test]
    fn an_unreadable_diff_has_a_patch_that_fails() {
        let old = test_statute();
        let mut new = old.clone();
        new.preconditions = vec![condition(0, 21)];
        let mut result = diff(&old, &new).unwrap();
        result.changes[0].new_value = Some("twenty-one".to_string());
        assert!(try_to_json_patch(&result).is_err());
        assert!(serialize_json_patch(&result).is_err());
        let document = serde_json::to_value(&old).unwrap();
        assert!(apply_json_patch(&document, &to_json_patch(&result)).is_err());
    }

    #[test]
    fn test_openapi_diff() {
        let old = test_statute();
        let mut new = old.clone();
        new.title = "New Title".to_string();

        let diff_result = diff(&old, &new).unwrap();
        let openapi = to_openapi_diff(&diff_result, "1.0.0");

        assert_eq!(openapi.openapi, "3.0.0");
        assert_eq!(openapi.info.version, "1.0.0");
        assert_eq!(openapi.changes.modified.len(), 1);
    }

    #[test]
    fn test_graphql_schema_diff() {
        let old = test_statute();
        let mut new = old.clone();
        new.effect = Effect::new(EffectType::Revoke, "Revoke");

        let diff_result = diff(&old, &new).unwrap();
        let graphql = to_graphql_schema_diff(&diff_result);

        assert!(!graphql.breaking_changes.is_empty());
    }

    #[test]
    fn test_protobuf_conversion() {
        let old = test_statute();
        let mut new = old.clone();
        new.title = "New Title".to_string();

        let diff_result = diff(&old, &new).unwrap();
        let proto = to_protobuf(&diff_result);

        assert_eq!(proto.statute_id, "test");
        assert_eq!(proto.changes.len(), 1);
    }

    #[test]
    fn test_serialize_json_patch() {
        let old = test_statute();
        let mut new = old.clone();
        new.title = "New".to_string();

        let diff_result = diff(&old, &new).unwrap();
        let json = serialize_json_patch(&diff_result).unwrap();

        assert!(json.contains("replace"));
        assert!(json.contains("/title"));
    }
}
