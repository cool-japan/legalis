//! Carrying out one [`Change`] on a statute: the inverse of [`crate::fields`].
//!
//! A change names what it starts from (`old_value`) and what it leads to
//! (`new_value`) in the notation that [`crate::diff`] writes. It is carried
//! out only on a statute that has the old value: otherwise the change was made
//! for another version, which is [`PatchError::Stale`] and not a reason to
//! guess.

use crate::debug_text::read;
use crate::fields::{
    AMENDED_AT, APPLIES_TO, DERIVES_FROM, EFFECTIVE_DATE, ENACTED_AT, EXCEPTION_PREFIX,
    EXPIRY_DATE, JURISDICTION, VERSION,
};
use crate::{Change, ChangeTarget, ChangeType};
use chrono::{DateTime, NaiveDate, Utc};
use legalis_core::Statute;
use serde::de::DeserializeOwned;
use std::fmt::Debug;

/// Why a change was not carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PatchError {
    /// The statute does not have the value that the change starts from.
    Stale,
    /// The change makes no sense for any statute.
    Invalid(String),
}

type Patched<T> = Result<T, PatchError>;

fn invalid<T>(what: impl Into<String>) -> Patched<T> {
    Err(PatchError::Invalid(what.into()))
}

/// The statute with the change carried out.
pub(crate) fn apply_change(statute: &Statute, change: &Change) -> Patched<Statute> {
    let mut statute = statute.clone();
    let validity = &mut statute.temporal_validity;
    match &change.target {
        ChangeTarget::Title => required(&mut statute.title, change, |text| Some(text.into()))?,
        ChangeTarget::Precondition { index } => {
            list_item(&mut statute.preconditions, *index, change)?;
        }
        ChangeTarget::Effect => required(&mut statute.effect, change, read)?,
        ChangeTarget::DiscretionLogic => optional(&mut statute.discretion_logic, change, text)?,
        ChangeTarget::Metadata { key } => match key.as_str() {
            EFFECTIVE_DATE => optional(&mut validity.effective_date, change, date)?,
            EXPIRY_DATE => optional(&mut validity.expiry_date, change, date)?,
            ENACTED_AT => optional(&mut validity.enacted_at, change, instant)?,
            AMENDED_AT => optional(&mut validity.amended_at, change, instant)?,
            VERSION => required(&mut statute.version, change, |text| text.parse().ok())?,
            JURISDICTION => optional(&mut statute.jurisdiction, change, text)?,
            DERIVES_FROM => names(&mut statute.derives_from, change)?,
            APPLIES_TO => names(&mut statute.applies_to, change)?,
            key => match exception_index(key) {
                Some(index) => list_item(&mut statute.exceptions, index, change)?,
                None => return invalid(format!("a statute has no field {key:?}")),
            },
        },
    }
    Ok(statute)
}

fn exception_index(key: &str) -> Option<usize> {
    let index = key.strip_prefix(EXCEPTION_PREFIX)?.strip_suffix(']')?;
    index.parse().ok()
}

fn text(value: &str) -> Option<String> {
    Some(value.to_string())
}

fn date(value: &str) -> Option<NaiveDate> {
    value.parse().ok()
}

fn instant(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|instant| instant.to_utc())
}

/// Reads the old and the new value, and checks that both are there exactly
/// when the type of the change says so.
fn ends<T>(change: &Change, read: impl Fn(&str) -> Option<T>) -> Patched<(Option<T>, Option<T>)> {
    let (has_old, has_new) = match change.change_type {
        ChangeType::Added => (false, true),
        ChangeType::Removed => (true, false),
        ChangeType::Modified | ChangeType::Reordered => (true, true),
    };
    let end = |value: &Option<String>, wanted: bool, name: &str| match (value, wanted) {
        (None, false) => Ok(None),
        (Some(value), true) => match read(value) {
            Some(value) => Ok(Some(value)),
            None => invalid(format!(
                "the {name} value of {} is unreadable",
                change.target
            )),
        },
        (None, true) => invalid(format!("the {name} value of {} is missing", change.target)),
        (Some(_), false) => invalid(format!(
            "{:?} of {} has no {name} value",
            change.change_type, change.target
        )),
    };
    Ok((
        end(&change.old_value, has_old, "old")?,
        end(&change.new_value, has_new, "new")?,
    ))
}

/// A field that always has a value.
fn required<T: PartialEq>(
    field: &mut T,
    change: &Change,
    read: impl Fn(&str) -> Option<T>,
) -> Patched<()> {
    if change.change_type != ChangeType::Modified {
        return invalid(format!("{} can only be modified", change.target));
    }
    if let (Some(old), Some(new)) = ends(change, read)? {
        if *field != old {
            return Err(PatchError::Stale);
        }
        *field = new;
    }
    Ok(())
}

fn optional<T: PartialEq>(
    field: &mut Option<T>,
    change: &Change,
    read: impl Fn(&str) -> Option<T>,
) -> Patched<()> {
    if change.change_type == ChangeType::Reordered {
        return invalid(format!("{} has no order", change.target));
    }
    let (old, new) = ends(change, read)?;
    if *field != old {
        return Err(PatchError::Stale);
    }
    *field = new;
    Ok(())
}

/// A list of names, which changes as a whole.
fn names(field: &mut Vec<String>, change: &Change) -> Patched<()> {
    let (old, new) = ends(change, read::<Vec<String>>)?;
    if *field != old.unwrap_or_default() {
        return Err(PatchError::Stale);
    }
    *field = new.unwrap_or_default();
    Ok(())
}

