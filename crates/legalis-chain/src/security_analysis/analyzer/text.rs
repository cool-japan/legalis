//! Words of the languages other than Solidity.

use crate::functions::ChainResult;
use crate::solidity::MAX_SOURCE_BYTES;
use crate::types_19::ChainError;

#[derive(Debug, Clone, Copy)]
pub(super) struct Word<'a> {
    /// A name, a number, a symbol, or a string with its quotes.
    pub(super) text: &'a str,
    /// Line, counted from 1.
    pub(super) line: usize,
    /// Characters before it on its line.
    pub(super) column: usize,
}

/// How a language writes comments, strings and names.
#[derive(Debug, Clone, Copy)]
pub(super) struct Style {
    comment: &'static str,
    block: Option<(&'static str, &'static str)>,
    /// `'` begins a string, not a lifetime or a character.
    single_quotes: bool,
    /// `"""` begins a string.
    triple: bool,
    /// Characters of names besides letters, digits and `_`.
    also: &'static str,
}

pub(super) const RUST: Style = Style {
    comment: "//",
    block: Some(("/*", "*/")),
    single_quotes: false,
    triple: false,
    also: "",
};
pub(super) const CAIRO: Style = Style {
    single_quotes: true,
    ..RUST
};
pub(super) const VYPER: Style = Style {
    comment: "#",
    block: None,
    single_quotes: true,
    triple: true,
    also: "",
};
pub(super) const FUNC: Style = Style {
    comment: ";;",
    block: Some(("{-", "-}")),
    single_quotes: false,
    triple: false,
    also: "?:'",
};
pub(super) const CLARITY: Style = Style {
    comment: ";;",
    block: None,
    single_quotes: false,
    triple: false,
    also: "-?!",
};

const SYMBOLS: [&str; 24] = [
    "<==", "==>", "<--", "-->", "===", "==", "!=", "<=", ">=", "=>", "->", "::", "&&", "||", "+=",
    "-=", "*=", "/=", "%=", "|=", "&=", "^=", "**", ":=",
];

pub(super) fn error(line: usize, what: &str) -> ChainError {
    ChainError::GenerationError(format!("security analysis, line {line}: {what}"))
}

/// Length of the string at the start of `rest`, which begins with a quote.
fn string_length(rest: &str, style: Style) -> Option<usize> {
    let quote = rest.chars().next()?;
    let long = [r#"""""#, "'''"].into_iter().find(|q| rest.starts_with(q));
    if style.triple
        && let Some(quotes) = long
    {
        return rest[3..].find(quotes).map(|end| end + 6);
    }
    let mut escaped = false;
    for (at, c) in rest.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            c if c == quote => return Some(at + 1),
            _ => {}
        }
    }
    None
}

/// Length of `'a'`, `'\n'` or of the lifetime `'a`.
fn tick_length(rest: &str) -> usize {
    let mut chars = rest.char_indices().skip(1);
    let (first, second) = (chars.next(), chars.next());
    match (first, second) {
        (Some((_, '\\')), _) => rest[1..]
            .char_indices()
            .skip(2)
            .find(|(_, c)| *c == '\'')
            .map_or(1, |(at, _)| at + 2),
        (Some(_), Some((at, '\''))) => at + 1,
        _ => 1,
    }
}

/// Length of `r"..."` or `r#"..."#`, `None` for something else.
fn raw_length(rest: &str) -> Option<usize> {
    let after = rest.strip_prefix("br").or_else(|| rest.strip_prefix('r'))?;
    let marks = after.chars().take_while(|c| *c == '#').count();
    let text = after[marks..].strip_prefix('"')?;
    let end = format!("\"{}", "#".repeat(marks));
    let begin = rest.len() - text.len();
    text.find(&end).map(|at| begin + at + end.len())
}

