//! Case-insensitive, boundary-aware search for registered names.

/// A match of a name in a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NameMatch {
    /// Byte offset of the first matched character.
    pub(crate) start: usize,
    /// Byte offset after the last matched character.
    pub(crate) end: usize,
    /// Whether the text had exactly the case of the name.
    pub(crate) exact_case: bool,
}

fn fold_eq(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// Finds every non-overlapping occurrence of `name` in `text`, ignoring
/// case. An occurrence must not be glued to ASCII letters or digits on a
/// side where the name itself begins (or ends) with one, so that "Act"
/// is not found in "Actor". Names in scripts without spaces (Japanese)
/// match anywhere.
pub(crate) fn find_name(text: &str, name: &str) -> Vec<NameMatch> {
    let needle: Vec<char> = name.chars().collect();
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    let needs_left_boundary = needle.first().is_some_and(|c| c.is_ascii_alphanumeric());
    let needs_right_boundary = needle.last().is_some_and(|c| c.is_ascii_alphanumeric());
    let mut previous: Option<char> = None;
    let mut skip_until = 0usize;
    for (pos, c) in text.char_indices() {
        let before = previous;
        previous = Some(c);
        if pos < skip_until {
            continue;
        }
        if !fold_eq(c, needle[0]) {
            continue;
        }
        if needs_left_boundary && before.is_some_and(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let mut idx = pos;
        let mut matched = true;
        let mut exact = true;
        for expected in &needle {
            let Some(found) = text[idx..].chars().next() else {
                matched = false;
                break;
            };
            if !fold_eq(found, *expected) {
                matched = false;
                break;
            }
            exact &= found == *expected;
            idx += found.len_utf8();
        }
        if !matched {
            continue;
        }
        if needs_right_boundary
            && text[idx..]
                .chars()
                .next()
                .is_some_and(|a| a.is_ascii_alphanumeric())
        {
            continue;
        }
        out.push(NameMatch {
            start: pos,
            end: idx,
            exact_case: exact,
        });
        skip_until = idx;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_whole_words_only() {
        let hits = find_name("The Act and the act, but not Actor or react", "act");
        let spans: Vec<(usize, usize, bool)> = hits
            .iter()
            .map(|h| (h.start, h.end, h.exact_case))
            .collect();
        assert_eq!(spans, vec![(4, 7, false), (16, 19, true)]);
    }

    #[test]
    fn cjk_names_match_anywhere_with_byte_offsets() {
        let hits = find_name("刑法と民法第709条", "民法");
        assert_eq!(hits.len(), 1);
        assert_eq!(&"刑法と民法第709条"[hits[0].start..hits[0].end], "民法");
    }

    #[test]
    fn no_overlapping_matches() {
        assert_eq!(find_name("aaaa", "aa").len(), 0); // boundaries inside a word
        assert_eq!(find_name("ほほほ", "ほほ").len(), 1);
    }
}
