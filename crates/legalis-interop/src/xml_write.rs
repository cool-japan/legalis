//! What the exporters of XML rule and process formats share: escaping, XML
//! ids, and the form of conditions and effects.

use crate::condition_expr;
use crate::{ConversionReport, InteropError, InteropResult, prose};
use legalis_core::{Condition, EffectType, Statute};
use std::collections::HashSet;

/// `text` for an attribute value or the content of an element.
///
/// # Errors
///
/// [`InteropError::ConversionError`] for a character that XML 1.0 has no
/// form for.
pub(crate) fn escape(text: &str) -> InteropResult<String> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push_str(&format!("&#{};", u32::from(c))),
            c if c < ' ' || matches!(c, '\u{fffe}' | '\u{ffff}') => {
                return Err(InteropError::ConversionError(format!(
                    "the character U+{:04X} cannot be written in XML",
                    u32::from(c)
                )));
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

/// XML ids that are unique in one document.
#[derive(Default)]
pub(crate) struct Ids(HashSet<String>);

impl Ids {
    /// An id made of `wanted`, which is kept when it already is a free id.
    pub(crate) fn id(&mut self, wanted: &str) -> String {
        let mut id: String = wanted
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if !id.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            id.insert_str(0, "id_");
        }
        let base = id.clone();
        let mut n = 1;
        while !self.0.insert(id.clone()) {
            n += 1;
            id = format!("{base}_{n}");
        }
        id
    }
}

/// The preconditions of `statute` as one expression; `None` without any.
pub(crate) fn expression(statute: &Statute) -> InteropResult<Option<String>> {
    let mut parts = Vec::new();
    for condition in &statute.preconditions {
        let level = if statute.preconditions.len() > 1 {
            condition_expr::Level::And
        } else {
            condition_expr::Level::Or
        };
        parts.push(condition_expr::write_operand(condition, level)?.text);
    }
    Ok((!parts.is_empty()).then(|| parts.join(" AND ")))
}

/// The preconditions that `condition` states: the parts of a top-level `AND`,
/// which all have to hold.
pub(crate) fn preconditions(condition: Option<Condition>) -> Vec<Condition> {
    let mut found = Vec::new();
    let mut open: Vec<Condition> = condition.into_iter().collect();
    while let Some(condition) = open.pop() {
        match condition {
            Condition::And(a, b) => open.extend([*b, *a]),
            other => found.push(other),
        }
    }
    found
}

/// Reads a condition written in an expression language of the format; text
/// that is not understood is kept and reported.
pub(crate) fn read_expression(text: &str, report: &mut ConversionReport) -> Option<Condition> {
    prose::expression(text, report)
}

/// The name of an effect type in the attribute `legalisEffect`.
pub(crate) fn effect_name(effect: &EffectType) -> &'static str {
    match effect {
        EffectType::Grant => "Grant",
        EffectType::Revoke => "Revoke",
        EffectType::Obligation => "Obligation",
        EffectType::Prohibition => "Prohibition",
        EffectType::MonetaryTransfer => "MonetaryTransfer",
        EffectType::StatusChange => "StatusChange",
        EffectType::Custom => "Custom",
    }
}

/// The effect type named by [`effect_name`].
pub(crate) fn effect_of(name: Option<&str>) -> Option<EffectType> {
    Some(match name? {
        "Grant" => EffectType::Grant,
        "Revoke" => EffectType::Revoke,
        "Obligation" => EffectType::Obligation,
        "Prohibition" => EffectType::Prohibition,
        "MonetaryTransfer" => EffectType::MonetaryTransfer,
        "StatusChange" => EffectType::StatusChange,
        "Custom" => EffectType::Custom,
        _ => return None,
    })
}
