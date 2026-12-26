//! What a change does to the effect of a statute.

use crate::Change;
use crate::debug_text;
use legalis_core::Effect;
use legalis_core::text::normalize::{canonical_caseless_key, collapse_whitespace};

/// The part of an effect that a change touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EffectChange {
    /// The type: a grant becomes a revocation.
    Type,
    /// The parameters, or a number in the description: an amount.
    Terms,
    /// Nothing but capitals and spaces.
    Same,
    /// The words of the description. "Must" and "must not" are only words, so
    /// this says nothing about the meaning.
    Wording,
    /// The change does not say in a readable form.
    Unknown,
}

/// Whether two texts are the same apart from capitals and spaces.
pub(super) fn same_wording(a: &str, b: &str) -> bool {
    let key = |text: &str| canonical_caseless_key(&collapse_whitespace(text));
    key(a) == key(b)
}

pub(super) fn effect_change(change: &Change) -> EffectChange {
    let read = |text: &Option<String>| text.as_deref().and_then(debug_text::read::<Effect>);
    let (Some(old), Some(new)) = (read(&change.old_value), read(&change.new_value)) else {
        return EffectChange::Unknown;
    };
    let numbers = |effect: &Effect| -> Vec<String> {
        let text = effect.description.split(|c: char| !c.is_numeric());
        text.filter(|run| !run.is_empty())
            .map(str::to_string)
            .collect()
    };
    if old.effect_type != new.effect_type {
        EffectChange::Type
    } else if old.parameters != new.parameters || numbers(&old) != numbers(&new) {
        EffectChange::Terms
    } else if same_wording(&old.description, &new.description) {
        EffectChange::Same
    } else {
        EffectChange::Wording
    }
}
