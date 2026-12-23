//! Text similarity and entity linking over node labels.
//!
//! The vectors are lexical, not learned: [`KnowledgeGraph::label_index`]
//! builds a TF-IDF index (smooth idf `ln((1+n)/(1+df)) + 1`, L2-normalised,
//! cosine similarity; see [`crate::text::ranking::TfIdfIndex`]) over the
//! labels, and [`HashingEmbedder`] maps text to fixed-size vectors with the
//! hashing trick (Weinberger et al., 2009, "Feature Hashing for Large Scale
//! Multitask Learning"). Two labels are similar when they share words, not
//! when they mean the same; there is no model of meaning here.
//!
//! [`KnowledgeGraph::link_entities`] links nodes to ontology concepts by
//! their normalised labels ([`crate::text::normalize::matching_key`] with
//! whitespace collapsed): an
//! exact match of the label or an alias, or, when a similarity threshold
//! below 1 is given, the closest match by grapheme edit similarity.

use super::{Edge, KnowledgeGraph, Node, RelationType};
use crate::text::distance::grapheme_similarity;
use crate::text::normalize::{collapse_whitespace, matching_key};
use crate::text::ranking::{Ranked, TfIdfIndex};
use crate::text::tokenize::{Tokenizer, WordTokenizer};

/// Errors of the semantic operations.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SemanticError {
    /// The node is not in the graph.
    #[error("no node {0:?} in the graph")]
    UnknownNode(String),
    /// A similarity threshold outside `(0, 1]`.
    #[error("similarity threshold {0} is not in (0, 1]")]
    InvalidThreshold(f64),
    /// An embedding size of zero.
    #[error("an embedding needs at least one dimension")]
    ZeroDimensions,
}

/// An ontology concept to link nodes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Concept {
    /// The concept's node id.
    pub id: String,
    /// Its preferred label.
    pub label: String,
    /// Alternative labels.
    pub aliases: Vec<String>,
}

impl Concept {
    /// A concept without aliases.
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aliases: Vec::new(),
        }
    }

    /// Adds an alias.
    #[must_use]
    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.aliases.push(alias.into());
        self
    }
}

/// A link made by [`KnowledgeGraph::link_entities`].
#[derive(Debug, Clone, PartialEq)]
pub struct EntityLink {
    /// The linked node.
    pub node_id: String,
    /// The concept it was linked to.
    pub concept_id: String,
    /// 1.0 for an exact match of normalised labels, otherwise the grapheme
    /// edit similarity of the best-matching label.
    pub similarity: f64,
}

/// The key labels are compared by: the Unicode caseless matching key with
/// runs of whitespace collapsed.
fn link_key(label: &str) -> String {
    collapse_whitespace(&matching_key(label))
}

/// Node type given to concept nodes created by linking.
pub const CONCEPT_NODE_TYPE: &str = "Concept";

impl KnowledgeGraph {
    /// A TF-IDF index over the node labels (document id = node id, in id
    /// order), tokenised by `tokenizer`.
    pub fn label_index_with(&self, tokenizer: impl Tokenizer + 'static) -> TfIdfIndex {
        let mut index = TfIdfIndex::new(tokenizer);
        let mut ids: Vec<&String> = self.nodes.keys().collect();
        ids.sort();
        for id in ids {
            if let Some(node) = self.nodes.get(id) {
                index.add_document(node.id.clone(), &node.label);
            }
        }
        index
    }

    /// [`Self::label_index_with`] using word tokens.
    pub fn label_index(&self) -> TfIdfIndex {
        self.label_index_with(WordTokenizer::default())
    }

    /// The `limit` nodes whose labels are closest to `query`, best first.
    /// Nodes sharing no word with the query (score 0) are not returned.
    pub fn search_nodes(&self, query: &str, limit: usize) -> Vec<Ranked> {
        self.label_index().search(query, limit)
    }

    /// The `limit` nodes whose labels are most similar to the label of
    /// `node_id`, best first, not including the node itself and not
    /// including nodes that share no word with it.
    ///
    /// # Errors
    ///
    /// [`SemanticError::UnknownNode`].
    pub fn similar_nodes(&self, node_id: &str, limit: usize) -> Result<Vec<Ranked>, SemanticError> {
        let node = self
            .nodes
            .get(node_id)
            .ok_or_else(|| SemanticError::UnknownNode(node_id.to_string()))?;
        let mut ranked = self
            .label_index()
            .search(&node.label, limit.saturating_add(1));
        ranked.retain(|r| r.id != node_id);
        ranked.truncate(limit);
        Ok(ranked)
    }

