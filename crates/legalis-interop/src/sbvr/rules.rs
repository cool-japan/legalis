//! SBVR Structured English rule statements.

use crate::condition_expr::{self, excerpt};
use crate::xml_tree;
use crate::xml_write;
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat, prose};
use legalis_core::{Condition, Effect, EffectType, Statute};

/// The modal openings, the longer before the shorter, with the effect they
/// state and, for a modality without an effect type, its name.
const MODALS: [(&str, EffectType, Option<&str>); 9] = [
    ("it is not permitted that", EffectType::Prohibition, None),
    (
        "it is not obligatory that",
        EffectType::Grant,
        Some("not obligatory"),
    ),
    ("it is obligatory that", EffectType::Obligation, None),
    ("it is prohibited that", EffectType::Prohibition, None),
    ("it is permitted that", EffectType::Grant, None),
    (
        "it is not necessary that",
        EffectType::Custom,
        Some("not necessary"),
    ),
    (
        "it is necessary that",
        EffectType::Custom,
        Some("necessary"),
    ),
    (
        "it is impossible that",
        EffectType::Custom,
        Some("impossible"),
    ),
    ("it is possible that", EffectType::Custom, Some("possible")),
];

/// A rule statement in a text.
struct Opening {
    /// Where the sentence begins.
    start: usize,
    /// Where its modal begins; before it stands `If ...,` or nothing.
    modal: usize,
    /// The place of the modal in [`MODALS`].
    kind: usize,
}

/// The rule statements of `text`. A modal opens one at the beginning of a
/// sentence, after a condition that ends with a comma or after a label that
/// ends with a colon; within a sentence, in quotation marks and in brackets
/// it is a part of the text.
fn openings(text: &str) -> Vec<Opening> {
    // ASCII lower case keeps every byte position.
    let lower = condition_expr::masked(text, true).to_ascii_lowercase();
    let mut found: Vec<Opening> = Vec::new();
    let mut start = 0;
    let mut taken = false;
    let bytes = lower.as_bytes();
    for (at, _) in lower.char_indices() {
        let ended = at.checked_sub(1).and_then(|b| bytes.get(b));
        let blank = bytes.get(at).is_some_and(u8::is_ascii_whitespace);
        if blank && ended.is_some_and(|b| matches!(b, b'.' | b';')) {
            (start, taken) = (at, false);
        }
        if taken || bytes.get(at) != Some(&b'i') {
            continue;
        }
        let rest = lower.get(at..).unwrap_or_default();
        let Some(kind) = MODALS.iter().position(|(m, ..)| rest.starts_with(m)) else {
            continue;
        };
        let before = lower.get(start..at).unwrap_or_default().trim();
        let before = before.strip_suffix("then").map_or(before, str::trim_end);
        let opens = !before.contains(char::is_alphanumeric) || before.ends_with([',', ':']);
        if opens {
            taken = true;
            found.push(Opening {
                start,
                modal: at,
                kind,
            });
        }
    }
    found
}

pub(super) fn has_rule(source: &str) -> bool {
    !openings(source).is_empty()
}

pub(super) fn read(source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
    let mut report = ConversionReport::new(LegalFormat::Sbvr, LegalFormat::Legalis);
    let mut texts = Vec::new();
    if source.trim_start().starts_with('<') {
        if !source.contains("sbvr") {
            return Err(InteropError::ParseError(
                "Not a valid SBVR document".to_string(),
            ));
        }
        let root = xml_tree::read(source)?;
        texts.extend(root.find_all(&["rule"]).iter().map(|r| r.text()));
    } else {
        // An empty line ends a rule statement.
        let text = source.replace("\r\n", "\n");
        texts.extend(text.split("\n\n").map(str::to_string));
    }
    let mut statutes = Vec::new();
    for text in &texts {
        let openings = openings(text);
        let before = openings.first().map_or(text.len(), |o| o.start);
        let skipped = text.get(..before).unwrap_or_default().trim();
        if !skipped.is_empty() && !skipped.starts_with("SBVR ") {
            report.add_unsupported(format!(
                "text that is no rule statement: {}",
                excerpt(skipped)
            ));
        }
        for (n, opening) in openings.iter().enumerate() {
            let end = openings.get(n + 1).map_or(text.len(), |next| next.start);
            let Some((phrase, effect_type, modality)) = MODALS.get(opening.kind) else {
                continue;
            };
            let lead = text
                .get(opening.start..opening.modal)
                .unwrap_or_default()
                .trim();
            let body = text
                .get(opening.modal + phrase.len()..end)
                .unwrap_or_default();
            let body = body.trim().trim_end_matches(['.', ';']).trim();
            if body.is_empty() {
                return Err(InteropError::ParseError(format!(
                    "the rule '{phrase}' states nothing"
                )));
            }
            let id = format!("sbvr_rule_{}", statutes.len() + 1);
            let mut statute = rule(id, body, effect_type.clone(), *modality, &mut report);
            let leading = leading_condition(lead, &mut report);
            statute.preconditions.splice(0..0, leading);
            statutes.push(statute);
        }
    }
    if statutes.is_empty() {
        return Err(InteropError::ParseError(
            "the document has no SBVR rule statement".to_string(),
        ));
    }
    report.statutes_converted = statutes.len();
    Ok((statutes, report))
}

