//! Graph embedding generation for knowledge graphs.
//!
//! This module provides various graph embedding techniques to convert RDF triples
//! into dense vector representations for machine learning and similarity search.
//!
//! Supported embedding methods:
//! - TransE: translation-based embeddings, trained against corrupted triples
//! - Random walks with skip-gram and negative sampling (DeepWalk)
//! - Co-occurrence: the neighbours of an entity, hashed to signed components
//!
//! Only links between entities count; a triple with a literal as its object
//! has no part in the training. All randomness comes from a seed
//! ([`EmbeddingGenerator::with_seed`]), so equal input gives equal vectors.

use crate::Triple;
use crate::kge::{self, Model, Settings, entity_of};
use legalis_core::sim_rng::SimRng;
use std::collections::{BTreeMap, HashMap};

/// Vector representation of an entity or relation.
pub type Embedding = Vec<f64>;

/// Configuration for embedding generation.
#[derive(Debug, Clone)]
pub struct EmbeddingConfig {
    /// Dimension of the embedding vectors
    pub dimension: usize,
    /// Learning rate for training
    pub learning_rate: f64,
    /// Number of training epochs (of TransE)
    pub epochs: usize,
    /// Random walk length (for random-walk based methods)
    pub walk_length: usize,
    /// Number of walks per node
    pub num_walks: usize,
}

impl Default for EmbeddingConfig {
    fn default() -> Self {
        Self {
            dimension: 100,
            learning_rate: 0.01,
            epochs: 100,
            walk_length: 10,
            num_walks: 10,
        }
    }
}

/// Graph embedding generator.
pub struct EmbeddingGenerator {
    config: EmbeddingConfig,
    entity_embeddings: HashMap<String, Embedding>,
    relation_embeddings: HashMap<String, Embedding>,
    seed: u64,
}

/// Wrong examples for each true one.
const NEGATIVES: usize = 4;
/// How far from an entity on a walk its context reaches.
const WINDOW: usize = 2;

impl EmbeddingGenerator {
    /// Creates a new embedding generator with default config.
    pub fn new() -> Self {
        Self::with_config(EmbeddingConfig::default())
    }

    /// Creates a new embedding generator with custom config.
    pub fn with_config(config: EmbeddingConfig) -> Self {
        Self {
            config,
            entity_embeddings: HashMap::new(),
            relation_embeddings: HashMap::new(),
            seed: 0,
        }
    }

    /// Sets the seed of the initial vectors, walks and wrong examples. It is
    /// 0 when not set.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Trains embeddings using TransE algorithm.
    /// TransE represents relations as translations in embedding space: h + r ≈ t
    ///
    /// Known triples are ranked before corrupted ones by a margin of 1. The
    /// quality of the result depends on the number of epochs and the
    /// learning rate.
    pub fn train_transe(&mut self, triples: &[Triple]) {
        let trained = kge::train(triples, &self.settings());
        self.entity_embeddings.extend(trained.entities);
        self.relation_embeddings.extend(trained.relations);
    }

    fn settings(&self) -> Settings {
        Settings {
            model: Model::TransE,
            dimension: self.config.dimension,
            learning_rate: self.config.learning_rate,
            epochs: self.config.epochs,
            margin: 1.0,
            negatives: NEGATIVES,
            seed: self.seed,
        }
    }

    /// Generates embeddings using random walk sampling: entities that occur
    /// close to each other on random walks get similar vectors (skip-gram
    /// with negative sampling). Relations have no part in it and get no
    /// vectors.
    pub fn train_random_walk(&mut self, triples: &[Triple]) {
        let graph = Self::build_graph(triples);
        let mut rng = SimRng::seed_from_u64(self.seed);
        let mut walks = Vec::new();
        for _ in 0..self.config.num_walks {
            for node in graph.keys() {
                walks.push(self.random_walk(node, &graph, &mut rng));
            }
        }
        self.train_from_walks(&walks, &mut rng);
    }

    /// Generates simple co-occurrence based embeddings: the counts of the
    /// neighbours of an entity, each neighbour hashed to one signed
    /// component, normalised. The cosine of two vectors estimates that of
    /// the two rows of the co-occurrence matrix.
    pub fn train_cooccurrence(&mut self, triples: &[Triple]) {
        let dimension = self.config.dimension;
        if dimension == 0 {
            return;
        }
        for (entity, neighbours) in Self::build_graph(triples) {
            let mut embedding = vec![0.0; dimension];
            for neighbour in &neighbours {
                let (component, sign) = signed_component(neighbour, dimension);
                embedding[component] += sign;
            }
            let norm = embedding.iter().map(|x| x * x).sum::<f64>().sqrt();
            if norm > 0.0 {
                embedding.iter_mut().for_each(|value| *value /= norm);
            }
            self.entity_embeddings.insert(entity, embedding);
        }
    }

