//! Three-way merges of statute snapshots and branches.
//!
//! # Fields
//!
//! [`merge_entries`] merges a [`StatuteEntry`] field by field against the
//! merge base. The fields ([`MERGE_FIELDS`]) and their rules:
//!
//! * single values - `title`, `preconditions`, `effect`, `discretion_logic`,
//!   `temporal_validity`, `statute.version`, `statute.jurisdiction`,
//!   `exceptions`, `status`, `effective_date`, `expiry_date`, `amends`,
//!   `jurisdiction`: equal on both sides, or changed on one side only (the
//!   change wins), or a conflict carrying the source, target and base
//!   values (JSON text). Conditions and effects are compared as their
//!   complete serialized trees;
//! * sets - `derives_from`, `applies_to`, `supersedes`, `references`,
//!   `tags`: an element of the base stays when neither side removed it, an
//!   element added by either side is added; never a conflict. The order is
//!   the target's, then the source's additions;
//! * `metadata`: merged key by key like single values (a conflict is named
//!   `metadata.<key>`; a key removed on one side and unchanged on the other
//!   is removed).
//!
//! Without a merge base (unrelated histories) every difference of a single
//! value is a conflict with `base_value: None`, sets are united and
//! metadata keys present on one side only are kept.
//!
//! The bookkeeping of the result: when the merged content equals one
//! side's, that side's entry is returned unchanged (version, ETag and
//! modification time included); otherwise the target's registry id and
//! creation time are kept, `version` is one more than the higher of the two
//! versions, `modified_at` is the merge time and the ETag is recomputed.
//!
//! # Branches
//!
//! [`super::VersionControlManager::merge_branch`] finds the merge base as
//! the best common ancestor of the two heads (a common ancestor that is not
//! an ancestor of another common ancestor; among several, the most recent
//! by timestamp, then by commit hash - git would merge them recursively),
//! takes every statute that a commit between the base and the source head
//! touched, and merges its latest snapshot on the source with its latest
//! snapshot on the target against its latest snapshot at the base. "Latest"
//! is the last snapshot of the statute in a parents-before-children order
//! of the history; because a merge writes a merge commit for every statute
//! it touched (the first of them with the source head as second parent),
//! the merged snapshot is the latest one afterwards.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use super::{BranchMergeConflict, MergeBranchResult, VersionControlManager};
use crate::StatuteEntry;
use crate::error::{ServiceError, ServiceResult};

/// The fields [`merge_entries`] merges, in the order conflicts are
/// reported.
pub const MERGE_FIELDS: &[&str] = &[
    "title",
    "preconditions",
    "effect",
    "discretion_logic",
    "temporal_validity",
    "statute.version",
    "statute.jurisdiction",
    "derives_from",
    "applies_to",
    "exceptions",
    "status",
    "effective_date",
    "expiry_date",
    "amends",
    "supersedes",
    "references",
    "tags",
    "jurisdiction",
    "metadata",
];

type Getter = fn(&StatuteEntry) -> serde_json::Result<Value>;
type Setter = fn(&mut StatuteEntry, &StatuteEntry);

fn to_value<T: serde::Serialize>(value: &T) -> serde_json::Result<Value> {
    serde_json::to_value(value)
}

/// Single-value fields: name, read, copy from the winning side.
const SINGLE: &[(&str, Getter, Setter)] = &[
    (
        "title",
        |e| to_value(&e.statute.title),
        |m, w| m.statute.title = w.statute.title.clone(),
    ),
    (
        "preconditions",
        |e| to_value(&e.statute.preconditions),
        |m, w| m.statute.preconditions = w.statute.preconditions.clone(),
    ),
    (
        "effect",
        |e| to_value(&e.statute.effect),
        |m, w| m.statute.effect = w.statute.effect.clone(),
    ),
    (
        "discretion_logic",
        |e| to_value(&e.statute.discretion_logic),
        |m, w| m.statute.discretion_logic = w.statute.discretion_logic.clone(),
    ),
    (
        "temporal_validity",
        |e| to_value(&e.statute.temporal_validity),
        |m, w| m.statute.temporal_validity = w.statute.temporal_validity.clone(),
    ),
    (
        "statute.version",
        |e| to_value(&e.statute.version),
        |m, w| m.statute.version = w.statute.version,
    ),
    (
        "statute.jurisdiction",
        |e| to_value(&e.statute.jurisdiction),
        |m, w| m.statute.jurisdiction = w.statute.jurisdiction.clone(),
    ),
    (
        "exceptions",
        |e| to_value(&e.statute.exceptions),
        |m, w| m.statute.exceptions = w.statute.exceptions.clone(),
    ),
    (
        "status",
        |e| to_value(&e.status),
        |m, w| m.status = w.status,
    ),
    (
        "effective_date",
        |e| to_value(&e.effective_date),
        |m, w| m.effective_date = w.effective_date,
    ),
    (
        "expiry_date",
        |e| to_value(&e.expiry_date),
        |m, w| m.expiry_date = w.expiry_date,
    ),
    (
        "amends",
        |e| to_value(&e.amends),
        |m, w| m.amends = w.amends.clone(),
    ),
    (
        "jurisdiction",
        |e| to_value(&e.jurisdiction),
        |m, w| m.jurisdiction = w.jurisdiction.clone(),
    ),
];

