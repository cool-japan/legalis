//! TF-IDF and BM25 ranking over an injected tokenizer.
//!
//! Both indexes take documents with an identifier, tokenize them with the
//! [`Tokenizer`] given at construction, and rank documents for a query.
//! Results are ordered by descending score; equal scores keep the order in
//! which the documents were added. Documents with score zero (no query term
//! in common) are not returned.
//!
//! # BM25
//!
//! Okapi BM25 (S. Robertson and H. Zaragoza, "The Probabilistic Relevance
//! Framework: BM25 and Beyond", Foundations and Trends in Information
//! Retrieval 3(4), 2009), summed over the distinct terms `q` of the query:
//!
//! ```text
//! score(D, Q) = Σ idf(q) · f(q, D) · (k1 + 1) / (f(q, D) + k1 · (1 − b + b · |D| / avgdl))
//! idf(q)      = ln((N − n(q) + 0.5) / (n(q) + 0.5) + 1)
//! ```
//!
//! with `f(q, D)` the count of `q` in `D`, `|D|` the number of terms of `D`,
//! `avgdl` the mean document length, `N` the number of documents and `n(q)`
//! the number containing `q`. The `+ 1` inside the logarithm (as in Apache
//! Lucene's `BM25Similarity`) keeps `idf` positive for terms in more than
//! half of the documents. Defaults: `k1 = 1.2`, `b = 0.75`.
//!
//! # TF-IDF
//!
//! Term weights `tf(t, d) · idf(t)` with the raw count as `tf` and the
//! smoothed `idf(t) = ln((1 + N) / (1 + df(t))) + 1` (the default of
//! scikit-learn's `TfidfVectorizer`); document and query vectors are
//! L2-normalised and compared by their dot product (cosine similarity).

use std::collections::BTreeMap;

use super::tokenize::Tokenizer;

/// A ranked document.
#[derive(Debug, Clone, PartialEq)]
pub struct Ranked {
    /// The document identifier.
    pub id: String,
    /// The score (higher is more relevant).
    pub score: f64,
}

#[derive(Debug, Clone)]
struct IndexedDocument {
    id: String,
    counts: BTreeMap<String, u32>,
    length: u64,
}

/// Documents and their term statistics, shared by both indexes.
struct Corpus {
    tokenizer: Box<dyn Tokenizer>,
    documents: Vec<IndexedDocument>,
    document_frequency: BTreeMap<String, u32>,
    total_length: u64,
}

impl std::fmt::Debug for Corpus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Corpus")
            .field("documents", &self.documents.len())
            .field("terms", &self.document_frequency.len())
            .finish()
    }
}

fn count_terms(terms: Vec<String>) -> (BTreeMap<String, u32>, u64) {
    let length = terms.len() as u64;
    let mut counts = BTreeMap::new();
    for term in terms {
        *counts.entry(term).or_insert(0u32) += 1;
    }
    (counts, length)
}

impl Corpus {
    fn new(tokenizer: Box<dyn Tokenizer>) -> Self {
        Self {
            tokenizer,
            documents: Vec::new(),
            document_frequency: BTreeMap::new(),
            total_length: 0,
        }
    }

    fn add(&mut self, id: String, text: &str) {
        let (counts, length) = count_terms(self.tokenizer.tokenize(text));
        for term in counts.keys() {
            *self.document_frequency.entry(term.clone()).or_insert(0) += 1;
        }
        self.total_length += length;
        self.documents.push(IndexedDocument { id, counts, length });
    }

    fn rank(&self, mut scored: Vec<(usize, f64)>, limit: usize) -> Vec<Ranked> {
        scored.retain(|(_, score)| *score > 0.0);
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        scored
            .into_iter()
            .take(limit)
            .filter_map(|(index, score)| {
                self.documents.get(index).map(|doc| Ranked {
                    id: doc.id.clone(),
                    score,
                })
            })
            .collect()
    }
}

/// BM25 parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bm25Params {
    /// Term-frequency saturation (`k1`).
    pub k1: f64,
    /// Length normalisation (`b`, from 0 to 1).
    pub b: f64,
}

impl Default for Bm25Params {
    fn default() -> Self {
        Self { k1: 1.2, b: 0.75 }
    }
}

/// An Okapi BM25 index (see the [module documentation](self)).
#[derive(Debug)]
pub struct Bm25Index {
    corpus: Corpus,
    params: Bm25Params,
}

impl Bm25Index {
    /// An empty index with default parameters.
    pub fn new(tokenizer: impl Tokenizer + 'static) -> Self {
        Self::with_params(tokenizer, Bm25Params::default())
    }

    /// An empty index with `params`.
    pub fn with_params(tokenizer: impl Tokenizer + 'static, params: Bm25Params) -> Self {
        Self {
            corpus: Corpus::new(Box::new(tokenizer)),
            params,
        }
    }