    /// Links every node that is not itself a concept to the best-matching
    /// concept (see the [module documentation](self)) with a
    /// [`RelationType::LinkedTo`] edge whose weight is the similarity and
    /// whose `method` property is `exact` or `fuzzy`. Concept nodes that are
    /// not yet in the graph are added. A node linked before is not linked
    /// again to the same concept. Ties go to the concept with the smaller id.
    ///
    /// `min_similarity` is 1.0 for exact matches only, or a value in `(0, 1)`
    /// that also accepts the closest approximate match at or above it.
    ///
    /// # Errors
    ///
    /// [`SemanticError::InvalidThreshold`]; the graph is unchanged.
    pub fn link_entities(
        &mut self,
        concepts: &[Concept],
        min_similarity: f64,
    ) -> Result<Vec<EntityLink>, SemanticError> {
        if !(min_similarity > 0.0 && min_similarity <= 1.0) {
            return Err(SemanticError::InvalidThreshold(min_similarity));
        }
        let mut sorted: Vec<&Concept> = concepts.iter().collect();
        sorted.sort_by(|a, b| a.id.cmp(&b.id));
        let keyed: Vec<(&Concept, Vec<String>)> = sorted
            .into_iter()
            .map(|c| {
                let keys = std::iter::once(&c.label)
                    .chain(c.aliases.iter())
                    .map(|l| link_key(l))
                    .collect();
                (c, keys)
            })
            .collect();

        let mut node_ids: Vec<String> = self
            .nodes
            .values()
            .filter(|n| n.node_type != CONCEPT_NODE_TYPE)
            .map(|n| n.id.clone())
            .collect();
        node_ids.sort();

        let mut links = Vec::new();
        for node_id in node_ids {
            let Some(node) = self.nodes.get(&node_id) else {
                continue;
            };
            let key = link_key(&node.label);
            if key.is_empty() {
                continue;
            }
            let mut best: Option<(&Concept, f64)> = None;
            for (concept, keys) in &keyed {
                let similarity = keys
                    .iter()
                    .map(|k| {
                        if *k == key {
                            1.0
                        } else {
                            grapheme_similarity(&key, k)
                        }
                    })
                    .fold(0.0_f64, f64::max);
                let exact = (similarity - 1.0).abs() < f64::EPSILON;
                let accepted = exact || (min_similarity < 1.0 && similarity >= min_similarity);
                if accepted && best.is_none_or(|(_, s)| similarity > s) {
                    best = Some((concept, similarity));
                }
            }
            if let Some((concept, similarity)) = best {
                links.push(EntityLink {
                    node_id,
                    concept_id: concept.id.clone(),
                    similarity,
                });
                if !self.nodes.contains_key(&concept.id) {
                    self.nodes.insert(
                        concept.id.clone(),
                        Node::new(&concept.id, CONCEPT_NODE_TYPE, &concept.label),
                    );
                }
            }
        }
        for link in &links {
            let known = self.edges.iter().any(|e| {
                e.from == link.node_id
                    && e.to == link.concept_id
                    && e.relation == RelationType::LinkedTo
            });
            if !known {
                let method = if (link.similarity - 1.0).abs() < f64::EPSILON {
                    "exact"
                } else {
                    "fuzzy"
                };
                self.edges.push(
                    Edge::new(&link.node_id, &link.concept_id, RelationType::LinkedTo)
                        .with_weight(link.similarity)
                        .with_property("method", method),
                );
            }
        }
        Ok(links)
    }
}

/// Maps text to fixed-size vectors with the hashing trick.
///
/// Each token of the text is hashed (SHA-256, first eight bytes) to one of
/// `dimensions` slots and a sign (the ninth byte's low bit); the slot gets
/// `±(1 + ln tf)` where `tf` is the token's count; the vector is L2
/// normalised. The signed hash makes colliding tokens cancel in expectation.
pub struct HashingEmbedder {
    dimensions: usize,
    tokenizer: Box<dyn Tokenizer>,
}

impl std::fmt::Debug for HashingEmbedder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HashingEmbedder")
            .field("dimensions", &self.dimensions)
            .finish_non_exhaustive()
    }
}

impl HashingEmbedder {
    /// An embedder of `dimensions` slots over word tokens.
    ///
    /// # Errors
    ///
    /// [`SemanticError::ZeroDimensions`].
    pub fn new(dimensions: usize) -> Result<Self, SemanticError> {
        Self::with_tokenizer(dimensions, WordTokenizer::default())
    }

    /// An embedder with a custom tokenizer.
    ///
    /// # Errors
    ///
    /// [`SemanticError::ZeroDimensions`].
    pub fn with_tokenizer(
        dimensions: usize,
        tokenizer: impl Tokenizer + 'static,
    ) -> Result<Self, SemanticError> {
        if dimensions == 0 {
            return Err(SemanticError::ZeroDimensions);
        }
        Ok(Self {
            dimensions,
            tokenizer: Box::new(tokenizer),
        })
    }

    /// The number of slots.
    #[must_use]
    pub fn dimensions(&self) -> usize {
        self.dimensions
    }

    /// The unit vector of `text` (all zeros when it has no tokens).
    #[must_use]
    pub fn embed(&self, text: &str) -> Vec<f64> {
        let mut counts: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
        for token in self.tokenizer.tokenize(text) {
            *counts.entry(token).or_insert(0) += 1;
        }
        let mut vector = vec![0.0_f64; self.dimensions];
        let dimensions = self.dimensions as u64;
        for (token, count) in counts {
            let digest = legalis_crypto::hash::sha256(token.as_bytes());
            let bytes = digest.as_bytes();
            let mut first = [0u8; 8];
            first.copy_from_slice(&bytes[..8]);
            let slot = usize::try_from(u64::from_be_bytes(first) % dimensions).unwrap_or(0);
            let sign = if bytes[8] & 1 == 0 { 1.0 } else { -1.0 };
            if let Some(cell) = vector.get_mut(slot) {
                *cell += sign * (1.0 + f64::from(count).ln());
            }
        }
        let norm = vector.iter().map(|w| w * w).sum::<f64>().sqrt();
        if norm > 0.0 {
            for w in &mut vector {
                *w /= norm;
            }
        }
        vector
    }

    /// The cosine similarity of the embeddings of two texts (0 when either
    /// has no tokens).
    #[must_use]
    pub fn similarity(&self, a: &str, b: &str) -> f64 {
        cosine(&self.embed(a), &self.embed(b))
    }
}

/// Cosine similarity of two vectors of equal length (0 if either is zero or
/// the lengths differ).
#[must_use]
pub fn cosine(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() {
        return 0.0;
    }
    let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let nb = b.iter().map(|x| x * x).sum::<f64>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}
