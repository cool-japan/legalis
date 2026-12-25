//! Text similarity for legal text: normalisation, edit distance, TF-IDF
//! and BM25 ranking.
//!
//! Legal text mixes scripts, widths and compatibility characters (full-width
//! "ＤＳＧＶＯ　Ａｒｔ．６", half-width katakana, circled numbers, era
//! ligatures such as "㍻"). Comparing it byte by byte, or slicing it at
//! byte indices, gives wrong answers or panics. Everything in this module
//! works on Unicode scalar values or extended grapheme clusters (UAX #29),
//! never on bytes.
//!
//! * [`normalize`]: Unicode normalisation forms (UAX #15), full default
//!   case folding (Unicode 16, `CaseFolding.txt` statuses C and F), the
//!   compatibility caseless matching key of the Unicode Standard, section
//!   3.13 (D146), full-width / half-width folding and kana folding.
//! * [`distance`]: Levenshtein and optimal-string-alignment distances over
//!   any sequence, over `char`s and over grapheme clusters, with the
//!   normalised similarity `1 - d / max(len)`.
//! * [`tokenize`]: the [`Tokenizer`](tokenize::Tokenizer) trait, a UAX #29
//!   word tokenizer and a character n-gram tokenizer for scripts written
//!   without spaces (Japanese, Chinese).
//! * [`ranking`]: TF-IDF with cosine similarity and Okapi BM25 over an
//!   injected tokenizer.
//!
//! ```
//! use legalis_core::text::{distance, normalize, ranking::Bm25Index, tokenize::WordTokenizer};
//!
//! assert_eq!(normalize::matching_key("ＤＳＧＶＯ　Ａｒｔ．６"), "dsgvo art.6");
//! assert_eq!(distance::grapheme_levenshtein("個人情報", "個人番号"), 2);
//!
//! let mut index = Bm25Index::new(WordTokenizer::default());
//! index.add_document("s1", "The tenant shall pay the rent");
//! index.add_document("s2", "The landlord shall repair the roof");
//! let hits = index.search("rent", 10);
//! assert_eq!(hits.first().map(|h| h.id.as_str()), Some("s1"));
//! ```

pub mod distance;
pub mod normalize;
pub mod ranking;
pub mod tokenize;

/// Text for a single-line comment of generated code: every control
/// character (line breaks of every kind, including NEL U+0085) and the
/// Unicode line and paragraph separators become spaces, so the text cannot
/// end the comment and continue as code. Delimiters of block comments
/// (`*/`, `*)`, `-/`, ...) are not touched: use it for line comments only.
///
/// ```
/// use legalis_core::text::comment_text;
///
/// assert_eq!(comment_text("Art. 1\nTheorem x : False."), "Art. 1 Theorem x : False.");
/// ```
#[must_use]
pub fn comment_text(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