    /// Adds a document.
    pub fn add_document(&mut self, id: impl Into<String>, text: &str) {
        self.corpus.add(id.into(), text);
    }

    /// Number of documents.
    #[must_use]
    pub fn len(&self) -> usize {
        self.corpus.documents.len()
    }

    /// Whether the index has no documents.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.corpus.documents.is_empty()
    }

    /// The BM25 score of every document for `query`, in insertion order.
    #[must_use]
    pub fn scores(&self, query: &str) -> Vec<f64> {
        let documents = &self.corpus.documents;
        if documents.is_empty() {
            return Vec::new();
        }
        let n = documents.len() as f64;
        let average_length = self.corpus.total_length as f64 / n;
        let mut terms = self.corpus.tokenizer.tokenize(query);
        terms.sort();
        terms.dedup();
        let idf: Vec<(String, f64)> = terms
            .into_iter()
            .filter_map(|term| {
                let df = f64::from(*self.corpus.document_frequency.get(&term)?);
                Some((term, ((n - df + 0.5) / (df + 0.5) + 1.0).ln()))
            })
            .collect();
        let Bm25Params { k1, b } = self.params;
        documents
            .iter()
            .map(|doc| {
                let length_ratio = if average_length > 0.0 {
                    doc.length as f64 / average_length
                } else {
                    0.0
                };
                idf.iter()
                    .map(|(term, idf)| {
                        let tf = f64::from(doc.counts.get(term).copied().unwrap_or(0));
                        if tf == 0.0 {
                            0.0
                        } else {
                            idf * tf * (k1 + 1.0) / (tf + k1 * (1.0 - b + b * length_ratio))
                        }
                    })
                    .sum()
            })
            .collect()
    }

    /// The `limit` best documents for `query`.
    #[must_use]
    pub fn search(&self, query: &str, limit: usize) -> Vec<Ranked> {
        let scored = self.scores(query).into_iter().enumerate().collect();
        self.corpus.rank(scored, limit)
    }
}

/// A TF-IDF index with cosine similarity (see the [module
/// documentation](self)).
#[derive(Debug)]
pub struct TfIdfIndex {
    corpus: Corpus,
}

impl TfIdfIndex {
    /// An empty index.
    pub fn new(tokenizer: impl Tokenizer + 'static) -> Self {
        Self {
            corpus: Corpus::new(Box::new(tokenizer)),
        }
    }

    /// Adds a document.
    pub fn add_document(&mut self, id: impl Into<String>, text: &str) {
        self.corpus.add(id.into(), text);
    }

    /// Number of documents.
    #[must_use]
    pub fn len(&self) -> usize {
        self.corpus.documents.len()
    }

    /// Whether the index has no documents.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.corpus.documents.is_empty()
    }

    fn idf(&self, term: &str) -> f64 {
        let n = self.corpus.documents.len() as f64;
        let df = f64::from(
            self.corpus
                .document_frequency
                .get(term)
                .copied()
                .unwrap_or(0),
        );
        ((1.0 + n) / (1.0 + df)).ln() + 1.0
    }

    fn unit_vector(&self, counts: &BTreeMap<String, u32>) -> BTreeMap<String, f64> {
        let mut vector: BTreeMap<String, f64> = counts
            .iter()
            .map(|(term, count)| (term.clone(), f64::from(*count) * self.idf(term)))
            .collect();
        let norm = vector.values().map(|w| w * w).sum::<f64>().sqrt();
        if norm > 0.0 {
            for weight in vector.values_mut() {
                *weight /= norm;
            }
        }
        vector
    }

    /// The cosine similarity of every document with `query`, in insertion
    /// order.
    #[must_use]
    pub fn scores(&self, query: &str) -> Vec<f64> {
        let (counts, _) = count_terms(self.corpus.tokenizer.tokenize(query));
        let query_vector = self.unit_vector(&counts);
        self.corpus
            .documents
            .iter()
            .map(|doc| {
                self.unit_vector(&doc.counts)
                    .iter()
                    .map(|(term, weight)| weight * query_vector.get(term).copied().unwrap_or(0.0))
                    .sum()
            })
            .collect()
    }

    /// The cosine similarity of two texts under this index's term weights.
    #[must_use]
    pub fn similarity(&self, a: &str, b: &str) -> f64 {
        let (a, _) = count_terms(self.corpus.tokenizer.tokenize(a));
        let (b, _) = count_terms(self.corpus.tokenizer.tokenize(b));
        let a = self.unit_vector(&a);
        let b = self.unit_vector(&b);
        a.iter()
            .map(|(term, weight)| weight * b.get(term).copied().unwrap_or(0.0))
            .sum()
    }

    /// The `limit` best documents for `query`.
    #[must_use]
    pub fn search(&self, query: &str, limit: usize) -> Vec<Ranked> {
        let scored = self.scores(query).into_iter().enumerate().collect();
        self.corpus.rank(scored, limit)
    }
}
