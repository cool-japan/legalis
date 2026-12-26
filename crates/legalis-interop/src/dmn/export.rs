//! Writes statutes as a DMN 1.3 document.

use super::feel::{Column, Names, string};
use super::{EXTENSION, MODEL};
use crate::condition_expr::excerpt;
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat, loss};
use legalis_core::{Condition, Statute};
use std::collections::HashSet;
use std::fmt::Write as _;

/// `text` in an element or an attribute.
fn escape(text: &str) -> InteropResult<String> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // A reader makes other characters of them.
            '\t' | '\n' | '\r' => {
                out.push_str(&format!("&#{};", u32::from(c)));
            }
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {
                return Err(InteropError::ConversionError(format!(
                    "XML has no place for the character U+{:04X} in '{}'",
                    u32::from(c),
                    excerpt(&text.replace(c, "?"))
                )));
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Whether `id` can be an XML id as it is.
fn is_ncname(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
}

/// Writes into a string, which does not fail.
macro_rules! line {
    ($out:expr, $($part:tt)*) => {{ let _ = writeln!($out, $($part)*); }};
}

/// The names of the attributes that the conditions are about.
fn keys(statutes: &[Statute]) -> HashSet<String> {
    let mut keys = HashSet::new();
    for statute in statutes {
        let exceptions = statute.exceptions.iter().map(|e| &e.condition);
        for leaf in statute
            .preconditions
            .iter()
            .chain(exceptions)
            .flat_map(loss::leaves)
        {
            match leaf {
                Condition::AttributeEquals { key, .. } | Condition::HasAttribute { key } => {
                    keys.insert(key.clone());
                }
                Condition::SetMembership { attribute, .. }
                | Condition::Pattern { attribute, .. } => {
                    keys.insert(attribute.clone());
                }
                Condition::Threshold { attributes, .. } => {
                    keys.extend(attributes.iter().map(|(key, _)| key.clone()));
                }
                _ => {}
            }
        }
    }
    keys
}

pub(super) fn write(statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
    let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Dmn);
    let mut prefix = "condition".to_string();
    let keys = keys(statutes);
    while keys.iter().any(|key| key.starts_with(&prefix)) {
        prefix.push('_');
    }
    let mut names = Names {
        prefix,
        ..Names::default()
    };
    let mut used: HashSet<String> = HashSet::new();
    let mut decisions = String::new();
    for (n, statute) in statutes.iter().enumerate() {
        let n = n + 1;
        // The ids of the parts of the document begin with an underscore.
        let own = is_ncname(&statute.id) && !statute.id.starts_with('_');
        let id = if own && used.insert(statute.id.clone()) {
            statute.id.clone()
        } else {
            format!("_statute_{n}")
        };
        decision(statute, n, &id, &mut names, &mut decisions, &mut report)?;
    }

    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    line!(
        out,
        "<definitions xmlns=\"{MODEL}\" xmlns:legalis=\"{EXTENSION}\" id=\"_definitions\" \
         name=\"Statutes\" namespace=\"{EXTENSION}\">"
    );
    for (name, type_ref) in &names.inputs {
        let (id, name) = (input_id(&names, name), escape(name)?);
        line!(out, "  <inputData id=\"{id}\" name=\"{name}\">");
        line!(
            out,
            "    <variable name=\"{name}\" typeRef=\"{type_ref}\"/>"
        );
        line!(out, "  </inputData>");
    }
    for (name, text, _) in &names.described {
        let (id, name, text) = (input_id(&names, name), escape(name)?, escape(text)?);
        line!(out, "  <inputData id=\"{id}\" name=\"{name}\">");
        line!(out, "    <description>{text}</description>");
        line!(
            out,
            "    <extensionElements><legalis:described/></extensionElements>"
        );
        line!(out, "    <variable name=\"{name}\" typeRef=\"boolean\"/>");
        line!(out, "  </inputData>");
    }
    out.push_str(&decisions);
    out.push_str("</definitions>\n");
    report.statutes_converted = statutes.len();
    Ok((out, report))
}

fn input_id(names: &Names, name: &str) -> String {
    if let Some(n) = names.described.iter().position(|(known, ..)| known == name) {
        return format!("_described_{}", n + 1);
    }
    let n = names.inputs.iter().position(|(known, _)| known == name);
    format!("_input_{}", n.map_or(0, |n| n + 1))
}