type SetGet = fn(&StatuteEntry) -> &Vec<String>;
type SetPut = fn(&mut StatuteEntry, Vec<String>);

const SETS: &[(&str, SetGet, SetPut)] = &[
    (
        "derives_from",
        |e| &e.statute.derives_from,
        |m, v| m.statute.derives_from = v,
    ),
    (
        "applies_to",
        |e| &e.statute.applies_to,
        |m, v| m.statute.applies_to = v,
    ),
    ("supersedes", |e| &e.supersedes, |m, v| m.supersedes = v),
    ("references", |e| &e.references, |m, v| m.references = v),
    ("tags", |e| &e.tags, |m, v| m.tags = v),
];

fn conflict(
    field: &str,
    source: &Value,
    target: &Value,
    base: Option<&Value>,
) -> BranchMergeConflict {
    BranchMergeConflict {
        field_name: field.to_string(),
        source_value: source.to_string(),
        target_value: target.to_string(),
        base_value: base.map(Value::to_string),
    }
}

/// Which side a single value is taken from.
enum Pick {
    Target,
    Source,
    Conflict,
}

fn pick<T: PartialEq>(base: Option<&T>, source: &T, target: &T) -> Pick {
    if source == target {
        Pick::Target
    } else if base == Some(target) {
        Pick::Source
    } else if base == Some(source) {
        Pick::Target
    } else {
        Pick::Conflict
    }
}

fn merge_set(base: Option<&[String]>, source: &[String], target: &[String]) -> Vec<String> {
    let in_source: HashSet<&String> = source.iter().collect();
    let in_target: HashSet<&String> = target.iter().collect();
    let in_base: HashSet<&String> = base.unwrap_or_default().iter().collect();
    let keep = |e: &String| {
        if base.is_some() && in_base.contains(e) {
            in_source.contains(e) && in_target.contains(e)
        } else {
            in_source.contains(e) || in_target.contains(e)
        }
    };
    let mut out: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for e in target.iter().chain(source.iter()) {
        if keep(e) && seen.insert(e.clone()) {
            out.push(e.clone());
        }
    }
    out
}

