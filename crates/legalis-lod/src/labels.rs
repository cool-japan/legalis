//! Comparing the names of legal things.
//!
//! Names are compared by their character trigrams, but what numbers a thing
//! ("5", "5a", "IV", "B") has to be the same: "Article 5" and "Article 6"
//! differ by one character and are two articles.

use std::collections::BTreeSet;

/// The words of a name that number it, in lower case and in order.
fn numbers(name: &str) -> Vec<String> {
    let mut found: Vec<String> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .filter(|word| {
            word.chars().count() == 1
                || word
                    .chars()
                    .any(|c| c.is_numeric() || "一二三四五六七八九十百千".contains(c))
                || word.chars().all(|c| matches!(c, 'i' | 'v' | 'x'))
        })
        .collect();
    found.sort();
    found
}

/// Whether two names number their things alike.
pub(crate) fn same_numbers(a: &str, b: &str) -> bool {
    numbers(a) == numbers(b)
}

/// The similarity of two names: the Jaccard index of their character
/// trigrams (of the whole name where it is shorter), ignoring case and runs
/// of white space, and 0 when their numbers differ.
pub(crate) fn similarity(a: &str, b: &str) -> f64 {
    let fold = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let (a, b) = (fold(a), fold(b));
    if a.is_empty() || b.is_empty() || !same_numbers(&a, &b) {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let grams = |s: &str| -> BTreeSet<String> {
        let chars: Vec<char> = s.chars().collect();
        if chars.len() < 3 {
            return std::iter::once(s.to_string()).collect();
        }
        chars.windows(3).map(|w| w.iter().collect()).collect()
    };
    let (a, b) = (grams(&a), grams(&b));
    let shared = a.intersection(&b).count();
    shared as f64 / (a.len() + b.len() - shared) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_to_agree() {
        for (a, b) in [
            ("Article 5", "Article 6"),
            ("Article 5", "Article 5a"),
            ("Part IV", "Part V"),
            ("Schedule A", "Schedule B"),
            ("第五条", "第六条"),
        ] {
            assert_eq!(similarity(a, b), 0.0, "{a} {b}");
        }
        assert_eq!(similarity("article  5", "Article 5"), 1.0);
        // {abc, bcd} and {abc, bce}: one of three.
        assert!((similarity("abcd", "abce") - 1.0 / 3.0).abs() < 1e-12);
    }
}
