//! The Protocol Buffers encoding of a [`StatuteDiff`], as described by
//! `proto/statute_diff.proto` of this crate.

use crate::{
    Change, ChangeTarget, ChangeType, DiffError, DiffResult, ImpactAssessment, Severity,
    StatuteDiff, VersionInfo,
};
use prost::Message;

/// Largest message that is decoded.
const MAX_BYTES: usize = 64 << 20;

#[derive(Clone, PartialEq, Message)]
struct Diff {
    #[prost(string, tag = "1")]
    statute_id: String,
    #[prost(message, optional, tag = "2")]
    version_info: Option<Versions>,
    #[prost(message, repeated, tag = "3")]
    changes: Vec<WireChange>,
    #[prost(message, optional, tag = "4")]
    impact: Option<Impact>,
}

#[derive(Clone, PartialEq, Message)]
struct Versions {
    #[prost(uint32, optional, tag = "1")]
    old_version: Option<u32>,
    #[prost(uint32, optional, tag = "2")]
    new_version: Option<u32>,
}

#[derive(Clone, PartialEq, Message)]
struct WireChange {
    #[prost(uint32, tag = "1")]
    change_type: u32,
    #[prost(uint32, tag = "2")]
    target: u32,
    #[prost(uint64, tag = "3")]
    index: u64,
    #[prost(string, optional, tag = "4")]
    metadata_key: Option<String>,
    #[prost(string, tag = "5")]
    description: String,
    #[prost(string, optional, tag = "6")]
    old_value: Option<String>,
    #[prost(string, optional, tag = "7")]
    new_value: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
struct Impact {
    #[prost(uint32, tag = "1")]
    severity: u32,
    #[prost(bool, tag = "2")]
    affects_eligibility: bool,
    #[prost(bool, tag = "3")]
    affects_outcome: bool,
    #[prost(bool, tag = "4")]
    discretion_changed: bool,
    #[prost(string, repeated, tag = "5")]
    notes: Vec<String>,
}

const CHANGE_TYPES: [ChangeType; 4] = [
    ChangeType::Added,
    ChangeType::Removed,
    ChangeType::Modified,
    ChangeType::Reordered,
];
const SEVERITIES: [Severity; 5] = [
    Severity::None,
    Severity::Minor,
    Severity::Moderate,
    Severity::Major,
    Severity::Breaking,
];

pub(super) fn change_type_number(change_type: ChangeType) -> u32 {
    match change_type {
        ChangeType::Added => 0,
        ChangeType::Removed => 1,
        ChangeType::Modified => 2,
        ChangeType::Reordered => 3,
    }
}

pub(super) fn severity_number(severity: Severity) -> u32 {
    match severity {
        Severity::None => 0,
        Severity::Minor => 1,
        Severity::Moderate => 2,
        Severity::Major => 3,
        Severity::Breaking => 4,
    }
}

fn wire_change(change: &Change) -> WireChange {
    let (target, index, metadata_key) = match &change.target {
        ChangeTarget::Title => (0, 0, None),
        ChangeTarget::Precondition { index } => (1, *index as u64, None),
        ChangeTarget::Effect => (2, 0, None),
        ChangeTarget::DiscretionLogic => (3, 0, None),
        ChangeTarget::Metadata { key } => (4, 0, Some(key.clone())),
    };
    WireChange {
        change_type: change_type_number(change.change_type),
        target,
        index,
        metadata_key,
        description: change.description.clone(),
        old_value: change.old_value.clone(),
        new_value: change.new_value.clone(),
    }
}

/// The diff as a `legalis.diff.v1.StatuteDiff` message.
#[must_use]
pub fn encode_protobuf(diff: &StatuteDiff) -> Vec<u8> {
    Diff {
        statute_id: diff.statute_id.clone(),
        version_info: diff.version_info.as_ref().map(|versions| Versions {
            old_version: versions.old_version,
            new_version: versions.new_version,
        }),
        changes: diff.changes.iter().map(wire_change).collect(),
        impact: Some(Impact {
            severity: severity_number(diff.impact.severity),
            affects_eligibility: diff.impact.affects_eligibility,
            affects_outcome: diff.impact.affects_outcome,
            discretion_changed: diff.impact.discretion_changed,
            notes: diff.impact.notes.clone(),
        }),
    }
    .encode_to_vec()
}

fn invalid(message: impl std::fmt::Display) -> DiffError {
    DiffError::SerializationError(format!("Protobuf: {message}"))
}

/// Reads a message of [`encode_protobuf`].
///
/// # Errors
///
/// [`DiffError::SerializationError`] for bytes that are not such a message,
/// longer than 64 MiB, without an impact, or with a number that names no
/// change type, target or severity.
pub fn decode_protobuf(bytes: &[u8]) -> DiffResult<StatuteDiff> {
    if bytes.len() > MAX_BYTES {
        return Err(invalid("the message is too long"));
    }
    let message = Diff::decode(bytes).map_err(invalid)?;
    let impact = message.impact.ok_or_else(|| invalid("no impact"))?;
    let changes = message
        .changes
        .into_iter()
        .map(|change| {
            let change_type = *CHANGE_TYPES
                .get(change.change_type as usize)
                .ok_or_else(|| invalid("unknown change type"))?;
            let target = match change.target {
                0 => ChangeTarget::Title,
                1 => ChangeTarget::Precondition {
                    index: usize::try_from(change.index).map_err(invalid)?,
                },
                2 => ChangeTarget::Effect,
                3 => ChangeTarget::DiscretionLogic,
                4 => ChangeTarget::Metadata {
                    key: change
                        .metadata_key
                        .ok_or_else(|| invalid("a metadata change without a key"))?,
                },
                _ => return Err(invalid("unknown target")),
            };
            Ok(Change {
                change_type,
                target,
                description: change.description,
                old_value: change.old_value,
                new_value: change.new_value,
            })
        })
        .collect::<DiffResult<_>>()?;
    Ok(StatuteDiff {
        statute_id: message.statute_id,
        version_info: message.version_info.map(|versions| VersionInfo {
            old_version: versions.old_version,
            new_version: versions.new_version,
        }),
        changes,
        impact: ImpactAssessment {
            severity: *SEVERITIES
                .get(impact.severity as usize)
                .ok_or_else(|| invalid("unknown severity"))?,
            affects_eligibility: impact.affects_eligibility,
            affects_outcome: impact.affects_outcome,
            discretion_changed: impact.discretion_changed,
            notes: impact.notes,
        },
    })
}
