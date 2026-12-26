//! JSON Patch (RFC 6902) and JSON Merge Patch (RFC 7386) over the JSON form
//! of a [`Statute`].
//!
//! [`statute_json_patch`] and [`statute_json_merge_patch`] compare two
//! statutes; [`apply_json_patch`] and [`apply_json_merge_patch`] apply a patch
//! to a JSON document. [`try_to_json_patch`] and [`try_to_json_merge_patch`]
//! work from a [`StatuteDiff`] alone, whose values are read back from their
//! texts.
//!
//! A merge patch cannot set a member to `null`: `null` removes the member.
//! An optional field of a statute reads back as absent either way.

use super::{JsonPatch, JsonPatchOp};
use crate::alignment::{classes_of, longest_common_subsequence};
use crate::debug_text;
use crate::digests::statute_content_digest;
use crate::fields::{
    AMENDED_AT, APPLIES_TO, DERIVES_FROM, EFFECTIVE_DATE, ENACTED_AT, EXCEPTION_PREFIX,
    EXPIRY_DATE, JURISDICTION, VERSION,
};
use crate::{Change, ChangeTarget, ChangeType, DiffError, DiffResult, StatuteDiff};
use chrono::{DateTime, Utc};
use legalis_core::{Condition, Effect, Statute, StatuteException};
use serde::Serialize;
use serde_json::{Map, Value};

/// Most operations of a patch that [`apply_json_patch`] carries out.
const MAX_OPERATIONS: usize = 100_000;
/// Largest document that [`apply_json_patch`] builds: the number of values
/// plus the bytes of strings and member names.
const MAX_SIZE: usize = 64 << 20;
/// Deepest nesting of a document that [`apply_json_patch`] builds.
const MAX_NESTING: usize = 512;

/// The size (see [`MAX_SIZE`]) and the nesting of a value, without recursion.
fn measure(value: &Value) -> (usize, usize) {
    let (mut size, mut deepest) = (0usize, 0);
    let mut work = vec![(value, 1)];
    while let Some((value, depth)) = work.pop() {
        size = size.saturating_add(1);
        deepest = deepest.max(depth);
        match value {
            Value::String(text) => size = size.saturating_add(text.len()),
            Value::Array(items) => work.extend(items.iter().map(|item| (item, depth + 1))),
            Value::Object(members) => {
                for (name, member) in members {
                    size = size.saturating_add(name.len());
                    work.push((member, depth + 1));
                }
            }
            _ => {}
        }
    }
    (size, deepest)
}

/// Counts a value that is about to be put `under` containers, refusing one
/// that makes the document too large or too deep.
fn admit(total: &mut usize, value: &Value, under: usize) -> DiffResult<()> {
    let (size, depth) = measure(value);
    *total = total.saturating_add(size);
    if *total > MAX_SIZE || under.saturating_add(depth) > MAX_NESTING {
        return Err(invalid(
            "the patched document would be too large or too deep",
        ));
    }
    Ok(())
}

fn serialization(error: impl std::fmt::Display) -> DiffError {
    DiffError::SerializationError(error.to_string())
}

fn invalid(message: impl Into<String>) -> DiffError {
    DiffError::InvalidComparison(message.into())
}

fn json<T: Serialize>(value: &T) -> DiffResult<Value> {
    serde_json::to_value(value).map_err(serialization)
}

/// The JSON of a statute that has a canonical form (no non-finite numbers,
/// which JSON would silently turn into `null`).
fn statute_json(statute: &Statute) -> DiffResult<Value> {
    statute_content_digest(statute)?;
    json(statute)
}

/// The JSON Patch that turns the JSON form of `old` into that of `new`.
///
/// # Errors
///
/// [`DiffError::SerializationError`] when a statute has no canonical JSON.
pub fn statute_json_patch(old: &Statute, new: &Statute) -> DiffResult<JsonPatch> {
    let mut patch = Vec::new();
    compare("", &statute_json(old)?, &statute_json(new)?, &mut patch);
    Ok(patch)
}