/// Three-way merge of one statute snapshot (see the
/// [module documentation](self)).
///
/// `Ok(Ok(entry))` is the merged entry, `Ok(Err(conflicts))` the conflicts
/// (nothing merged), ordered as [`MERGE_FIELDS`].
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] when a snapshot cannot be serialized for
/// comparison (a condition nested deeper than
/// `legalis_core::MAX_CONDITION_DEPTH`).
pub fn merge_entries(
    base: Option<&StatuteEntry>,
    source: &StatuteEntry,
    target: &StatuteEntry,
    merged_at: DateTime<Utc>,
) -> ServiceResult<Result<StatuteEntry, Vec<BranchMergeConflict>>> {
    let encode = |r: serde_json::Result<Value>| {
        r.map_err(|e| ServiceError::invalid(format!("snapshot cannot be compared: {e}")))
    };
    let mut merged = target.clone();
    let mut conflicts = Vec::new();
    for (name, get, set) in SINGLE {
        let s = encode(get(source))?;
        let t = encode(get(target))?;
        let b = base.map(|b| encode(get(b))).transpose()?;
        match pick(b.as_ref(), &s, &t) {
            Pick::Target => {}
            Pick::Source => set(&mut merged, source),
            Pick::Conflict => conflicts.push(conflict(name, &s, &t, b.as_ref())),
        }
    }
    for (_, get, put) in SETS {
        let value = merge_set(base.map(|b| get(b).as_slice()), get(source), get(target));
        put(&mut merged, value);
    }
    let mut keys: Vec<&String> = source
        .metadata
        .keys()
        .chain(target.metadata.keys())
        .chain(base.into_iter().flat_map(|b| b.metadata.keys()))
        .collect();
    keys.sort();
    keys.dedup();
    let mut metadata: HashMap<String, String> = HashMap::new();
    for key in keys {
        let s = source.metadata.get(key);
        let t = target.metadata.get(key);
        let b = base.map(|b| b.metadata.get(key));
        let chosen = match b {
            // No merge base: a key on one side only is kept.
            None => match (s, t) {
                (Some(s), Some(t)) if s != t => {
                    conflicts.push(conflict(
                        &format!("metadata.{key}"),
                        &Value::String(s.clone()),
                        &Value::String(t.clone()),
                        None,
                    ));
                    None
                }
                (s, t) => t.or(s),
            },
            Some(b) => match pick(Some(&b), &s, &t) {
                Pick::Target => t,
                Pick::Source => s,
                Pick::Conflict => {
                    let text =
                        |v: Option<&String>| v.map_or(Value::Null, |v| Value::String(v.clone()));
                    conflicts.push(BranchMergeConflict {
                        field_name: format!("metadata.{key}"),
                        source_value: text(s).to_string(),
                        target_value: text(t).to_string(),
                        base_value: Some(text(b).to_string()),
                    });
                    None
                }
            },
        };
        if let Some(value) = chosen {
            metadata.insert(key.clone(), value.clone());
        }
    }
    merged.metadata = metadata;
    if !conflicts.is_empty() {
        let order = |c: &BranchMergeConflict| {
            let field = c.field_name.split('.').next().unwrap_or_default();
            MERGE_FIELDS
                .iter()
                .position(|f| *f == c.field_name || *f == field)
                .unwrap_or(MERGE_FIELDS.len())
        };
        conflicts.sort_by_key(order);
        return Ok(Err(conflicts));
    }
    if same_content(&merged, target)? {
        return Ok(Ok(target.clone()));
    }
    if same_content(&merged, source)? {
        return Ok(Ok(source.clone()));
    }
    merged.version = source.version.max(target.version).saturating_add(1);
    merged.modified_at = merged_at;
    merged.update_etag();
    Ok(Ok(merged))
}

fn same_content(a: &StatuteEntry, b: &StatuteEntry) -> ServiceResult<bool> {
    let encode = |r: serde_json::Result<Value>| {
        r.map_err(|e| ServiceError::invalid(format!("snapshot cannot be compared: {e}")))
    };
    for (_, get, _) in SINGLE {
        if encode(get(a))? != encode(get(b))? {
            return Ok(false);
        }
    }
    for (_, get, _) in SETS {
        if get(a) != get(b) {
            return Ok(false);
        }
    }
    Ok(a.metadata == b.metadata)
}

fn failure(message: impl Into<String>) -> MergeBranchResult {
    MergeBranchResult {
        merge_commit_id: None,
        conflicts: Vec::new(),
        success: false,
        message: message.into(),
    }
}

/// The latest snapshot of `statute_id` among `commits` (parents before
/// children).
fn latest<'a>(
    manager: &'a VersionControlManager,
    commits: &[Uuid],
    statute_id: &str,
) -> Option<&'a StatuteEntry> {
    commits
        .iter()
        .rev()
        .filter_map(|id| manager.commits.get(id))
        .find(|c| c.statute_id == statute_id)
        .map(|c| &c.statute_entry)
}

fn merge_base(
    manager: &VersionControlManager,
    source_ancestors: &[Uuid],
    target_ancestors: &[Uuid],
) -> Option<Uuid> {
    let target: HashSet<Uuid> = target_ancestors.iter().copied().collect();
    let common: Vec<Uuid> = source_ancestors
        .iter()
        .copied()
        .filter(|id| target.contains(id))
        .collect();
    let common_set: HashSet<Uuid> = common.iter().copied().collect();
    // A common ancestor that is a proper ancestor of another one is not best.
    let mut dominated: HashSet<Uuid> = HashSet::new();
    for id in &common {
        for ancestor in manager.ancestors(Some(*id)) {
            if ancestor != *id && common_set.contains(&ancestor) {
                dominated.insert(ancestor);
            }
        }
    }
    common
        .into_iter()
        .filter(|id| !dominated.contains(id))
        .filter_map(|id| manager.commits.get(&id))
        .max_by(|a, b| {
            a.timestamp
                .cmp(&b.timestamp)
                .then_with(|| a.commit_hash.cmp(&b.commit_hash))
        })
        .map(|c| c.commit_id)
}