    /// Gets the embedding for an entity.
    pub fn get_entity_embedding(&self, entity: &str) -> Option<&Embedding> {
        self.entity_embeddings.get(entity)
    }

    /// Gets the embedding for a relation.
    pub fn get_relation_embedding(&self, relation: &str) -> Option<&Embedding> {
        self.relation_embeddings.get(relation)
    }

    /// Calculates cosine similarity between two entities.
    pub fn entity_similarity(&self, entity1: &str, entity2: &str) -> Option<f64> {
        let emb1 = self.get_entity_embedding(entity1)?;
        let emb2 = self.get_entity_embedding(entity2)?;
        Some(cosine_similarity(emb1, emb2))
    }

    /// Finds the k most similar entities to a given entity.
    pub fn find_similar_entities(&self, entity: &str, k: usize) -> Vec<(String, f64)> {
        let target_emb = match self.get_entity_embedding(entity) {
            Some(emb) => emb,
            None => return Vec::new(),
        };

        let mut similarities: Vec<(String, f64)> = self
            .entity_embeddings
            .iter()
            .filter(|(e, _)| *e != entity)
            .map(|(e, emb)| (e.clone(), cosine_similarity(target_emb, emb)))
            .collect();

        similarities.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        similarities.into_iter().take(k).collect()
    }

    /// Exports embeddings in a simple text format (entity/relation -> vector),
    /// ordered by name.
    pub fn export_embeddings(&self) -> String {
        let mut output = String::new();

        output.push_str("# Entity Embeddings\n");
        for (entity, emb) in sorted(&self.entity_embeddings) {
            output.push_str(&format!(
                "{}\t{}\n",
                entity,
                emb.iter()
                    .map(|v| format!("{:.6}", v))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }

        output.push_str("\n# Relation Embeddings\n");
        for (relation, emb) in sorted(&self.relation_embeddings) {
            output.push_str(&format!(
                "{}\t{}\n",
                relation,
                emb.iter()
                    .map(|v| format!("{:.6}", v))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }

        output
    }

    // Private helper methods

    /// The neighbours of every entity, in both directions.
    fn build_graph(triples: &[Triple]) -> BTreeMap<String, Vec<String>> {
        let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for triple in triples {
            if let Some(object) = entity_of(&triple.object) {
                graph
                    .entry(triple.subject.clone())
                    .or_default()
                    .push(object.clone());
                graph
                    .entry(object)
                    .or_default()
                    .push(triple.subject.clone());
            }
        }
        graph
    }

    fn random_walk<'g>(
        &self,
        start: &'g str,
        graph: &'g BTreeMap<String, Vec<String>>,
        rng: &mut SimRng,
    ) -> Vec<&'g str> {
        let mut walk = vec![start];
        let mut current = start;
        for _ in 1..self.config.walk_length {
            let Some(next) = graph.get(current).and_then(|near| rng.choose(near)) else {
                break;
            };
            current = next;
            walk.push(current);
        }
        walk
    }

    /// Skip-gram with negative sampling. Wrong examples are drawn from the
    /// words of the walks, that is, by frequency.
    fn train_from_walks(&mut self, walks: &[Vec<&str>], rng: &mut SimRng) {
        let mut numbers: BTreeMap<&str, usize> = walks.iter().flatten().map(|n| (*n, 0)).collect();
        for (number, slot) in numbers.values_mut().enumerate() {
            *slot = number;
        }
        let walks: Vec<Vec<usize>> = walks
            .iter()
            .map(|walk| {
                walk.iter()
                    .filter_map(|n| numbers.get(n).copied())
                    .collect()
            })
            .collect();
        let occurrences: Vec<usize> = walks.iter().flatten().copied().collect();
        let dimension = self.config.dimension;
        let width = 1.0 / dimension.max(1) as f64;
        let mut entities: Vec<Embedding> = numbers
            .iter()
            .map(|_| {
                (0..dimension)
                    .map(|_| (rng.gen_f64() - 0.5) * width)
                    .collect()
            })
            .collect();
        let mut contexts: Vec<Embedding> = vec![vec![0.0; dimension]; numbers.len()];
        for walk in &walks {
            for (i, center) in walk.iter().enumerate() {
                let near = i.saturating_sub(WINDOW)..(i + WINDOW + 1).min(walk.len());
                for context in near.filter(|j| *j != i).map(|j| walk[j]) {
                    let mut examples = vec![(context, 1.0)];
                    for _ in 0..NEGATIVES {
                        examples.extend(
                            rng.choose(&occurrences)
                                .filter(|other| **other != context)
                                .map(|other| (*other, 0.0)),
                        );
                    }
                    let mut change = vec![0.0; dimension];
                    for (other, truth) in examples {
                        let product: f64 = entities[*center]
                            .iter()
                            .zip(&contexts[other])
                            .map(|(a, b)| a * b)
                            .sum();
                        let step =
                            self.config.learning_rate * (truth - 1.0 / (1.0 + (-product).exp()));
                        for d in 0..dimension {
                            change[d] += step * contexts[other][d];
                            contexts[other][d] += step * entities[*center][d];
                        }
                    }
                    for (value, change) in entities[*center].iter_mut().zip(change) {
                        *value += change;
                    }
                }
            }
        }
        for (name, embedding) in numbers.into_keys().zip(entities) {
            self.entity_embeddings.insert(name.to_string(), embedding);
        }
    }
}

fn sorted(embeddings: &HashMap<String, Embedding>) -> BTreeMap<&String, &Embedding> {
    embeddings.iter().collect()
}

/// The component of a vector a name is counted in, and the sign it has there,
/// so that names that share a component cancel out on average.
fn signed_component(name: &str, dimension: usize) -> (usize, f64) {
    let digest = legalis_crypto::hash::sha256(name.as_bytes());
    let mut number = 0u64;
    for byte in digest.as_bytes().iter().take(8) {
        number = (number << 8) | u64::from(*byte);
    }
    let sign = if number & 1 == 0 { 1.0 } else { -1.0 };
    let component = usize::try_from((number >> 1) % dimension.max(1) as u64).unwrap_or(0);
    (component, sign)
}

impl Default for EmbeddingGenerator {
    fn default() -> Self {
        Self::new()
    }
}

/// Calculates cosine similarity between two vectors.
pub fn cosine_similarity(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() {
        return 0.0;
    }

    let dot_product: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let norm_b: f64 = b.iter().map(|x| x * x).sum::<f64>().sqrt();

    if norm_a == 0.0 || norm_b == 0.0 {
        0.0
    } else {
        dot_product / (norm_a * norm_b)
    }
}

/// Calculates Euclidean distance between two vectors.
pub fn euclidean_distance(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() {
        return f64::INFINITY;
    }

    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RdfValue;

    fn sample_triples() -> Vec<Triple> {
        vec![
            Triple {
                subject: "ex:Alice".to_string(),
                predicate: "ex:knows".to_string(),
                object: RdfValue::Uri("ex:Bob".to_string()),
            },
            Triple {
                subject: "ex:Bob".to_string(),
                predicate: "ex:knows".to_string(),
                object: RdfValue::Uri("ex:Charlie".to_string()),
            },
            Triple {
                subject: "ex:Alice".to_string(),
                predicate: "ex:likes".to_string(),
                object: RdfValue::Uri("ex:Music".to_string()),
            },
        ]
    }

    #[test]
    fn test_embedding_config_default() {
        let config = EmbeddingConfig::default();
        assert_eq!(config.dimension, 100);
        assert_eq!(config.epochs, 100);
    }

    #[test]
    fn test_train_transe() {
        let mut generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            dimension: 10,
            learning_rate: 0.01,
            epochs: 10,
            ..Default::default()
        });
        let triples = sample_triples();
        generator.train_transe(&triples);

        // Should have embeddings for all entities
        assert!(generator.get_entity_embedding("ex:Alice").is_some());
        assert_eq!(
            generator.get_entity_embedding("ex:Alice").unwrap().len(),
            10
        );
    }