/// The words of a source, without its comments.
pub(super) fn words(source: &str, style: Style) -> ChainResult<Vec<Word<'_>>> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(error(1, "the source is too long"));
    }
    let named = |c: char| c.is_alphanumeric() || c == '_' || style.also.contains(c);
    let mut out = Vec::new();
    let (mut at, mut line, mut begin) = (0, 1, 0);
    while let Some(c) = source[at..].chars().next() {
        let rest = &source[at..];
        let mut keep = true;
        let length = if rest.starts_with(style.comment) {
            keep = false;
            rest.find('\n').unwrap_or(rest.len())
        } else if let Some((open, close)) = style.block.filter(|(open, _)| rest.starts_with(open)) {
            keep = false;
            rest[open.len()..]
                .find(close)
                .map(|end| end + open.len() + close.len())
                .ok_or_else(|| error(line, "a comment without its end"))?
        } else if c.is_whitespace() {
            keep = false;
            c.len_utf8()
        } else if c == '"' || (c == '\'' && style.single_quotes) {
            string_length(rest, style).ok_or_else(|| error(line, "a string without its end"))?
        } else if c == '\'' && !style.also.contains(c) {
            tick_length(rest)
        } else if let Some(length) = raw_length(rest) {
            length
        } else if named(c) {
            rest.find(|c: char| !named(c)).unwrap_or(rest.len())
        } else if let Some(symbol) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) {
            symbol.len()
        } else {
            c.len_utf8()
        };
        let text = &rest[..length];
        if keep {
            out.push(Word {
                text,
                line,
                column: at - begin,
            });
        }
        if let Some(last) = text.rfind('\n') {
            line += text.matches('\n').count();
            begin = at + last + 1;
        }
        at += length;
    }
    Ok(out)
}

pub(super) fn text_at<'a>(words: &[Word<'a>], at: usize) -> &'a str {
    words.get(at).map_or("", |w| w.text)
}

/// The position after the bracket that closes the one at `open`, or the end.
pub(super) fn after_group(words: &[Word<'_>], open: usize) -> usize {
    let mut depth = 0_usize;
    for (at, word) in words.iter().enumerate().skip(open) {
        match word.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
    }
    words.len()
}

/// What is between the bracket at `open` and the one that closes it.
pub(super) fn inside<'w, 'a>(words: &'w [Word<'a>], open: usize) -> &'w [Word<'a>] {
    let end = after_group(words, open);
    words
        .get(open + 1..end.saturating_sub(1).max(open + 1))
        .unwrap_or_default()
}

/// Parts between the commas that are in no bracket.
pub(super) fn parts<'w, 'a>(words: &'w [Word<'a>]) -> Vec<&'w [Word<'a>]> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0_usize, 0);
    for (at, word) in words.iter().enumerate() {
        match word.text {
            "(" | "[" | "{" | "<" => depth += 1,
            ")" | "]" | "}" | ">" => depth = depth.saturating_sub(1),
            "," if depth == 0 => {
                out.push(&words[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(&words[start.min(words.len())..]);
    out.retain(|part| !part.is_empty());
    out
}

/// Whether the words have this sequence, written with spaces.
pub(super) fn has(words: &[Word<'_>], sequence: &str) -> bool {
    let wanted: Vec<&str> = sequence.split(' ').collect();
    words
        .windows(wanted.len())
        .any(|w| w.iter().zip(&wanted).all(|(word, text)| word.text == *text))
}

/// The names that are called.
pub(super) fn called<'w, 'a>(words: &'w [Word<'a>]) -> impl Iterator<Item = &'a str> + use<'w, 'a> {
    words.windows(2).enumerate().filter_map(move |(at, w)| {
        let name = w[0].text;
        let is_name = name.starts_with(|c: char| c.is_alphabetic() || c == '_');
        let declared = at > 0 && matches!(words[at - 1].text, "fn" | "fun" | "def" | "function");
        (is_name && w[1].text == "(" && !declared).then_some(name)
    })
}