/// The JSON Merge Patch that turns the JSON form of `old` into that of `new`
/// (arrays are replaced whole).
///
/// # Errors
///
/// As [`statute_json_patch`].
pub fn statute_json_merge_patch(old: &Statute, new: &Statute) -> DiffResult<Value> {
    Ok(merge_between(&statute_json(old)?, &statute_json(new)?))
}

/// The merge patch between two documents; an empty object when they agree.
fn merge_between(old: &Value, new: &Value) -> Value {
    let (Value::Object(old), Value::Object(new)) = (old, new) else {
        return new.clone();
    };
    let mut patch = Map::new();
    for key in old.keys().filter(|key| !new.contains_key(*key)) {
        patch.insert(key.clone(), Value::Null);
    }
    for (key, value) in new {
        match old.get(key) {
            Some(before) if before == value => {}
            Some(before) => {
                patch.insert(key.clone(), merge_between(before, value));
            }
            None => {
                patch.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(patch)
}

fn operation(op: &str, path: String, value: Option<Value>) -> JsonPatchOp {
    JsonPatchOp {
        op: op.to_string(),
        path,
        value,
        from: None,
    }
}

/// A member name as a token of a JSON Pointer (RFC 6901).
fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn compare(path: &str, old: &Value, new: &Value, patch: &mut JsonPatch) {
    if old == new {
        return;
    }
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => {
            for key in old.keys().filter(|key| !new.contains_key(*key)) {
                let path = format!("{path}/{}", escape(key));
                patch.push(operation("remove", path, None));
            }
            for (key, value) in new {
                let path = format!("{path}/{}", escape(key));
                match old.get(key) {
                    Some(before) => compare(&path, before, value, patch),
                    None => patch.push(operation("add", path, Some(value.clone()))),
                }
            }
        }
        (Value::Array(old), Value::Array(new)) if old.len() == new.len() => {
            for (at, (before, after)) in old.iter().zip(new).enumerate() {
                compare(&format!("{path}/{at}"), before, after, patch);
            }
        }
        (Value::Array(old), Value::Array(new)) => {
            let classes = classes_of(old, new);
            let (before, after) = classes.split_at(old.len());
            let kept = longest_common_subsequence(before, after);
            let mut is_kept = vec![(false, false); old.len().max(new.len())];
            for (i, j) in kept {
                is_kept[i].0 = true;
                is_kept[j].1 = true;
            }
            // From the back, so that the positions before stay what they are.
            for at in (0..old.len()).rev().filter(|&at| !is_kept[at].0) {
                patch.push(operation("remove", format!("{path}/{at}"), None));
            }
            for (at, value) in new.iter().enumerate().filter(|(at, _)| !is_kept[*at].1) {
                let path = format!("{path}/{at}");
                patch.push(operation("add", path, Some(value.clone())));
            }
        }
        _ => patch.push(operation("replace", path.to_string(), Some(new.clone()))),
    }
}

/// The tokens of a JSON Pointer.
fn tokens(pointer: &str) -> DiffResult<Vec<String>> {
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    let rest = pointer
        .strip_prefix('/')
        .ok_or_else(|| invalid(format!("not a JSON Pointer: {pointer}")))?;
    rest.split('/')
        .map(|token| {
            let mut out = String::new();
            let mut chars = token.chars();
            while let Some(c) = chars.next() {
                out.push(match c {
                    '~' => match chars.next() {
                        Some('0') => '~',
                        Some('1') => '/',
                        _ => return Err(invalid(format!("bad escape in {pointer}"))),
                    },
                    c => c,
                });
            }
            Ok(out)
        })
        .collect()
}

/// An array position: digits without a leading zero, below `limit`.
fn position(token: &str, limit: usize) -> DiffResult<usize> {
    let canonical = token == "0" || !token.starts_with('0');
    token
        .parse::<usize>()
        .ok()
        .filter(|&at| canonical && at < limit && token.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| invalid(format!("no array element {token}")))
}

fn missing(pointer: &str) -> DiffError {
    invalid(format!("no value at {pointer}"))
}

fn lookup<'a>(document: &'a mut Value, path: &[String]) -> DiffResult<&'a mut Value> {
    let mut at = document;
    for token in path {
        at = match at {
            Value::Object(members) => members.get_mut(token).ok_or_else(|| missing(token))?,
            Value::Array(items) => {
                let position = position(token, items.len())?;
                &mut items[position]
            }
            _ => return Err(missing(token)),
        };
    }
    Ok(at)
}

