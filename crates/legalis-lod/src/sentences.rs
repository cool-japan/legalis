//! Splitting legal text into sentences, for the pattern-based extractors.

/// Words after which a full stop does not end a sentence.
const ABBREVIATIONS: &[&str] = &[
    "art", "arts", "sec", "secs", "ss", "no", "nos", "para", "paras", "ch", "cl", "reg", "regs",
    "sch", "pt", "cf", "s", "v", "vs", "co", "ltd", "inc", "corp", "dr", "mr", "mrs", "ms", "prof",
    "st", "jr", "approx", "resp",
];

/// The sentences of a text, without their final punctuation, trimmed.
///
/// A sentence ends at `.`, `!`, `?` or `;` before white space or the end of
/// the text, at `。`, and at an empty line. A full stop inside a number or a
/// word (`1.2`, `e.g.`) or after a known abbreviation (`Art. 5`) does not end
/// one.
pub(crate) fn sentences(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        let ends = match c {
            '。' => true,
            '!' | '?' | ';' => next.is_none_or(char::is_whitespace),
            '.' => next.is_none_or(char::is_whitespace) && !is_abbreviation(&text[start..at]),
            '\n' => next == Some('\n'),
            _ => false,
        };
        if ends {
            found.push(text[start..at].trim());
            start = at + c.len_utf8();
        }
    }
    found.push(text[start..].trim());
    found.retain(|sentence| !sentence.is_empty());
    found
}

/// Whether the last word of a text is one that is written with a full stop.
fn is_abbreviation(before: &str) -> bool {
    let word = before
        .rsplit(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '"'))
        .next()
        .unwrap_or_default()
        .to_lowercase();
    // "e.g", "i.e", "U.S": a full stop inside of the word.
    let dotted = word.contains('.') && word.split('.').all(|part| part.chars().count() == 1);
    dotted || ABBREVIATIONS.contains(&word.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviations_and_numbers_do_not_end_a_sentence() {
        let text = "See Art. 5 and s. 1.2 of the U.S. Code, e.g. here. Then stop; go!\n\nNext";
        assert_eq!(
            sentences(text),
            [
                "See Art. 5 and s. 1.2 of the U.S. Code, e.g. here",
                "Then stop",
                "go",
                "Next"
            ]
        );
        assert_eq!(sentences("第一条。第二条。"), ["第一条", "第二条"]);
        assert!(sentences("  ").is_empty());
    }
}
