//! A lexical check in front of the recursive parser and evaluator.
//!
//! Neither has a limit of its own, and the depth of the algebra grows with
//! every bracket and every operator. Strings, comments and IRI references
//! are skipped as the grammar defines them, so their text does not count.

use super::QueryError;

/// Brackets open at the same time.
pub(super) const MAX_NESTING: usize = 32;
/// Opening brackets and operators in one query.
pub(super) const MAX_COMPLEXITY: usize = 384;

pub(super) fn check(text: &str, max_length: usize) -> Result<(), QueryError> {
    if text.len() > max_length {
        return Err(QueryError::Limit(format!(
            "the query is longer than {max_length} bytes"
        )));
    }
    let mut depth = 0usize;
    let mut complexity = 0usize;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let length = match c {
            '#' => rest.find(['\n', '\r']).unwrap_or(rest.len()),
            '"' | '\'' => string(rest, c),
            '<' => {
                let iri = iri(rest);
                complexity += usize::from(iri.is_none());
                iri.unwrap_or(1)
            }
            '\\' => 1 + rest.chars().nth(1).map_or(0, char::len_utf8),
            '(' | '[' | '{' => {
                depth += 1;
                complexity += 1;
                1
            }
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                1
            }
            '!' | '^' | '|' | '&' | '/' | '*' | '+' | '-' | '=' | '>' => {
                complexity += 1;
                1
            }
            // A name: a hyphen inside of it is no operator.
            c if c.is_alphanumeric() || c == '_' || c == '?' || c == '$' => {
                let end = rest
                    .char_indices()
                    .skip(1)
                    .find(|(_, c)| !(c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.')))
                    .map_or(rest.len(), |(i, _)| i);
                // `1-1` and `?a-1` are read as one name above.
                let is_plain = c.is_alphabetic() || c == '_';
                if !is_plain {
                    complexity += rest[..end].matches('-').count();
                }
                end
            }
            c => c.len_utf8(),
        };
        rest = &rest[length..];
        if depth > MAX_NESTING {
            return Err(QueryError::Limit(format!(
                "more than {MAX_NESTING} brackets inside each other"
            )));
        }
        if complexity > MAX_COMPLEXITY {
            return Err(QueryError::Limit(format!(
                "more than {MAX_COMPLEXITY} brackets and operators"
            )));
        }
    }
    Ok(())
}

/// The length of the string literal at the start of `text`.
fn string(text: &str, quote: char) -> usize {
    let long: String = std::iter::repeat_n(quote, 3).collect();
    let (start, end) = if text.starts_with(&long) {
        (3, long.as_str())
    } else {
        (1, &long[..1])
    };
    let mut at = start;
    while let Some(rest) = text.get(at..) {
        if rest.is_empty() {
            break;
        }
        if rest.starts_with(end) {
            return at + end.len();
        }
        let c = rest.chars().next().unwrap_or('\0');
        at += c.len_utf8();
        if c == '\\' {
            at += rest.chars().nth(1).map_or(0, char::len_utf8);
        }
    }
    text.len()
}

/// The length of the IRI reference at the start of `text`, if one is there.
fn iri(text: &str) -> Option<usize> {
    let body = text.get(1..)?;
    let end = body.find(|c: char| {
        c <= ' ' || matches!(c, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\')
    })?;
    body[end..].starts_with('>').then_some(end + 2)
}