fn add(document: &mut Value, path: &[String], value: Value) -> DiffResult<()> {
    let Some((last, parent)) = path.split_last() else {
        *document = value;
        return Ok(());
    };
    match lookup(document, parent)? {
        Value::Object(members) => {
            members.insert(last.clone(), value);
        }
        Value::Array(items) => {
            let at = if last == "-" {
                items.len()
            } else {
                position(last, items.len() + 1)?
            };
            items.insert(at, value);
        }
        _ => return Err(missing(last)),
    }
    Ok(())
}

fn remove(document: &mut Value, path: &[String]) -> DiffResult<Value> {
    let Some((last, parent)) = path.split_last() else {
        return Err(invalid("the whole document cannot be removed"));
    };
    match lookup(document, parent)? {
        Value::Object(members) => members.remove(last).ok_or_else(|| missing(last)),
        Value::Array(items) => {
            let at = position(last, items.len())?;
            Ok(items.remove(at))
        }
        _ => Err(missing(last)),
    }
}

/// Applies a JSON Patch (RFC 6902): all of it, or none.
///
/// # Errors
///
/// [`DiffError::InvalidComparison`] for an unknown operation, a missing
/// `value` or `from`, a path without a target, a failing `test`, a patch of
/// more than 100 000 operations, or a result of more than 64 MiB (values plus
/// bytes of text) or 512 levels.
pub fn apply_json_patch(document: &Value, patch: &[JsonPatchOp]) -> DiffResult<Value> {
    if patch.len() > MAX_OPERATIONS {
        return Err(invalid("the patch has too many operations"));
    }
    let mut result = document.clone();
    // Grows with every insertion and never shrinks, which bounds the work.
    let mut total = measure(document).0.min(MAX_SIZE);
    for step in patch {
        let path = tokens(&step.path)?;
        let value = || {
            step.value
                .clone()
                .ok_or_else(|| invalid(format!("{} needs a value", step.op)))
        };
        let from = || {
            step.from
                .as_deref()
                .ok_or_else(|| invalid(format!("{} needs from", step.op)))
                .and_then(tokens)
        };
        match step.op.as_str() {
            "add" => {
                let value = value()?;
                admit(&mut total, &value, path.len())?;
                add(&mut result, &path, value)?;
            }
            "remove" => {
                remove(&mut result, &path)?;
            }
            "replace" => {
                let value = value()?;
                admit(&mut total, &value, path.len())?;
                *lookup(&mut result, &path)? = value;
            }
            "move" => {
                let from = from()?;
                if path.len() > from.len() && path.starts_with(&from) {
                    return Err(invalid("a value cannot be moved into itself"));
                }
                if from != path {
                    let moved = remove(&mut result, &from)?;
                    if path.len() + measure(&moved).1 > MAX_NESTING {
                        return Err(invalid("the patched document would be too deep"));
                    }
                    add(&mut result, &path, moved)?;
                } else {
                    lookup(&mut result, &path)?;
                }
            }
            "copy" => {
                let source = lookup(&mut result, &from()?)?;
                admit(&mut total, source, path.len())?;
                let copied = source.clone();
                add(&mut result, &path, copied)?;
            }
            "test" => {
                if *lookup(&mut result, &path)? != value()? {
                    return Err(invalid(format!("test of {} failed", step.path)));
                }
            }
            other => return Err(invalid(format!("unknown operation {other}"))),
        }
    }
    Ok(result)
}

/// Applies a JSON Merge Patch (RFC 7386, section 2).
#[must_use]
pub fn apply_json_merge_patch(target: &Value, patch: &Value) -> Value {
    let Value::Object(changes) = patch else {
        return patch.clone();
    };
    let mut members = match target {
        Value::Object(members) => members.clone(),
        _ => Map::new(),
    };
    for (key, value) in changes {
        if value.is_null() {
            members.remove(key);
        } else {
            let before = members.get(key).cloned().unwrap_or(Value::Null);
            members.insert(key.clone(), apply_json_merge_patch(&before, value));
        }
    }
    Value::Object(members)
}

