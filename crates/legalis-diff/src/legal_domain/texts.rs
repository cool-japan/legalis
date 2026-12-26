//! The human-readable texts in the changes of a diff and in a statute.

use crate::{Change, ChangeTarget, debug_text};
use legalis_core::{Condition, Effect, Statute, StatuteException};

/// A text and where it stands.
pub(super) struct Located {
    pub(super) location: String,
    pub(super) text: String,
}

/// The texts of a condition: names of attributes, values, descriptions. The
/// names of variants and operators are not texts. Nothing for a condition
/// nested deeper than the limit.
fn condition_texts(condition: &Condition, out: &mut Vec<String>) {
    if !condition.exceeds_nesting(legalis_core::MAX_CONDITION_DEPTH) {
        walk(condition, out);
    }
}

fn walk(condition: &Condition, out: &mut Vec<String>) {
    match condition {
        Condition::HasAttribute { key } => out.push(key.clone()),
        Condition::AttributeEquals { key, value } => out.extend([key.clone(), value.clone()]),
        Condition::Geographic { region_id, .. } => out.push(region_id.clone()),
        Condition::EntityRelationship {
            target_entity_id, ..
        } => out.extend(target_entity_id.clone()),
        Condition::Percentage { context, .. } => out.push(context.clone()),
        Condition::SetMembership {
            attribute, values, ..
        } => {
            out.push(attribute.clone());
            out.extend(values.iter().cloned());
        }
        Condition::Pattern {
            attribute, pattern, ..
        } => out.extend([attribute.clone(), pattern.clone()]),
        Condition::Calculation { formula, .. } => out.push(formula.clone()),
        Condition::Fuzzy { attribute, .. } => out.push(attribute.clone()),
        Condition::Threshold { attributes, .. } => {
            out.extend(attributes.iter().map(|(name, _)| name.clone()));
        }
        Condition::Custom { description } => out.push(description.clone()),
        Condition::And(a, b) | Condition::Or(a, b) => {
            walk(a, out);
            walk(b, out);
        }
        Condition::Not(inner) => walk(inner, out),
        Condition::Composite { conditions, .. } => {
            conditions.iter().for_each(|(_, inner)| walk(inner, out));
        }
        Condition::Probabilistic { condition, .. } => walk(condition, out),
        _ => {}
    }
}

fn effect_texts(effect: &Effect) -> Vec<(String, String)> {
    let mut texts = vec![("effect".to_string(), effect.description.clone())];
    let mut parameters: Vec<_> = effect.parameters.iter().collect();
    parameters.sort();
    texts.extend(
        parameters
            .into_iter()
            .map(|(name, value)| (format!("effect parameter {name}"), value.clone())),
    );
    texts
}

fn exception_texts(exception: &StatuteException) -> Vec<String> {
    let mut texts = vec![exception.description.clone()];
    condition_texts(&exception.condition, &mut texts);
    texts
}

/// The texts of one value of a change. Conditions, exceptions, effects and
/// lists are written in `Debug` notation and read back; only their texts
/// count. A value that cannot be read is taken as it is.
pub(super) fn value_texts(change: &Change, value: &str) -> Vec<String> {
    let typed = match &change.target {
        ChangeTarget::Precondition { .. } => {
            debug_text::read::<Condition>(value).map(|condition| {
                let mut texts = Vec::new();
                condition_texts(&condition, &mut texts);
                texts
            })
        }
        ChangeTarget::Effect => debug_text::read::<Effect>(value)
            .map(|effect| effect_texts(&effect).into_iter().map(|(_, t)| t).collect()),
        ChangeTarget::Metadata { key } if key.starts_with(crate::fields::EXCEPTION_PREFIX) => {
            debug_text::read::<StatuteException>(value).map(|e| exception_texts(&e))
        }
        ChangeTarget::Metadata { key }
            if key == crate::fields::DERIVES_FROM || key == crate::fields::APPLIES_TO =>
        {
            debug_text::read::<Vec<String>>(value)
        }
        _ => None,
    };
    typed.unwrap_or_else(|| vec![value.to_string()])
}

/// The texts of a statute.
pub(super) fn statute_texts(statute: &Statute) -> Vec<Located> {
    let mut texts = Vec::new();
    let mut push = |location: String, text: String| texts.push(Located { location, text });
    push("title".to_string(), statute.title.clone());
    for (location, text) in effect_texts(&statute.effect) {
        push(location, text);
    }
    if let Some(logic) = &statute.discretion_logic {
        push("discretion logic".to_string(), logic.clone());
    }
    for (i, condition) in statute.preconditions.iter().enumerate() {
        let mut found = Vec::new();
        condition_texts(condition, &mut found);
        for text in found {
            push(format!("precondition {}", i + 1), text);
        }
    }
    for exception in &statute.exceptions {
        for text in exception_texts(exception) {
            push(format!("exception {}", exception.id), text);
        }
    }
    for source in &statute.derives_from {
        push("derivation source".to_string(), source.clone());
    }
    texts
}