pub(super) fn merge_branch(
    manager: &mut VersionControlManager,
    source_branch: &str,
    target_branch: &str,
    author: String,
) -> MergeBranchResult {
    let Some(source) = manager.branches.get(source_branch) else {
        return failure(format!("Source branch '{source_branch}' does not exist"));
    };
    let Some(target) = manager.branches.get(target_branch) else {
        return failure(format!("Target branch '{target_branch}' does not exist"));
    };
    let Some(source_head) = source.head_commit else {
        return failure("Source branch has no commits");
    };
    let target_head = target.head_commit;
    let source_ancestors = manager.ancestors(Some(source_head));
    let target_ancestors = manager.ancestors(target_head);
    if target_ancestors.contains(&source_head) {
        return MergeBranchResult {
            merge_commit_id: None,
            conflicts: Vec::new(),
            success: true,
            message: "Already up to date".to_string(),
        };
    }
    let base = merge_base(manager, &source_ancestors, &target_ancestors);
    let base_ancestors: Vec<Uuid> = manager.ancestors(base);
    let in_base: HashSet<Uuid> = base_ancestors.iter().copied().collect();
    let mut statutes: Vec<String> = source_ancestors
        .iter()
        .filter(|id| !in_base.contains(id))
        .filter_map(|id| manager.commits.get(id))
        .map(|c| c.statute_id.clone())
        .collect();
    statutes.sort();
    statutes.dedup();
    let head_statute = manager
        .commits
        .get(&source_head)
        .map(|c| c.statute_id.clone())
        .unwrap_or_default();
    let now = manager.clock.0.now();
    let prefixed = statutes.len() > 1;
    let mut conflicts = Vec::new();
    let mut merged: Vec<(String, StatuteEntry)> = Vec::new();
    for statute_id in &statutes {
        let Some(source_entry) = latest(manager, &source_ancestors, statute_id) else {
            continue;
        };
        let base_entry = latest(manager, &base_ancestors, statute_id);
        let target_entry = latest(manager, &target_ancestors, statute_id);
        let outcome = match target_entry {
            None => Ok(Ok(source_entry.clone())),
            Some(target_entry) => merge_entries(base_entry, source_entry, target_entry, now),
        };
        match outcome {
            Err(err) => return failure(format!("Cannot merge statute '{statute_id}': {err}")),
            Ok(Err(found)) => {
                for mut c in found {
                    if prefixed {
                        c.field_name = format!("{statute_id}/{}", c.field_name);
                    }
                    conflicts.push(c);
                }
            }
            Ok(Ok(entry)) => merged.push((statute_id.clone(), entry)),
        }
    }
    if !conflicts.is_empty() {
        return MergeBranchResult {
            merge_commit_id: None,
            conflicts,
            success: false,
            message: "Merge conflicts detected".to_string(),
        };
    }
    // One merge commit per touched statute, also where the result equals
    // the target's snapshot: the merge commits descend from both histories,
    // so each is the latest snapshot of its statute afterwards.
    let to_commit: Vec<(String, StatuteEntry)> = merged.into_iter().collect();
    if to_commit.is_empty() {
        return failure(format!(
            "No statute to merge (source head statute '{head_statute}')"
        ));
    }
    let message = format!("Merge branch '{source_branch}' into '{target_branch}'");
    let count = to_commit.len();
    let mut last = None;
    for (position, (statute_id, entry)) in to_commit.into_iter().enumerate() {
        let current_head = manager
            .branches
            .get(target_branch)
            .and_then(|b| b.head_commit);
        let mut parents: Vec<Uuid> = current_head.into_iter().collect();
        if position == 0 {
            parents.push(source_head);
        }
        let text = if count > 1 {
            format!("{message} (statute '{statute_id}')")
        } else {
            message.clone()
        };
        match manager.insert_commit(
            target_branch,
            statute_id,
            entry,
            text,
            author.clone(),
            &parents,
        ) {
            Ok(id) => last = Some(id),
            Err(err) => return failure(format!("Failed to create merge commit: {err}")),
        }
    }
    MergeBranchResult {
        merge_commit_id: last,
        conflicts: Vec::new(),
        success: true,
        message: "Merge successful".to_string(),
    }
}