/// The member of the JSON form of a statute that a change is about, as a
/// pointer; for a precondition or an exception, the position in the new
/// version (the old one for a removal).
pub(super) fn pointer(target: &ChangeTarget) -> String {
    match target {
        ChangeTarget::Title => "/title".to_string(),
        ChangeTarget::Precondition { index } => format!("/preconditions/{index}"),
        ChangeTarget::Effect => "/effect".to_string(),
        ChangeTarget::DiscretionLogic => "/discretion_logic".to_string(),
        ChangeTarget::Metadata { key } => match key.as_str() {
            EFFECTIVE_DATE | EXPIRY_DATE | ENACTED_AT | AMENDED_AT => {
                format!("/{}", key.replace('.', "/"))
            }
            key => match exception_index(key) {
                Some(index) => format!("/exceptions/{index}"),
                None => format!("/{}", escape(key)),
            },
        },
    }
}

fn exception_index(key: &str) -> Option<usize> {
    key.strip_prefix(EXCEPTION_PREFIX)?
        .strip_suffix(']')?
        .parse()
        .ok()
}

fn unreadable(change: &Change) -> DiffError {
    invalid(format!(
        "the values of the change of {} cannot be read",
        change.target
    ))
}

/// A value of a change in the JSON form of the field; `null` for no value.
fn typed(change: &Change, text: Option<&String>) -> DiffResult<Value> {
    let Some(text) = text else {
        return match &change.target {
            ChangeTarget::Metadata { key } if key == DERIVES_FROM || key == APPLIES_TO => {
                Ok(Value::Array(Vec::new()))
            }
            _ => Ok(Value::Null),
        };
    };
    let value = match &change.target {
        ChangeTarget::Title | ChangeTarget::DiscretionLogic => Some(Value::String(text.clone())),
        ChangeTarget::Precondition { .. } => debug_text::read::<Condition>(text)
            .map(|value| json(&value))
            .transpose()?,
        ChangeTarget::Effect => debug_text::read::<Effect>(text)
            .map(|value| json(&value))
            .transpose()?,
        ChangeTarget::Metadata { key } => match key.as_str() {
            EFFECTIVE_DATE | EXPIRY_DATE => text
                .parse::<chrono::NaiveDate>()
                .ok()
                .map(|date| json(&date))
                .transpose()?,
            ENACTED_AT | AMENDED_AT => DateTime::parse_from_rfc3339(text)
                .ok()
                .map(|time| json(&time.with_timezone(&Utc)))
                .transpose()?,
            VERSION => text.parse::<u32>().ok().map(Value::from),
            JURISDICTION => Some(Value::String(text.clone())),
            DERIVES_FROM | APPLIES_TO => debug_text::read::<Vec<String>>(text)
                .map(|list| json(&list))
                .transpose()?,
            key if exception_index(key).is_some() => debug_text::read::<StatuteException>(text)
                .map(|value| json(&value))
                .transpose()?,
            _ => None,
        },
    };
    value.ok_or_else(|| unreadable(change))
}

/// Whether the values of a change can be read back as typed data.
pub(crate) fn is_readable(change: &Change) -> bool {
    typed(change, change.old_value.as_ref()).is_ok()
        && typed(change, change.new_value.as_ref()).is_ok()
}

/// Where an element of a list stood in the old version: its new position when
/// the description of [`crate::diff`] names no other.
fn old_position(change: &Change, new_position: usize) -> DiffResult<usize> {
    let number = |text: &str| {
        let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<usize>().ok()?.checked_sub(1)
    };
    let description = &change.description;
    let named = description
        .split_once("moved from position ")
        .or_else(|| description.split_once("(previously "))
        .map(|(_, rest)| number(rest));
    match named {
        Some(found) => found.ok_or_else(|| unreadable(change)),
        None if change.change_type == ChangeType::Reordered
            && matches!(change.target, ChangeTarget::Precondition { .. }) =>
        {
            Err(unreadable(change))
        }
        None => Ok(new_position),
    }
}