/// The conditions that stand before the modal: `If ...,`, `When ..., then`.
/// Anything else that ends with a comma limits the rule as well.
fn leading_condition(lead: &str, report: &mut ConversionReport) -> Vec<Condition> {
    let lead = lead.trim_start_matches(|c: char| !c.is_alphanumeric());
    let clause = lead.strip_suffix("then").map_or(lead, str::trim_end);
    let Some(clause) = clause.strip_suffix(',') else {
        // A label: `Rule 1:`.
        if !lead.is_empty() {
            report.add_unsupported(format!("the label of a rule: {}", excerpt(lead)));
        }
        return Vec::new();
    };
    let word = clause.split_whitespace().next().unwrap_or_default();
    let rest = clause.get(word.len()..).unwrap_or_default().trim();
    match word.to_ascii_lowercase().as_str() {
        "if" | "when" | "whenever" | "where" | "provided" => clauses(rest, false, report),
        "unless" => clauses(rest, true, report),
        _ => {
            report.add_unsupported(format!("condition kept as text: {}", excerpt(clause)));
            vec![Condition::custom(clause)]
        }
    }
}

fn rule(
    id: String,
    body: &str,
    effect_type: EffectType,
    modality: Option<&str>,
    report: &mut ConversionReport,
) -> Statute {
    let lower = condition_expr::masked(body, true).to_ascii_lowercase();
    // What the exporter writes at the end; the words of the statement before
    // it are not looked at.
    let written = body.ends_with(']').then(|| lower.rfind(", if [")).flatten();
    let words = [
        ", only if ",
        " only if ",
        ", if ",
        " if ",
        ", unless ",
        " unless ",
    ];
    let cut = written.map(|at| (at, ", if ")).or_else(|| {
        words
            .iter()
            .filter_map(|word| lower.find(word).map(|at| (at, *word)))
            .min_by_key(|&(at, word)| (at, std::cmp::Reverse(word.len())))
    });
    let (statement, condition) = match cut {
        Some((at, word)) => {
            let statement = body.get(..at).unwrap_or(body).trim();
            let clause = body.get(at + word.len()..).unwrap_or_default().trim();
            (statement, clauses(clause, word.contains("unless"), report))
        }
        None => (body, Vec::new()),
    };
    // A statement in quotation marks is one that has such words itself.
    let plain = condition_expr::unquoted(statement);
    let statement = plain.as_deref().unwrap_or(statement);
    let title: String = statement.chars().take(50).collect();
    let mut effect = Effect::new(effect_type, statement);
    if let Some(modality) = modality {
        effect = effect.with_parameter("sbvr_modality", modality);
    }
    let mut statute = Statute::new(id, title, effect);
    statute.preconditions = condition;
    statute
}

/// The conditions of a clause. `[...]` holds an expression of this library.
fn clauses(clause: &str, unless: bool, report: &mut ConversionReport) -> Vec<Condition> {
    if clause == "[]" {
        return Vec::new();
    }
    let found = match clause.strip_prefix('[').and_then(|c| c.strip_suffix(']')) {
        Some(expression) => xml_write::preconditions(prose::expression(expression, report)),
        None => {
            let found = prose::conditions(&format!("if {clause}"), report);
            if found.is_empty() {
                report.add_unsupported(format!("condition kept as text: {}", excerpt(clause)));
                vec![Condition::custom(clause)]
            } else {
                found
            }
        }
    };
    if !unless {
        return found;
    }
    // `unless A and B`: the rule does not apply when both hold.
    let mut found = found.into_iter();
    let all = found
        .next()
        .map(|first| found.fold(first, |a, b| Condition::And(Box::new(a), Box::new(b))));
    all.map(|c| Condition::Not(Box::new(c)))
        .into_iter()
        .collect()
}

/// The statement of a statute.
pub(super) fn write(statute: &Statute) -> InteropResult<String> {
    let phrase = match statute.effect.effect_type {
        EffectType::Obligation => "It is obligatory that",
        EffectType::Prohibition => "It is prohibited that",
        EffectType::Grant => "It is permitted that",
        _ => "It is necessary that",
    };
    let text = if statute.effect.description.is_empty() {
        &statute.title
    } else {
        &statute.effect.description
    };
    // One paragraph is one statement. Words that open a rule or a condition,
    // or marks of the notation, are only text in quotation marks.
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let special = |c: char| matches!(c, '"' | '`' | '[' | ']');
    let text = if joined.contains(special)
        || joined.to_ascii_lowercase().contains("it is ")
        || joined.ends_with(['.', ';']) && joined.trim_end_matches(['.', ';']).is_empty()
    {
        condition_expr::quoted(text, '"')
    } else {
        joined.trim_end_matches(['.', ';']).to_string()
    };
    Ok(match xml_write::expression(statute)? {
        Some(condition) => format!("{phrase} {text}, if [{}].", condition),
        // Says that the words of the statement are no condition.
        None if [" if ", " unless "]
            .iter()
            .any(|w| text.to_ascii_lowercase().contains(w)) =>
        {
            format!("{phrase} {text}, if [].")
        }
        None => format!("{phrase} {text}."),
    })
}
