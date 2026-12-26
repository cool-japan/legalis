//! Rule-based segmentation of legal text.

use crate::{ConversionReport, LegalFormat, prose};
use legalis_core::{Effect, Statute};

/// The headings, from the widest; a heading ends the ones after it.
const LEVELS: [(&str, &str); 6] = [
    ("Part", "part"),
    ("Chapter", "chapter"),
    ("Section", "section"),
    ("Article", "article"),
    ("§", "section"),
    ("Art.", "article"),
];

const MODAL_WORDS: [&str; 10] = [
    "shall",
    "must",
    "may",
    "cannot",
    "required",
    "prohibited",
    "forbidden",
    "entitled",
    "permitted",
    "obliged",
];

#[derive(Default)]
struct Place {
    levels: Vec<(&'static str, String)>,
    paragraph: Option<String>,
    point: Option<String>,
}

/// `Article 12: text` as its level, number and the text after it.
fn heading(line: &str) -> Option<(&'static str, String, &str)> {
    for (word, level) in LEVELS {
        let Some(rest) = line.strip_prefix(word) else {
            continue;
        };
        let rest = rest.trim_start();
        let end = rest
            .find(|c: char| !c.is_alphanumeric())
            .unwrap_or(rest.len());
        let number = rest.get(..end)?;
        let roman = !number.is_empty() && number.chars().all(|c| "IVXLC".contains(c));
        if !number.starts_with(|c: char| c.is_ascii_digit()) && !roman {
            continue;
        }
        let after = rest.get(end..).unwrap_or_default();
        // `Section 5 applies to ...` cites, it does not head.
        let after = after.trim_start();
        let separated = after.strip_prefix([':', '.', '-', '—', '–']);
        match separated {
            Some(text) => return Some((level, number.to_string(), text.trim_start())),
            None if after.is_empty() => return Some((level, number.to_string(), "")),
            None => {}
        }
    }
    None
}

/// `(1) text` or `1. text` as a paragraph, `(a) text` as a point.
fn marker(line: &str) -> Option<(bool, String, &str)> {
    if let Some(rest) = line.strip_prefix('(') {
        let (number, text) = rest.split_once(')')?;
        let digits = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit());
        let letter = !number.is_empty()
            && number.len() <= 3
            && number.chars().all(|c| c.is_ascii_lowercase());
        return (digits || letter).then(|| (letter, number.to_string(), text.trim_start()));
    }
    let (number, text) = line.split_once(". ")?;
    (!number.is_empty() && number.len() <= 3 && number.chars().all(|c| c.is_ascii_digit()))
        .then(|| (false, number.to_string(), text.trim_start()))
}

pub(crate) fn infer(text: &str) -> Vec<Statute> {
    let mut place = Place::default();
    let mut block = String::new();
    let mut statutes = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            finish(&mut block, &place, &mut statutes);
            continue;
        }
        if let Some((level, number, rest)) = heading(line) {
            finish(&mut block, &place, &mut statutes);
            let width = |name: &str| LEVELS.iter().position(|(_, l)| *l == name);
            place.levels.retain(|(name, _)| width(name) < width(level));
            place.levels.push((level, number));
            (place.paragraph, place.point) = (None, None);
            block.push_str(rest);
        } else if let Some((letter, number, rest)) = marker(line) {
            // A point belongs to the sentence that introduces it only when
            // that sentence is complete on its own.
            finish(&mut block, &place, &mut statutes);
            if letter {
                place.point = Some(number);
            } else {
                (place.paragraph, place.point) = (Some(number), None);
            }
            block.push_str(rest);
        } else {
            if !block.is_empty() {
                block.push(' ');
            }
            block.push_str(line);
        }
    }
    finish(&mut block, &place, &mut statutes);
    statutes
}

fn finish(block: &mut String, place: &Place, statutes: &mut Vec<Statute>) {
    let text = std::mem::take(block);
    let text = text.trim();
    let lower = text.to_lowercase();
    let modal = lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| MODAL_WORDS.contains(&w));
    if !modal {
        return;
    }
    let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Legalis);
    let effect_type = prose::modality(text, "provision", &mut report);
    let mut effect = Effect::new(effect_type, text);
    let mut name = Vec::new();
    for (level, number) in &place.levels {
        effect = effect.with_parameter(*level, number.as_str());
        name.push(format!("{level}-{number}"));
    }
    if let Some(number) = &place.paragraph {
        effect = effect.with_parameter("paragraph", number.as_str());
        name.push(format!("para-{number}"));
    }
    if let Some(letter) = &place.point {
        effect = effect.with_parameter("point", letter.as_str());
        name.push(format!("point-{letter}"));
    }
    let citations = citations(text);
    if !citations.is_empty() {
        effect = effect.with_parameter("citations", citations.join("; "));
    }
    let n = statutes.len() + 1;
    let mut id = if name.is_empty() {
        format!("inferred_{n}")
    } else {
        name.join("-")
    };
    if statutes.iter().any(|s| s.id == id) {
        id = format!("{id}-{n}");
    }
    let mut statute = Statute::new(id.clone(), id, effect);
    statute.preconditions = prose::conditions(text, &mut report);
    statutes.push(statute);
}

fn citations(text: &str) -> Vec<String> {
    let Ok(pattern) =
        regex_lite::Regex::new(r"(?:Articles?|Sections?|Art\.|§)\s*\d+[a-z]?(?:\(\w{1,3}\))*")
    else {
        return Vec::new();
    };
    pattern
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect()
}
