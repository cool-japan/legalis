//! Semantic similarity indexing for efficient similarity search.
//!
//! This module provides indexing structures for fast approximate nearest neighbor
//! search based on entity embeddings.

use crate::embeddings::{Embedding, cosine_similarity, euclidean_distance};
use legalis_core::sim_rng::SimRng;
use std::collections::HashMap;

mod hnsw;

pub use hnsw::HNSWIndex;

/// Similarity metric for comparing entities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimilarityMetric {
    /// Cosine similarity (angle between vectors)
    Cosine,
    /// Euclidean distance (L2 norm)
    Euclidean,
    /// Manhattan distance (L1 norm)
    Manhattan,
}

impl SimilarityMetric {
    /// Smaller for vectors that are more alike.
    fn distance(self, a: &[f64], b: &[f64]) -> f64 {
        match self {
            Self::Cosine => -cosine_similarity(a, b),
            Self::Euclidean => euclidean_distance(a, b),
            Self::Manhattan => manhattan_distance(a, b),
        }
    }

    /// Whether [`Self::distance`] is that of vectors which are as far as each
    /// other from everything, but for rounding.
    fn is_same_place(self, distance: f64) -> bool {
        match self {
            Self::Cosine => distance <= 1e-12 - 1.0,
            Self::Euclidean | Self::Manhattan => distance <= 0.0,
        }
    }
}

/// Locality-Sensitive Hashing (LSH) index for approximate nearest neighbor search.
pub struct LSHIndex {
    /// Number of hash tables
    num_tables: usize,
    /// Number of hash functions per table
    #[allow(dead_code)]
    num_hashes: usize,
    /// Dimension of embeddings
    dimension: usize,
    /// Random projection vectors for each hash table
    projection_vectors: Vec<Vec<Vec<f64>>>,
    /// Hash tables mapping hash values to entity IDs
    hash_tables: Vec<HashMap<Vec<i32>, Vec<String>>>,
    /// Entity embeddings
    embeddings: HashMap<String, Embedding>,
}

impl LSHIndex {
    /// Creates a new LSH index. Its random projections come from the seed 0.
    pub fn new(num_tables: usize, num_hashes: usize, dimension: usize) -> Self {
        Self::with_seed(num_tables, num_hashes, dimension, 0)
    }

    /// Creates a new LSH index with random projections from a seed.
    pub fn with_seed(num_tables: usize, num_hashes: usize, dimension: usize, seed: u64) -> Self {
        let mut projection_vectors = Vec::new();
        let mut rng = SimRng::seed_from_u64(seed);

        // Generate random projection vectors for each table
        for _ in 0..num_tables {
            let mut table_vectors = Vec::new();
            for _ in 0..num_hashes {
                let vec: Vec<f64> = (0..dimension).map(|_| 2.0 * rng.gen_f64() - 1.0).collect();
                table_vectors.push(vec);
            }
            projection_vectors.push(table_vectors);
        }

        Self {
            num_tables,
            num_hashes,
            dimension,
            projection_vectors,
            hash_tables: vec![HashMap::new(); num_tables],
            embeddings: HashMap::new(),
        }
    }

    /// Adds an entity with its embedding to the index.
    pub fn add(&mut self, entity: String, embedding: Embedding) {
        if embedding.len() != self.dimension {
            return;
        }

        // Compute all hashes first
        let hashes: Vec<Vec<i32>> = (0..self.num_tables)
            .map(|table_idx| self.hash_vector(&embedding, table_idx))
            .collect();

        // Insert into hash tables
        for (table_idx, hash) in hashes.into_iter().enumerate() {
            self.hash_tables[table_idx]
                .entry(hash)
                .or_default()
                .push(entity.clone());
        }

        self.embeddings.insert(entity, embedding);
    }

