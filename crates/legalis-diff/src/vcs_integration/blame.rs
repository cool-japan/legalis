//! Who last changed each part of a statute.

use super::history::History;
use super::{BlameEntry, BlameInfo, StatuteVersion};
use crate::ChangeTarget;
use crate::alignment::origins;
use crate::fields::{
    AMENDED_AT, APPLIES_TO, DERIVES_FROM, EFFECTIVE_DATE, ENACTED_AT, EXPIRY_DATE, JURISDICTION,
    VERSION,
};
use crate::service_error::ServiceResult;
use legalis_core::{Statute, TemporalValidity};
use std::collections::BTreeMap;
use std::fmt::Debug;

/// A part of a version of a statute.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    /// A field that is there as a whole.
    Field(ChangeTarget),
    Precondition(usize),
    Exception(usize),
}

impl Part {
    /// The name that a diff gives the part.
    fn target(&self) -> String {
        match self {
            Self::Field(target) => target.to_string(),
            Self::Precondition(index) => ChangeTarget::Precondition { index: *index }.to_string(),
            Self::Exception(index) => metadata(&format!("exceptions[{index}]")).to_string(),
        }
    }
}

fn metadata(key: &str) -> ChangeTarget {
    ChangeTarget::Metadata {
        key: key.to_string(),
    }
}

/// The fields of a statute that have a value, with their text.
fn fields(statute: &Statute) -> Vec<(ChangeTarget, String)> {
    // Without `..`: a field added to `Statute` must be attributed here.
    let Statute {
        id: _,
        title,
        preconditions: _,
        effect,
        discretion_logic,
        temporal_validity,
        version,
        jurisdiction,
        derives_from,
        applies_to,
        exceptions: _,
    } = statute;
    let TemporalValidity {
        effective_date,
        expiry_date,
        enacted_at,
        amended_at,
    } = temporal_validity;
    fn text<T: Debug>(value: &Option<T>) -> Option<String> {
        value.as_ref().map(|value| format!("{value:?}"))
    }
    let list = |items: &[String]| (!items.is_empty()).then(|| format!("{items:?}"));
    // The parameters of an effect are in no particular order, so their text
    // is not a value that can be compared.
    let mut parameters: Vec<_> = effect.parameters.iter().collect();
    parameters.sort();
    let effect = format!(
        "{:?} {:?} {parameters:?}",
        effect.effect_type, effect.description
    );
    [
        (ChangeTarget::Title, Some(title.clone())),
        (ChangeTarget::Effect, Some(effect)),
        (ChangeTarget::DiscretionLogic, discretion_logic.clone()),
        (metadata(EFFECTIVE_DATE), text(effective_date)),
        (metadata(EXPIRY_DATE), text(expiry_date)),
        (metadata(ENACTED_AT), text(enacted_at)),
        (metadata(AMENDED_AT), text(amended_at)),
        (metadata(VERSION), Some(version.to_string())),
        (metadata(JURISDICTION), jurisdiction.clone()),
        (metadata(DERIVES_FROM), list(derives_from)),
        (metadata(APPLIES_TO), list(applies_to)),
    ]
    .into_iter()
    .filter_map(|(target, value)| Some((target, value?)))
    .collect()
}

/// The same parts in an older version; `None` for a part that is not in it.
fn trace(parts: &[Part], new: &Statute, old: &Statute) -> Vec<Option<Part>> {
    let (new_fields, old_fields) = (fields(new), fields(old));
    let preconditions = origins(&old.preconditions, &new.preconditions);
    let exceptions = origins(&old.exceptions, &new.exceptions);
    parts
        .iter()
        .map(|part| match part {
            Part::Field(target) => {
                let value = |fields: &[(ChangeTarget, String)]| {
                    fields
                        .iter()
                        .find(|(name, _)| name == target)
                        .map(|(_, value)| value.clone())
                };
                (value(&new_fields) == value(&old_fields)).then(|| part.clone())
            }
            Part::Precondition(at) => preconditions[*at].map(Part::Precondition),
            Part::Exception(at) => exceptions[*at].map(Part::Exception),
        })
        .collect()
}

/// Follows every part of the statute back to the commit that brought it. A
/// part that a merge took over is followed into the parent that has it.
///
/// `None` when the commit has no such statute.
pub(super) fn blame(
    history: &History,
    head: usize,
    statute_id: &str,
) -> ServiceResult<Option<BlameInfo>> {
    let Some(entry) = history.state(head, statute_id) else {
        return Ok(None);
    };
    let current = &entry.version()?.statute;
    let parts: Vec<Part> = std::iter::once(Part::Field(ChangeTarget::Title))
        .chain((0..current.preconditions.len()).map(Part::Precondition))
        .chain((0..current.exceptions.len()).map(Part::Exception))
        .chain(
            fields(current)
                .into_iter()
                .map(|(target, _)| target)
                .filter(|target| *target != ChangeTarget::Title)
                .map(Part::Field),
        )
        .collect();
    let mut found: Vec<Option<BlameEntry>> = vec![None; parts.len()];
    // Per commit, the parts whose origin is this commit or one before it: the
    // position in `parts` and what the part is in the version of the commit.
    let mut open: BTreeMap<usize, Vec<(usize, Part)>> = BTreeMap::new();
    open.insert(head, parts.iter().cloned().enumerate().collect());
    // Children come after their parents, so a commit is taken only when
    // nothing can be added to it any more.
    while let Some((position, mut here)) = open.pop_last() {
        let node = history.at(position);
        let Some(change) = node.changes.get(statute_id) else {
            // The same version as in the first parent.
            if let Some(&parent) = node.parents.first() {
                open.entry(parent).or_default().append(&mut here);
            }
            continue;
        };
        // A part is only ever followed into a commit that has the statute.
        let Some(entry) = change else { continue };
        let version: &StatuteVersion = entry.version()?;
        for &parent in &node.parents {
            let Some(before) = history.state(parent, statute_id) else {
                continue;
            };
            let asked: Vec<Part> = here.iter().map(|(_, part)| part.clone()).collect();
            let traced = trace(&asked, &version.statute, &before.version()?.statute);
            let mut rest = Vec::new();
            for ((slot, part), origin) in here.into_iter().zip(traced) {
                match origin {
                    Some(origin) => open.entry(parent).or_default().push((slot, origin)),
                    None => rest.push((slot, part)),
                }
            }
            here = rest;
        }
        for (slot, _) in here {
            found[slot] = Some(BlameEntry {
                target: parts[slot].target(),
                author: version.author.clone(),
                commit_hash: version.commit_hash.clone(),
                timestamp: version.timestamp,
                commit_message: version.commit_message.clone(),
            });
        }
    }
    Ok(Some(BlameInfo {
        statute_id: statute_id.to_string(),
        entries: found.into_iter().flatten().collect(),
    }))
}
