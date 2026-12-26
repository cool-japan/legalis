//! Tokens of a Solidity source. Comments are skipped, but documentation
//! comments are kept with the token that follows them.

use super::{MAX_SOURCE_BYTES, error};
use crate::functions::ChainResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Word,
    Number,
    /// A string literal with its quotes and its prefix (`hex`, `unicode`).
    Text,
    Symbol,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Token<'a> {
    pub(crate) kind: Kind,
    pub(crate) text: &'a str,
    /// Byte offset of the first character.
    pub(crate) start: usize,
    /// Line, counted from 1.
    pub(crate) line: usize,
    /// The documentation comments right before the token.
    pub(crate) doc: Option<&'a str>,
}

impl Token<'_> {
    pub(crate) fn end(&self) -> usize {
        self.start + self.text.len()
    }
}

const SYMBOLS: [&str; 28] = [
    ">>>=", "<<=", ">>=", ">>>", "=>", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "|=",
    "&=", "^=", "++", "--", "&&", "||", "**", "<<", ">>", "->", ":=", "::", "..",
];

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// Length of the string literal at the start of `text`, `None` without its end.
fn string_length(text: &str) -> Option<usize> {
    let quote = text.chars().next()?;
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            '\n' | '\r' => return None,
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            c if c == quote => return Some(at + 1),
            _ => {}
        }
    }
    None
}

fn number_length(text: &str) -> usize {
    let word = |from: usize| {
        text[from..]
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .map_or(text.len(), |end| from + end)
    };
    let digit = |at: usize| text[at..].starts_with(|c: char| c.is_ascii_digit());
    let mut end = word(0);
    if text.starts_with("0x") || text.starts_with("0X") {
        return end;
    }
    if text[end..].starts_with('.') && digit(end + 1) {
        end = word(end + 1);
    }
    if text[..end].ends_with(['e', 'E']) && text[end..].starts_with('-') && digit(end + 1) {
        end = word(end + 1);
    }
    end
}

/// The tokens of a source.
///
/// # Errors
///
/// An error for a source that is too long, an unterminated string or comment,
/// and characters that Solidity does not know.
pub(crate) fn tokens(source: &str) -> ChainResult<Vec<Token<'_>>> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(error(
            1,
            format!("longer than {MAX_SOURCE_BYTES} bytes, which is not read"),
        ));
    }
    let mut out = Vec::new();
    let mut at = 0;
    let mut line = 1;
    let mut doc: Option<(usize, usize)> = None;
    while let Some(c) = source[at..].chars().next() {
        let rest = &source[at..];
        let mut kind = None;
        let length = if c.is_whitespace() || c == '\u{feff}' {
            c.len_utf8()
        } else if rest.starts_with("//") {
            let length = rest.find('\n').unwrap_or(rest.len());
            if rest.starts_with("///") && !rest.starts_with("////") {
                doc = Some((doc.map_or(at, |(start, _)| start), at + length));
            }
            length
        } else if let Some(comment) = rest.strip_prefix("/*") {
            let length = comment
                .find("*/")
                .ok_or_else(|| error(line, "a comment without its end"))?
                + 4;
            if comment.starts_with('*') && length > 4 {
                doc = Some((doc.map_or(at, |(start, _)| start), at + length));
            }
            length
        } else if c == '"' || c == '\'' {
            kind = Some(Kind::Text);
            string_length(rest).ok_or_else(|| error(line, "a string without its end"))?
        } else if c.is_ascii_digit()
            || (c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit()))
        {
            kind = Some(Kind::Number);
            if c == '.' {
                1 + number_length(&rest[1..])
            } else {
                number_length(rest)
            }
        } else if is_word(c) {
            let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            if matches!(&rest[..end], "hex" | "unicode") && rest[end..].starts_with(['"', '\'']) {
                kind = Some(Kind::Text);
                end + string_length(&rest[end..])
                    .ok_or_else(|| error(line, "a string without its end"))?
            } else {
                kind = Some(Kind::Word);
                end
            }
        } else if c.is_ascii_punctuation() {
            kind = Some(Kind::Symbol);
            SYMBOLS
                .iter()
                .find(|symbol| rest.starts_with(**symbol))
                .map_or(1, |symbol| symbol.len())
        } else {
            return Err(error(line, format!("the character {c:?} outside a string")));
        };
        if let Some(kind) = kind {
            out.push(Token {
                kind,
                text: &rest[..length],
                start: at,
                line,
                doc: doc.take().map(|(start, end)| &source[start..end]),
            });
        }
        line += rest[..length].matches('\n').count();
        at += length;
    }
    Ok(out)
}
