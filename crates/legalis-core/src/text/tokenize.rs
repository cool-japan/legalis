//! Tokenizers for ranking.
//!
//! * [`WordTokenizer`]: normalises (see [`NormalizationOptions`]) and
//!   splits at UAX #29 word boundaries, keeping words that contain a
//!   letter or digit. UAX #29 has no dictionary, so Han ideographs come out
//!   one per token and hiragana runs are split; use it for space-separated
//!   scripts.
//! * [`CharNgramTokenizer`]: normalises and emits overlapping n-grams of
//!   grapheme clusters within each whitespace-separated run (a run shorter
//!   than `n` is one token). Character bigrams are the usual baseline for
//!   Japanese and Chinese retrieval without a morphological analyser.
//! * Any `Fn(&str) -> Vec<String> + Send + Sync` is a [`Tokenizer`], so a
//!   morphological analyser can be plugged in.

use unicode_segmentation::UnicodeSegmentation;

use super::normalize::{NormalizationOptions, normalize};

/// Splits text into terms.
pub trait Tokenizer: Send + Sync {
    /// The terms of `text`, in order, with repetitions.
    fn tokenize(&self, text: &str) -> Vec<String>;
}

impl<F> Tokenizer for F
where
    F: Fn(&str) -> Vec<String> + Send + Sync,
{
    fn tokenize(&self, text: &str) -> Vec<String> {
        self(text)
    }
}

/// UAX #29 words of the normalised text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WordTokenizer {
    /// Normalisation applied before splitting.
    pub options: NormalizationOptions,
}

impl WordTokenizer {
    /// A word tokenizer with `options`.
    #[must_use]
    pub fn new(options: NormalizationOptions) -> Self {
        Self { options }
    }
}

impl Tokenizer for WordTokenizer {
    fn tokenize(&self, text: &str) -> Vec<String> {
        normalize(text, &self.options)
            .unicode_words()
            .map(str::to_string)
            .collect()
    }
}

/// Overlapping grapheme-cluster n-grams of the normalised text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharNgramTokenizer {
    n: usize,
    /// Normalisation applied before splitting.
    pub options: NormalizationOptions,
}

impl CharNgramTokenizer {
    /// An n-gram tokenizer (`n` of zero is treated as one).
    #[must_use]
    pub fn new(n: usize, options: NormalizationOptions) -> Self {
        Self {
            n: n.max(1),
            options,
        }
    }

    /// Character bigrams with the default normalisation.
    #[must_use]
    pub fn bigrams() -> Self {
        Self::new(2, NormalizationOptions::default())
    }

    /// The n-gram length.
    #[must_use]
    pub fn n(&self) -> usize {
        self.n
    }
}

impl Tokenizer for CharNgramTokenizer {
    fn tokenize(&self, text: &str) -> Vec<String> {
        let normalized = normalize(text, &self.options);
        let mut out = Vec::new();
        for run in normalized.split_whitespace() {
            let clusters: Vec<&str> = run.graphemes(true).collect();
            if clusters.len() <= self.n {
                out.push(run.to_string());
                continue;
            }
            for window in clusters.windows(self.n) {
                out.push(window.concat());
            }
        }
        out
    }
}