fn decision(
    statute: &Statute,
    n: usize,
    id: &str,
    names: &mut Names,
    out: &mut String,
    report: &mut ConversionReport,
) -> InteropResult<()> {
    let exceptions = statute.exceptions.iter().map(|e| &e.condition);
    for condition in statute.preconditions.iter().chain(exceptions) {
        condition
            .check_nesting()
            .map_err(|e| InteropError::ConversionError(format!("statute '{}': {e}", statute.id)))?;
    }
    // The inputs of this decision are those that are new in a copy.
    let mut own = Names {
        prefix: names.prefix.clone(),
        count: names.count,
        ..Names::default()
    };
    let mut columns: Vec<(Column, String)> = Vec::new();
    for condition in &statute.preconditions {
        columns.push((own.column(condition), String::new()));
    }
    for exception in &statute.exceptions {
        let text = own.expression(&exception.condition, super::feel::Level::Or);
        let column = Column {
            expression: format!("not({text})"),
            type_ref: "boolean",
            test: "true".to_string(),
        };
        let mark = format!(
            "<extensionElements><legalis:exception id=\"{}\" description=\"{}\"/>\
             </extensionElements>",
            escape(&exception.id)?,
            escape(&exception.description)?
        );
        columns.push((column, mark));
    }
    for (_, text, whole) in &own.described {
        if !whole {
            report.add_unsupported(format!(
                "a condition of statute '{}' is written as text: {}",
                statute.id,
                excerpt(text)
            ));
        }
    }
    for (name, type_ref) in &own.inputs {
        match names.inputs.iter_mut().find(|(known, _)| known == name) {
            Some((_, known)) if known != type_ref => *known = "Any",
            Some(_) => {}
            None => names.inputs.push((name.clone(), type_ref)),
        }
    }
    names.described.extend(own.described.iter().cloned());
    names.count = own.count;

    line!(
        out,
        "  <decision id=\"{id}\" name=\"{}\">",
        escape(&statute.title)?
    );
    extension(statute, out, report)?;
    line!(out, "    <variable name=\"{}\"/>", escape(&statute.title)?);
    let inputs = own.inputs.iter().map(|(name, _)| name);
    for (k, name) in inputs
        .chain(own.described.iter().map(|(name, ..)| name))
        .enumerate()
    {
        line!(
            out,
            "    <informationRequirement id=\"_d{n}_requirement_{}\"><requiredInput \
             href=\"#{}\"/></informationRequirement>",
            k + 1,
            input_id(names, name)
        );
    }
    line!(
        out,
        "    <decisionTable id=\"_d{n}_table\" hitPolicy=\"UNIQUE\">"
    );
    for (k, (column, mark)) in columns.iter().enumerate() {
        line!(out, "      <input id=\"_d{n}_input_{}\">{mark}", k + 1);
        line!(
            out,
            "        <inputExpression typeRef=\"{}\"><text>{}</text></inputExpression>",
            column.type_ref,
            escape(&column.expression)?
        );
        line!(out, "      </input>");
    }
    let effect = &statute.effect;
    let mut parameters: Vec<(&String, &String)> = effect.parameters.iter().collect();
    parameters.sort();
    let kind = effect_name(&effect.effect_type).to_string();
    let fixed = [("effect type", &kind), ("effect", &effect.description)];
    let outputs: Vec<(&str, &String)> = fixed
        .into_iter()
        .chain(
            parameters
                .into_iter()
                .map(|(name, value)| (name.as_str(), value)),
        )
        .collect();
    for (k, (name, _)) in outputs.iter().enumerate() {
        line!(
            out,
            "      <output id=\"_d{n}_output_{}\" name=\"{}\" typeRef=\"string\"/>",
            k + 1,
            escape(name)?
        );
    }
    line!(out, "      <rule id=\"_d{n}_rule\">");
    for (column, _) in &columns {
        line!(
            out,
            "        <inputEntry><text>{}</text></inputEntry>",
            escape(&column.test)?
        );
    }
    for (_, value) in &outputs {
        line!(
            out,
            "        <outputEntry><text>{}</text></outputEntry>",
            escape(&string(value))?
        );
    }
    line!(out, "      </rule>");
    line!(out, "    </decisionTable>");
    line!(out, "  </decision>");
    Ok(())
}

pub(super) const EFFECTS: [(legalis_core::EffectType, &str); 7] = {
    use legalis_core::EffectType as E;
    [
        (E::Grant, "Grant"),
        (E::Revoke, "Revoke"),
        (E::Obligation, "Obligation"),
        (E::Prohibition, "Prohibition"),
        (E::MonetaryTransfer, "MonetaryTransfer"),
        (E::StatusChange, "StatusChange"),
        (E::Custom, "Custom"),
    ]
};

fn effect_name(effect: &legalis_core::EffectType) -> &'static str {
    let found = EFFECTS.iter().find(|(known, _)| known == effect);
    found.map_or("Custom", |(_, name)| name)
}

/// What only this crate reads back.
fn extension(
    statute: &Statute,
    out: &mut String,
    report: &mut ConversionReport,
) -> InteropResult<()> {
    let mut attributes = format!(
        "id=\"{}\" version=\"{}\"",
        escape(&statute.id)?,
        statute.version
    );
    let validity = &statute.temporal_validity;
    let dates = [
        ("effective", validity.effective_date.map(|d| d.to_string())),
        ("expiry", validity.expiry_date.map(|d| d.to_string())),
        ("enacted", validity.enacted_at.map(|d| d.to_rfc3339())),
        ("amended", validity.amended_at.map(|d| d.to_rfc3339())),
        ("jurisdiction", statute.jurisdiction.clone()),
        ("discretion", statute.discretion_logic.clone()),
    ];
    for (name, value) in dates {
        if let Some(value) = value {
            attributes.push_str(&format!(" {name}=\"{}\"", escape(&value)?));
        }
    }
    line!(out, "    <extensionElements>");
    line!(out, "      <legalis:statute {attributes}>");
    for (name, values) in [
        ("derivesFrom", &statute.derives_from),
        ("appliesTo", &statute.applies_to),
    ] {
        for value in values {
            line!(
                out,
                "        <legalis:{name} value=\"{}\"/>",
                escape(value)?
            );
        }
    }
    line!(out, "      </legalis:statute>");
    line!(out, "    </extensionElements>");
    let hidden = [
        (
            "the validity dates",
            validity.effective_date.is_some() || validity.expiry_date.is_some(),
        ),
        ("the discretion", statute.discretion_logic.is_some()),
    ];
    for (what, exists) in hidden {
        if exists {
            report.add_unsupported(format!(
                "{what} of statute '{}': only in an extension element, which other tools ignore",
                statute.id
            ));
        }
    }
    Ok(())
}
