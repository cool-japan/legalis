//! Finding definitions of terms and their uses.

use crate::sentences::split_sentences;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// `"Term" means ...` and the other verbs.
static ENGLISH: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r#"["“]([^"“”]{1,100})["”]\s*,?\s*(?:means|shall mean|is defined as|shall be defined as|refers to)\s+"#,
    )
});
/// `「用語」とは、...をいう`.
static JAPANESE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"「([^「」]{1,100})」とは[、,]?\s*"));

/// The terms that the texts define, with their definitions. A term defined
/// more than once has the definitions joined by `"; "`. A definition ends at
/// the end of its sentence or where the next one begins.
pub(super) fn definitions<'a>(
    texts: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for text in texts {
        for sentence in split_sentences(text) {
            for pattern in [&ENGLISH, &JAPANESE] {
                let Ok(regex) = pattern.as_ref() else {
                    continue;
                };
                let heads: Vec<_> = regex.captures_iter(sentence).collect();
                for (i, head) in heads.iter().enumerate() {
                    let (Some(whole), Some(term)) = (head.get(0), head.get(1)) else {
                        continue;
                    };
                    let end = heads
                        .get(i + 1)
                        .and_then(|next| next.get(0))
                        .map_or(sentence.len(), |m| m.start());
                    let definition = tidy(&sentence[whole.end()..end]);
                    if !definition.is_empty() {
                        let known = found.entry(term.as_str().trim().to_string()).or_default();
                        if !known.contains(&definition) {
                            known.push(definition);
                        }
                    }
                }
            }
        }
    }
    found
        .into_iter()
        .map(|(term, definitions)| (term, definitions.join("; ")))
        .collect()
}

fn tidy(definition: &str) -> String {
    let mut text = definition.trim();
    loop {
        let trimmed = text
            .trim_end_matches(['.', ';', ',', '。', '、', ' '])
            .trim_end_matches(" and")
            .trim_end_matches("をいう")
            .trim_end_matches("という");
        if trimmed == text {
            return text.to_string();
        }
        text = trimmed;
    }
}

/// Whether the text uses the term, leaving out the places where it is being
/// defined. Words are compared apart from capitals; a term in a script
/// without spaces between words is found as a part of the text.
pub(super) fn uses(text: &str, term: &str) -> bool {
    let mut haystack = text.to_lowercase();
    for pattern in [&ENGLISH, &JAPANESE] {
        let Ok(regex) = pattern.as_ref() else {
            continue;
        };
        haystack = regex
            .replace_all(&haystack, |head: &regex::Captures<'_>| {
                // Only the defined term is blanked, the rest of the sentence
                // still counts.
                let quoted = head.get(1).map_or("", |m| m.as_str());
                if quoted == term.to_lowercase() {
                    " ".to_string()
                } else {
                    head[0].to_string()
                }
            })
            .into_owned();
    }
    let needle = term.to_lowercase();
    if needle.is_empty() {
        return false;
    }
    let boundary = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() && c.is_ascii());
    let ascii_edges = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    haystack.match_indices(&needle).any(|(at, found)| {
        let before = haystack[..at].chars().next_back();
        let after = haystack[at + found.len()..].chars().next();
        (!ascii_edges(found.chars().next()) || boundary(before))
            && (!ascii_edges(found.chars().next_back()) || boundary(after))
    })
}
