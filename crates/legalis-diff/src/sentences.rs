//! Cutting a text into sentences.

/// Words whose final period does not end a sentence.
const ABBREVIATIONS: &[&str] = &[
    "art", "no", "sec", "ss", "para", "pub", "v", "vs", "cf", "e.g", "i.e", "etc", "st", "mr",
    "mrs", "dr", "u.s", "u.s.c", "c.f.r", "u.k", "ch", "cl", "reg", "amend", "stat",
];

/// The sentences of a text, in order, trimmed and without empty ones. A
/// sentence ends at `.`, `!` or `?` followed by white space or the end of the
/// text (not after a known abbreviation or a single letter, and not before a
/// lower-case letter), at `。`, `！` or `？`, and at a blank line.
pub(crate) fn split_sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let end = at + c.len_utf8();
        let boundary = match c {
            '。' | '！' | '？' => true,
            '\n' => chars.peek().is_some_and(|(_, next)| *next == '\n'),
            '.' | '!' | '?' => {
                let rest = &text[end..];
                let next = rest.trim_start().chars().next();
                (rest.is_empty() || rest.starts_with(char::is_whitespace))
                    && !(c == '.'
                        && (abbreviation_before(&text[start..at])
                            || next.is_some_and(char::is_lowercase)))
            }
            _ => false,
        };
        if boundary {
            push(&mut sentences, &text[start..end]);
            start = end;
        }
    }
    push(&mut sentences, &text[start..]);
    sentences
}

fn push<'a>(sentences: &mut Vec<&'a str>, piece: &'a str) {
    let piece = piece.trim();
    if !piece.is_empty() {
        sentences.push(piece);
    }
}

fn abbreviation_before(before: &str) -> bool {
    let word = before
        .rsplit(|c: char| c.is_whitespace() || c == '(' || c == '"')
        .next()
        .unwrap_or("");
    let single_letter = word.chars().count() == 1 && word.chars().all(char::is_alphabetic);
    let lower = word.to_lowercase();
    single_letter || ABBREVIATIONS.contains(&lower.as_str())
}

#[cfg(test)]
mod tests {
    use super::split_sentences;

    #[test]
    fn abbreviations_and_cjk_are_handled() {
        assert_eq!(
            split_sentences("See 26 U.S.C. § 501. It applies.\n\nNo. 5 is in Art. 3"),
            ["See 26 U.S.C. § 501.", "It applies.", "No. 5 is in Art. 3"]
        );
        assert_eq!(
            split_sentences("成人とする。税を払う。"),
            ["成人とする。", "税を払う。"]
        );
        assert!(split_sentences("  ").is_empty());
    }
}