/// An item of a list. The index is the position in the new list, for a
/// removal in the old one. An item that is not where the change says is found
/// by its value, if there is only one of it.
fn list_item<T>(list: &mut Vec<T>, index: usize, change: &Change) -> Patched<()>
where
    T: PartialEq + Debug + DeserializeOwned,
{
    let (old, new) = ends(change, read::<T>)?;
    let at = match &old {
        None => None,
        Some(old) => Some(position(list, index, old).ok_or(PatchError::Stale)?),
    };
    match (at, new) {
        (Some(at), Some(new)) if change.change_type == ChangeType::Modified => list[at] = new,
        (at, new) => {
            if let Some(at) = at {
                list.remove(at);
            }
            if let Some(new) = new {
                if index > list.len() {
                    return Err(PatchError::Stale);
                }
                list.insert(index, new);
            }
        }
    }
    Ok(())
}

fn position<T: PartialEq>(list: &[T], index: usize, value: &T) -> Option<usize> {
    if list.get(index) == Some(value) {
        return Some(index);
    }
    let mut found = (0..list.len()).filter(|&at| list[at] == *value);
    found.next().filter(|_| found.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_text::tests::every_kind;
    use crate::diff;
    use legalis_core::{Condition, Effect, EffectType, StatuteException};
    use proptest::prelude::*;

    fn law() -> Statute {
        let mut law = Statute::new(
            "law",
            "Law",
            Effect::new(EffectType::Grant, "Benefit").with_parameter("a", "1"),
        );
        law.preconditions = every_kind().into_iter().take(4).collect();
        law.exceptions = vec![StatuteException::new(
            "x",
            "an \"exception\"",
            Condition::HasAttribute { key: "k".into() },
        )];
        law.applies_to = vec!["person".into()];
        law
    }

    /// One edit of every kind.
    fn edited(mut law: Statute, edit: usize, at: usize, text: String) -> Statute {
        let condition = Condition::HasAttribute { key: text.clone() };
        let count = law.preconditions.len();
        let day = NaiveDate::from_ymd_opt(2000 + (at % 99) as i32, 1, 31);
        match edit {
            0 => law.title = text,
            1 => law.preconditions.insert(at % (count + 1), condition),
            2 => drop(law.preconditions.remove(at % count)),
            3 => law.preconditions[at % count] = condition,
            4 => law.preconditions.rotate_left(1),
            5 => law.effect.description = text,
            6 => law.discretion_logic = Some(text),
            7 => law.exceptions[0].description = text,
            8 => law.exceptions.clear(),
            9 => law
                .exceptions
                .insert(at % 2, StatuteException::new("y", text, condition)),
            10 => law.temporal_validity.effective_date = day,
            11 => law.temporal_validity.expiry_date = day,
            12 => {
                law.temporal_validity.amended_at = DateTime::from_timestamp(at as i64, at as u32);
            }
            13 => law.version = at as u32,
            14 => law.jurisdiction = Some(text),
            15 => law.derives_from = vec![text],
            16 => law.applies_to.push(text),
            _ => law.applies_to.clear(),
        }
        law
    }

    proptest! {
        /// Carrying out the change between two statutes gives the second one,
        /// and undoing it is refused on any but the first.
        #[test]
        fn a_change_leads_from_the_old_to_the_new(
            edit in 0_usize..18, at in 0_usize..1000, text in ".{0,12}",
        ) {
            let old = law();
            let new = edited(old.clone(), edit, at, text);
            let changes = diff(&old, &new).expect("same id").changes;
            prop_assume!(changes.len() == 1);
            let patched = apply_change(&old, &changes[0]).expect("applies");
            prop_assert!(diff(&patched, &new).expect("same id").changes.is_empty());
            if changes[0].change_type == ChangeType::Modified {
                prop_assert_eq!(apply_change(&new, &changes[0]).err(), Some(PatchError::Stale));
            }
        }

        #[test]
        fn a_strange_change_is_an_error(
            index in any::<usize>(), kind in 0_usize..4, target in 0_usize..6,
            old in proptest::option::of(".{0,20}"), new in proptest::option::of(".{0,20}"),
        ) {
            let change_type = [
                ChangeType::Added, ChangeType::Removed, ChangeType::Modified, ChangeType::Reordered,
            ][kind];
            let key = |key: &str| ChangeTarget::Metadata { key: key.to_string() };
            let target = [
                ChangeTarget::Precondition { index }, ChangeTarget::Effect, key(VERSION),
                key(&format!("exceptions[{index}]")), key("unknown"), key(EXPIRY_DATE),
            ][target].clone();
            let change = Change {
                change_type, target, description: String::new(), old_value: old, new_value: new,
            };
            prop_assert!(apply_change(&law(), &change).is_err());
        }
    }

    #[test]
    fn an_item_that_moved_is_found_by_its_value() {
        let old = law();
        let mut new = old.clone();
        new.preconditions[2] = Condition::HasAttribute { key: "new".into() };
        let change = diff(&old, &new).expect("same id").changes.remove(0);
        let mut shifted = old.clone();
        shifted.preconditions.remove(0);
        let patched = apply_change(&shifted, &change).expect("found");
        assert_eq!(patched.preconditions[1], new.preconditions[2]);
        // Twice the same: nobody knows which one is meant.
        shifted.preconditions = vec![old.preconditions[2].clone(); 2];
        assert_eq!(
            apply_change(&shifted, &change).err(),
            Some(PatchError::Stale)
        );
    }
}
