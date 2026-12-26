//! Positions of the members of JSON objects.

use super::{Action, Changes, excerpt, not_well_formed};
use crate::{InteropError, InteropResult};
use std::ops::Range;

struct Member {
    key: Range<usize>,
    name: String,
    value: Range<usize>,
    /// Whether the value is a string, number or boolean.
    scalar: bool,
}

struct Object {
    /// Position after the opening brace.
    inside: usize,
    members: Vec<Member>,
    /// Whether it is the document, or an element of the array that is.
    top: bool,
}

/// A JSON document, scanned.
pub(super) struct Document<'t> {
    text: &'t str,
    objects: Vec<Object>,
}

/// An array or object that is still open.
struct Open {
    /// Index in `objects`; `None` for an array.
    object: Option<usize>,
}

impl<'t> Document<'t> {
    pub(super) fn scan(text: &'t str) -> InteropResult<Self> {
        // The grammar is checked here; the scan below relies on it.
        serde_json::from_str::<serde::de::IgnoredAny>(text)
            .map_err(|e| InteropError::ParseError(format!("not well-formed JSON: {e}")))?;
        let mut document = Self {
            text,
            objects: Vec::new(),
        };
        let mut open: Vec<Open> = Vec::new();
        let bytes = text.as_bytes();
        let mut at = 0;
        while let Some(&byte) = bytes.get(at) {
            let start = at;
            match byte {
                b'{' | b'[' => {
                    let top = match open.as_slice() {
                        [] => true,
                        [outer] => outer.object.is_none(),
                        _ => false,
                    };
                    let object = (byte == b'{').then(|| {
                        document.objects.push(Object {
                            inside: at + 1,
                            members: Vec::new(),
                            top,
                        });
                        document.objects.len() - 1
                    });
                    open.push(Open { object });
                    at += 1;
                }
                b'}' | b']' => {
                    open.pop();
                    at += 1;
                    document.value_ends(&open, start, at, false);
                }
                b'"' => {
                    at += 1;
                    while let Some(&inner) = bytes.get(at) {
                        at += match inner {
                            b'\\' => 2,
                            b'"' => break,
                            _ => 1,
                        };
                    }
                    at += 1;
                    let after = text.get(at..).unwrap_or_default().trim_start();
                    let is_key = after.starts_with(':');
                    let object = open.last().and_then(|o| o.object);
                    if let Some(object) = object.filter(|_| is_key) {
                        let raw = text.get(start..at).unwrap_or_default();
                        let name = serde_json::from_str(raw)
                            .map_err(|_| not_well_formed("JSON", text, start))?;
                        let colon = text.len() - after.len();
                        if let Some(object) = document.objects.get_mut(object) {
                            object.members.push(Member {
                                key: start..at,
                                name,
                                // The end is set when the value ends.
                                value: colon + 1..colon + 1,
                                scalar: false,
                            });
                        }
                        at = colon + 1;
                    } else {
                        document.value_ends(&open, start, at, true);
                    }
                }
                b' ' | b'\t' | b'\r' | b'\n' | b',' | b':' => at += 1,
                _ => {
                    while bytes
                        .get(at)
                        .is_some_and(|b| b.is_ascii_alphanumeric() || b"+-.".contains(b))
                    {
                        at += 1;
                    }
                    if at == start {
                        return Err(not_well_formed("JSON", text, at));
                    }
                    let null = text.get(start..at) == Some("null");
                    document.value_ends(&open, start, at, !null);
                }
            }
        }
        Ok(document)
    }

    /// Records the end of a value that belongs to the innermost object.
    fn value_ends(&mut self, open: &[Open], start: usize, end: usize, scalar: bool) {
        if let Some(object) = open.last().and_then(|o| o.object)
            && let Some(member) = self
                .objects
                .get_mut(object)
                .and_then(|o| o.members.last_mut())
        {
            member.value.end = end;
            member.scalar = scalar;
            if scalar {
                member.value.start = start;
            }
        }
    }

    pub(super) fn apply(&self, action: &Action<'_>, changes: &mut Changes) {
        match action {
            Action::Rename { from, to } => self.rename(from, to, changes),
            Action::Add { name, value } => self.add(name, value, changes),
            Action::Remove { name } => self.remove(name, changes),
            Action::Transform { field, function } => {
                for member in self.objects.iter().flat_map(|o| &o.members) {
                    if member.name != *field {
                        continue;
                    }
                    if !member.scalar {
                        changes.refuse("the value is null, an array or an object");
                        continue;
                    }
                    let raw = self.text.get(member.value.clone()).unwrap_or_default();
                    let string: Option<String> = serde_json::from_str(raw).ok();
                    match function(string.as_deref().unwrap_or(raw)) {
                        Ok(new) => {
                            let keep = string.is_none()
                                && serde_json::from_str::<serde_json::Value>(&new)
                                    .is_ok_and(|v| v.is_number() || v.is_boolean());
                            changes.fields += 1;
                            changes.replace(
                                member.value.clone(),
                                if keep { new } else { json_string(&new) },
                            );
                        }
                        Err(why) => changes.refuse(format!("{}: {why}", excerpt(raw))),
                    }
                }
            }
        }
    }

    fn rename(&self, from: &str, to: &str, changes: &mut Changes) {
        for object in &self.objects {
            let found = object.members.iter().filter(|m| m.name == from);
            if from != to && object.members.iter().any(|m| m.name == to) {
                for _ in found {
                    changes.refuse(format!("an object already has a member '{to}'"));
                }
                continue;
            }
            for member in found {
                changes.fields += 1;
                changes.replace(member.key.clone(), json_string(to));
            }
        }
    }

    fn add(&self, name: &str, value: &str, changes: &mut Changes) {
        let mut anywhere = false;
        for object in self.objects.iter().filter(|o| o.top) {
            anywhere = true;
            if object.members.iter().any(|m| m.name == name) {
                continue;
            }
            let member = format!("{}: {}", json_string(name), json_string(value));
            changes.fields += 1;
            match object.members.last() {
                Some(last) => {
                    changes.replace(last.value.end..last.value.end, format!(", {member}"));
                }
                None => changes.replace(object.inside..object.inside, member),
            }
        }
        if !anywhere {
            changes.refuse("the document is neither an object nor an array of objects");
        }
    }

    fn remove(&self, name: &str, changes: &mut Changes) {
        for object in &self.objects {
            let mut kept_end = None;
            for (n, member) in object.members.iter().enumerate() {
                if member.name != name {
                    kept_end = Some(member.value.end);
                    continue;
                }
                changes.fields += 1;
                let range = match (object.members.get(n + 1), kept_end) {
                    // With the comma after it, or else the one before it.
                    (Some(next), _) => member.key.start..next.key.start,
                    (None, Some(end)) => end..member.value.end,
                    (None, None) => member.key.start..member.value.end,
                };
                changes.replace(range, "");
            }
        }
    }
}

fn json_string(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}