    /// Queries for similar entities using approximate nearest neighbor search.
    pub fn query(
        &self,
        embedding: &Embedding,
        k: usize,
        metric: SimilarityMetric,
    ) -> Vec<(String, f64)> {
        if embedding.len() != self.dimension {
            return Vec::new();
        }

        // Collect candidates from all hash tables
        let mut candidates = std::collections::HashSet::new();
        for (table_idx, table) in self.hash_tables.iter().enumerate() {
            let hash = self.hash_vector(embedding, table_idx);
            if let Some(entities) = table.get(&hash) {
                for entity in entities {
                    candidates.insert(entity.clone());
                }
            }
        }

        // Calculate exact similarity for candidates
        let mut similarities: Vec<(String, f64)> = candidates
            .into_iter()
            .filter_map(|entity| {
                let emb = self.embeddings.get(&entity)?;
                let score = match metric {
                    SimilarityMetric::Cosine => cosine_similarity(embedding, emb),
                    SimilarityMetric::Euclidean => -euclidean_distance(embedding, emb), // Negate for sorting
                    SimilarityMetric::Manhattan => -manhattan_distance(embedding, emb),
                };
                Some((entity, score))
            })
            .collect();

        // Sort by similarity (descending)
        similarities.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        similarities.into_iter().take(k).collect()
    }

    /// Hashes a vector using the projection vectors for a specific table.
    fn hash_vector(&self, vec: &[f64], table_idx: usize) -> Vec<i32> {
        self.projection_vectors[table_idx]
            .iter()
            .map(|proj| {
                let dot_product: f64 = vec.iter().zip(proj.iter()).map(|(a, b)| a * b).sum();
                if dot_product >= 0.0 { 1 } else { 0 }
            })
            .collect()
    }

    /// Returns the number of indexed entities.
    pub fn size(&self) -> usize {
        self.embeddings.len()
    }

    /// Clears the index.
    pub fn clear(&mut self) {
        for table in &mut self.hash_tables {
            table.clear();
        }
        self.embeddings.clear();
    }
}

/// Simple inverted index for exact similarity search.
pub struct SimilarityIndex {
    embeddings: HashMap<String, Embedding>,
    metric: SimilarityMetric,
}

impl SimilarityIndex {
    /// Creates a new similarity index.
    pub fn new(metric: SimilarityMetric) -> Self {
        Self {
            embeddings: HashMap::new(),
            metric,
        }
    }

    /// Adds an entity with its embedding.
    pub fn add(&mut self, entity: String, embedding: Embedding) {
        self.embeddings.insert(entity, embedding);
    }

    /// Queries for the k most similar entities.
    pub fn query(&self, embedding: &Embedding, k: usize) -> Vec<(String, f64)> {
        let mut similarities: Vec<(String, f64)> = self
            .embeddings
            .iter()
            .map(|(entity, emb)| {
                let score = match self.metric {
                    SimilarityMetric::Cosine => cosine_similarity(embedding, emb),
                    SimilarityMetric::Euclidean => -euclidean_distance(embedding, emb),
                    SimilarityMetric::Manhattan => -manhattan_distance(embedding, emb),
                };
                (entity.clone(), score)
            })
            .collect();

        similarities.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        similarities.into_iter().take(k).collect()
    }

    /// Returns the number of indexed entities.
    pub fn size(&self) -> usize {
        self.embeddings.len()
    }

    /// Gets an embedding for an entity.
    pub fn get(&self, entity: &str) -> Option<&Embedding> {
        self.embeddings.get(entity)
    }

    /// Removes an entity from the index.
    pub fn remove(&mut self, entity: &str) -> Option<Embedding> {
        self.embeddings.remove(entity)
    }

    /// Clears the index.
    pub fn clear(&mut self) {
        self.embeddings.clear();
    }
}