    #[test]
    fn test_train_cooccurrence() {
        let mut generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            dimension: 10,
            ..Default::default()
        });
        let triples = sample_triples();
        generator.train_cooccurrence(&triples);

        assert!(generator.get_entity_embedding("ex:Alice").is_some());
        assert!(generator.get_entity_embedding("ex:Bob").is_some());
    }

    #[test]
    fn test_entity_similarity() {
        let mut generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            dimension: 10,
            learning_rate: 0.01,
            epochs: 20,
            ..Default::default()
        });
        let triples = sample_triples();
        generator.train_transe(&triples);

        let similarity = generator.entity_similarity("ex:Alice", "ex:Bob");
        assert!(similarity.is_some());
        let sim_value = similarity.unwrap();
        assert!((-1.0..=1.0).contains(&sim_value));
    }

    #[test]
    fn test_find_similar_entities() {
        let mut generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            dimension: 10,
            epochs: 20,
            ..Default::default()
        });
        let triples = sample_triples();
        generator.train_transe(&triples);

        let similar = generator.find_similar_entities("ex:Alice", 2);
        assert!(similar.len() <= 2);
    }

    #[test]
    fn test_cosine_similarity() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![1.0, 0.0, 0.0];
        assert!((cosine_similarity(&a, &b) - 1.0).abs() < 1e-6);

        let c = vec![1.0, 0.0, 0.0];
        let d = vec![0.0, 1.0, 0.0];
        assert!((cosine_similarity(&c, &d) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn test_euclidean_distance() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![1.0, 0.0, 0.0];
        assert!((euclidean_distance(&a, &b) - 0.0).abs() < 1e-6);

        let c = vec![0.0, 0.0, 0.0];
        let d = vec![1.0, 1.0, 1.0];
        let expected = 3.0_f64.sqrt();
        assert!((euclidean_distance(&c, &d) - expected).abs() < 1e-6);
    }

    #[test]
    fn test_export_embeddings() {
        let mut generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            dimension: 5,
            epochs: 5,
            ..Default::default()
        });
        let triples = sample_triples();
        generator.train_transe(&triples);

        let export = generator.export_embeddings();
        assert!(export.contains("# Entity Embeddings"));
        assert!(export.contains("# Relation Embeddings"));
        assert!(export.contains("ex:Alice"));
    }

    #[test]
    fn test_random_walk() {
        let generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            walk_length: 5,
            ..Default::default()
        });
        let triples = sample_triples();
        let graph = EmbeddingGenerator::build_graph(&triples);

        let mut rng = SimRng::seed_from_u64(1);
        let walk = generator.random_walk("ex:Alice", &graph, &mut rng);
        assert!(walk.len() <= 5);
        assert_eq!(walk[0], "ex:Alice");
    }

    #[test]
    fn test_train_random_walk() {
        let mut generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            dimension: 10,
            walk_length: 5,
            num_walks: 5,
            epochs: 10,
            ..Default::default()
        });
        let triples = sample_triples();
        generator.train_random_walk(&triples);

        assert!(generator.get_entity_embedding("ex:Alice").is_some());
        assert_eq!(
            generator.get_entity_embedding("ex:Alice").unwrap().len(),
            10
        );
    }

    #[test]
    fn test_empty_triples() {
        let mut generator = EmbeddingGenerator::new();
        let triples: Vec<Triple> = Vec::new();
        generator.train_transe(&triples);

        assert_eq!(generator.entity_embeddings.len(), 0);
        assert_eq!(generator.relation_embeddings.len(), 0);
    }

    #[test]
    fn test_single_triple() {
        let mut generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            dimension: 10,
            epochs: 5,
            ..Default::default()
        });
        let triples = vec![Triple {
            subject: "ex:A".to_string(),
            predicate: "ex:rel".to_string(),
            object: RdfValue::Uri("ex:B".to_string()),
        }];
        generator.train_transe(&triples);

        assert_eq!(generator.entity_embeddings.len(), 2);
        assert_eq!(generator.relation_embeddings.len(), 1);
    }

    #[test]
    fn neighbours_with_the_same_letters_are_told_apart() {
        let link = |s: &str, o: &str| Triple {
            subject: s.to_string(),
            predicate: "ex:cites".to_string(),
            object: RdfValue::Uri(o.to_string()),
        };
        // 0.1.6 hashed the sum of the bytes of a neighbour's name, so "ab"
        // and "ba" were the same neighbour.
        let mut generator = EmbeddingGenerator::with_config(EmbeddingConfig {
            dimension: 64,
            ..Default::default()
        });
        generator.train_cooccurrence(&[link("one", "ab"), link("two", "ba")]);
        assert_ne!(
            generator.get_entity_embedding("one"),
            generator.get_entity_embedding("two")
        );
    }

    /// Two groups of entities, linked among themselves and by one link to
    /// each other.
    fn two_groups() -> Vec<Triple> {
        let link = |a: String, b: String| Triple {
            subject: a,
            predicate: "ex:cites".to_string(),
            object: RdfValue::Uri(b),
        };
        let mut triples = vec![link("a0".into(), "b0".into())];
        for group in ["a", "b"] {
            for i in 0..6 {
                for j in 0..i {
                    triples.push(link(format!("{group}{i}"), format!("{group}{j}")));
                }
            }
        }
        triples
    }

    #[test]
    fn neighbours_are_similar() {
        let config = EmbeddingConfig {
            dimension: 32,
            learning_rate: 0.1,
            walk_length: 10,
            num_walks: 40,
            ..Default::default()
        };
        for train in [
            EmbeddingGenerator::train_random_walk,
            EmbeddingGenerator::train_cooccurrence,
        ] {
            let mut generator = EmbeddingGenerator::with_config(config.clone()).with_seed(5);
            train(&mut generator, &two_groups());
            for i in 1..6 {
                let near = generator.find_similar_entities(&format!("a{i}"), 4);
                assert!(
                    near.iter().all(|(name, _)| name.starts_with('a')),
                    "{near:?}"
                );
            }
            let mut again = EmbeddingGenerator::with_config(config.clone()).with_seed(5);
            train(&mut again, &two_groups());
            assert_eq!(generator.export_embeddings(), again.export_embeddings());
        }
    }
}
