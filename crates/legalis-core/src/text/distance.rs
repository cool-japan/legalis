//! Edit distances over Unicode scalar values and grapheme clusters.
//!
//! * [`levenshtein`]: the Levenshtein distance (V. I. Levenshtein, "Binary
//!   codes capable of correcting deletions, insertions and reversals",
//!   1966): the least number of insertions, deletions and substitutions
//!   turning one sequence into the other. Wagner-Fischer dynamic
//!   programming with two rows: `O(n·m)` time, `O(min(n, m))` memory.
//! * [`osa_distance`]: the optimal string alignment distance (restricted
//!   Damerau-Levenshtein): adjacent transpositions also cost one, and no
//!   substring is edited twice.
//! * [`char_levenshtein`] / [`grapheme_levenshtein`] and the matching
//!   similarities apply them to `char`s (Unicode scalar values) or to
//!   extended grapheme clusters (UAX #29). Grapheme clusters keep a base
//!   letter with its combining marks ("が" written as か + U+3099 is one
//!   cluster), so one visible character is one edit.
//! * [`similarity`]: `1 - d / max(len_a, len_b)`, in `[0, 1]`, 1 for two
//!   empty inputs.
//!
//! Inputs are compared as given; normalise them first
//! ([`super::normalize`]) to ignore width, case or compatibility
//! differences.

use unicode_segmentation::UnicodeSegmentation;

/// The Levenshtein distance between two sequences.
#[must_use]
pub fn levenshtein<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    if short.is_empty() {
        return long.len();
    }
    let mut previous: Vec<usize> = (0..=short.len()).collect();
    let mut current = vec![0usize; short.len() + 1];
    for (i, long_item) in long.iter().enumerate() {
        current[0] = i + 1;
        for (j, short_item) in short.iter().enumerate() {
            let substitution = previous[j] + usize::from(long_item != short_item);
            let deletion = previous[j + 1] + 1;
            let insertion = current[j] + 1;
            current[j + 1] = substitution.min(deletion).min(insertion);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[short.len()]
}

/// The optimal string alignment distance between two sequences.
#[must_use]
pub fn osa_distance<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let width = b.len() + 1;
    let mut before: Vec<usize> = vec![0; width];
    let mut previous: Vec<usize> = (0..width).collect();
    let mut current: Vec<usize> = vec![0; width];
    for i in 1..=a.len() {
        current[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            current[j] = best;
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// `1 - distance / max(len_a, len_b)`; 1.0 when both are empty.
#[must_use]
pub fn similarity(distance: usize, len_a: usize, len_b: usize) -> f64 {
    let longest = len_a.max(len_b);
    if longest == 0 {
        return 1.0;
    }
    1.0 - (distance.min(longest) as f64) / (longest as f64)
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn graphemes(text: &str) -> Vec<&str> {
    text.graphemes(true).collect()
}

/// Levenshtein distance over Unicode scalar values.
#[must_use]
pub fn char_levenshtein(a: &str, b: &str) -> usize {
    levenshtein(&chars(a), &chars(b))
}

/// Levenshtein distance over extended grapheme clusters.
#[must_use]
pub fn grapheme_levenshtein(a: &str, b: &str) -> usize {
    levenshtein(&graphemes(a), &graphemes(b))
}

/// Optimal string alignment distance over extended grapheme clusters.
#[must_use]
pub fn grapheme_osa_distance(a: &str, b: &str) -> usize {
    osa_distance(&graphemes(a), &graphemes(b))
}

/// Normalised Levenshtein similarity over Unicode scalar values.
#[must_use]
pub fn char_similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (chars(a), chars(b));
    similarity(levenshtein(&a, &b), a.len(), b.len())
}

/// Normalised Levenshtein similarity over extended grapheme clusters.
#[must_use]
pub fn grapheme_similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (graphemes(a), graphemes(b));
    similarity(levenshtein(&a, &b), a.len(), b.len())
}