/// Calculates Manhattan distance between two vectors.
fn manhattan_distance(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() {
        return f64::INFINITY;
    }
    a.iter().zip(b.iter()).map(|(x, y)| (x - y).abs()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_embeddings() -> Vec<(String, Embedding)> {
        vec![
            ("a".to_string(), vec![1.0, 0.0, 0.0]),
            ("b".to_string(), vec![0.9, 0.1, 0.0]),
            ("c".to_string(), vec![0.0, 1.0, 0.0]),
            ("d".to_string(), vec![0.0, 0.0, 1.0]),
        ]
    }

    #[test]
    fn test_similarity_index_add() {
        let mut index = SimilarityIndex::new(SimilarityMetric::Cosine);
        index.add("test".to_string(), vec![1.0, 0.0, 0.0]);
        assert_eq!(index.size(), 1);
    }

    #[test]
    fn test_similarity_index_query() {
        let mut index = SimilarityIndex::new(SimilarityMetric::Cosine);
        for (entity, emb) in sample_embeddings() {
            index.add(entity, emb);
        }

        let query_emb = vec![1.0, 0.0, 0.0];
        let results = index.query(&query_emb, 2);

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, "a");
    }

    #[test]
    fn test_similarity_index_remove() {
        let mut index = SimilarityIndex::new(SimilarityMetric::Cosine);
        index.add("test".to_string(), vec![1.0, 0.0, 0.0]);
        assert_eq!(index.size(), 1);

        index.remove("test");
        assert_eq!(index.size(), 0);
    }

    #[test]
    fn test_lsh_index_add() {
        let mut index = LSHIndex::new(4, 8, 3);
        index.add("test".to_string(), vec![1.0, 0.0, 0.0]);
        assert_eq!(index.size(), 1);
    }

    #[test]
    fn test_lsh_index_query() {
        let mut index = LSHIndex::new(4, 8, 3);
        for (entity, emb) in sample_embeddings() {
            index.add(entity, emb);
        }

        let query_emb = vec![1.0, 0.0, 0.0];
        let results = index.query(&query_emb, 2, SimilarityMetric::Cosine);

        assert!(results.len() <= 2);
    }

    #[test]
    fn test_lsh_index_clear() {
        let mut index = LSHIndex::new(4, 8, 3);
        index.add("test".to_string(), vec![1.0, 0.0, 0.0]);
        assert_eq!(index.size(), 1);

        index.clear();
        assert_eq!(index.size(), 0);
    }

    #[test]
    fn test_hnsw_index_add() {
        let mut index = HNSWIndex::new(10, SimilarityMetric::Cosine);
        index.insert("test", vec![1.0, 0.0, 0.0]).unwrap();
        assert_eq!(index.size(), 1);
    }

    #[test]
    fn test_hnsw_index_query() {
        let mut index = HNSWIndex::new(10, SimilarityMetric::Cosine);
        for (entity, emb) in sample_embeddings() {
            index.insert(entity, emb).unwrap();
        }

        let query_emb = vec![1.0, 0.0, 0.0];
        let results = index.query(&query_emb, 2);

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn a_far_cluster_is_found_by_the_similarity_index() {
        let mut index = HNSWIndex::new(2, SimilarityMetric::Euclidean);
        for (name, from) in [("a", 0.0), ("b", 1000.0)] {
            for i in 0..20 {
                let place = vec![from + f64::from(i), 0.0];
                index.insert(format!("{name}{i:02}"), place).unwrap();
            }
        }
        let found = index.query(&vec![1007.1, 0.0], 3);
        let names: Vec<_> = found.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["b07", "b08", "b06"]);
    }

    #[test]
    fn test_manhattan_distance() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![0.0, 1.0, 0.0];
        assert_eq!(manhattan_distance(&a, &b), 2.0);

        let c = vec![0.0, 0.0, 0.0];
        let d = vec![1.0, 1.0, 1.0];
        assert_eq!(manhattan_distance(&c, &d), 3.0);
    }

    #[test]
    fn test_similarity_metrics() {
        // Test with each metric
        let index_cosine = SimilarityIndex::new(SimilarityMetric::Cosine);
        let index_euclidean = SimilarityIndex::new(SimilarityMetric::Euclidean);
        let index_manhattan = SimilarityIndex::new(SimilarityMetric::Manhattan);

        assert_eq!(index_cosine.metric, SimilarityMetric::Cosine);
        assert_eq!(index_euclidean.metric, SimilarityMetric::Euclidean);
        assert_eq!(index_manhattan.metric, SimilarityMetric::Manhattan);
    }

    #[test]
    fn test_empty_query() {
        let index = SimilarityIndex::new(SimilarityMetric::Cosine);
        let results = index.query(&vec![1.0, 0.0, 0.0], 5);
        assert_eq!(results.len(), 0);
    }

    #[test]
    fn test_query_more_than_available() {
        let mut index = SimilarityIndex::new(SimilarityMetric::Cosine);
        index.add("a".to_string(), vec![1.0, 0.0, 0.0]);
        index.add("b".to_string(), vec![0.0, 1.0, 0.0]);

        let results = index.query(&vec![1.0, 0.0, 0.0], 10);
        assert_eq!(results.len(), 2);
    }
}