/// Removals, additions and replacements within one list of a statute, in an
/// order in which they can be applied one after the other.
#[derive(Default)]
struct ListEdits {
    removed: Vec<usize>,
    added: Vec<(usize, Value)>,
    replaced: Vec<(usize, Value)>,
}

impl ListEdits {
    fn write(mut self, list: &str, patch: &mut JsonPatch) {
        self.removed.sort_unstable_by(|a, b| b.cmp(a));
        self.added.sort_by_key(|(at, _)| *at);
        for at in self.removed {
            patch.push(operation("remove", format!("/{list}/{at}"), None));
        }
        for (at, value) in self.added {
            patch.push(operation("add", format!("/{list}/{at}"), Some(value)));
        }
        for (at, value) in self.replaced {
            patch.push(operation("replace", format!("/{list}/{at}"), Some(value)));
        }
    }
}

/// The JSON Patch that applies the changes of a diff to the JSON form of the
/// old statute.
///
/// # Errors
///
/// [`DiffError::InvalidComparison`] when a change does not state its values
/// or positions in the form [`crate::diff`] writes.
pub fn try_to_json_patch(diff: &StatuteDiff) -> DiffResult<JsonPatch> {
    let mut patch = Vec::new();
    let mut preconditions = ListEdits::default();
    let mut exceptions = ListEdits::default();
    for change in &diff.changes {
        let (list, index, stays) = match &change.target {
            // A modified precondition keeps its place among its unchanged
            // neighbours, so it is replaced there; a modified exception may
            // cross them.
            ChangeTarget::Precondition { index } => (&mut preconditions, *index, true),
            ChangeTarget::Metadata { key } => match exception_index(key) {
                Some(index) => (&mut exceptions, index, false),
                None => {
                    let value = typed(change, change.new_value.as_ref())?;
                    patch.push(operation("replace", pointer(&change.target), Some(value)));
                    continue;
                }
            },
            _ => {
                let value = typed(change, change.new_value.as_ref())?;
                patch.push(operation("replace", pointer(&change.target), Some(value)));
                continue;
            }
        };
        let value = || typed(change, change.new_value.as_ref());
        match change.change_type {
            ChangeType::Added => list.added.push((index, value()?)),
            ChangeType::Removed => list.removed.push(index),
            ChangeType::Modified if stays => list.replaced.push((index, value()?)),
            ChangeType::Modified | ChangeType::Reordered => {
                list.removed.push(old_position(change, index)?);
                list.added.push((index, value()?));
            }
        }
    }
    preconditions.write("preconditions", &mut patch);
    exceptions.write("exceptions", &mut patch);
    Ok(patch)
}

/// The JSON Merge Patch of a diff.
///
/// # Errors
///
/// As [`try_to_json_patch`], and for a change of a precondition or an
/// exception: a merge patch replaces an array whole, and a diff does not hold
/// the unchanged elements. Use [`statute_json_merge_patch`].
pub fn try_to_json_merge_patch(diff: &StatuteDiff) -> DiffResult<Value> {
    let mut patch = Value::Object(Map::new());
    for change in &diff.changes {
        add_member(&mut patch, change)?;
    }
    Ok(patch)
}

/// Adds the member of one change to a merge patch.
pub(super) fn add_member(patch: &mut Value, change: &Change) -> DiffResult<()> {
    let is_list = matches!(change.target, ChangeTarget::Precondition { .. })
        || matches!(&change.target, ChangeTarget::Metadata { key } if exception_index(key).is_some());
    if is_list {
        return Err(invalid(format!(
            "a merge patch cannot express a change of one element ({})",
            change.target
        )));
    }
    let mut value = typed(change, change.new_value.as_ref())?;
    if change.target == ChangeTarget::Effect {
        // Parameters that disappeared have to be removed by name.
        let before = typed(change, change.old_value.as_ref())?;
        value = merge_between(&before, &value);
    }
    let path = tokens(&pointer(&change.target))?;
    let mut at = patch;
    for token in &path {
        let Value::Object(members) = at else {
            return Err(invalid("two changes of one member"));
        };
        at = members
            .entry(token.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    *at = value;
    Ok(())
}
