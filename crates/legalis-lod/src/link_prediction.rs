//! Embedding-based link prediction for legal knowledge graphs.
//!
//! This module provides functionality for predicting missing links in knowledge graphs
//! using embedding-based approaches: TransE, DistMult and ComplEx, trained on
//! the links of the graph against corrupted ones.

use crate::kge::{self, Model, Settings};
use crate::{LodError, LodResult, RdfValue, Triple};
use std::collections::HashMap;

/// An embedding vector.
pub type Embedding = Vec<f64>;

/// Predicted link with confidence score.
#[derive(Debug, Clone, PartialEq)]
pub struct PredictedLink {
    /// Subject entity
    pub subject: String,
    /// Relation
    pub relation: String,
    /// Object entity
    pub object: String,
    /// The score of the model, mapped to 0.0 to 1.0 by the logistic function.
    /// It ranks links; it is no probability. (TransE scores are negative
    /// distances, so theirs are at most 0.5.)
    pub score: f64,
}

impl PredictedLink {
    /// Converts to an RDF triple.
    pub fn to_triple(&self) -> Triple {
        Triple {
            subject: self.subject.clone(),
            predicate: self.relation.clone(),
            object: RdfValue::Uri(self.object.clone()),
        }
    }
}

/// Embedding-based link predictor.
pub struct EmbeddingLinkPredictor {
    /// Entity embeddings
    entity_embeddings: HashMap<String, Embedding>,
    /// Relation embeddings
    relation_embeddings: HashMap<String, Embedding>,
    /// Embedding dimension
    embedding_dim: usize,
    /// Scoring function
    scoring_fn: ScoringFunction,
}

/// How a predictor is trained.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TrainingConfig {
    /// Size of a gradient step.
    pub learning_rate: f64,
    /// How often all triples are gone through.
    pub epochs: usize,
    /// By how much TransE ranks a known triple before a corrupted one.
    pub margin: f64,
    /// Corrupted triples for each known one.
    pub negatives: usize,
    /// Seed of all random choices.
    pub seed: u64,
}

impl Default for TrainingConfig {
    fn default() -> Self {
        Self {
            learning_rate: 0.05,
            epochs: 100,
            margin: 1.0,
            negatives: 4,
            seed: 0,
        }
    }
}

/// Scoring function for link prediction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoringFunction {
    /// TransE: score = -||h + r - t||
    TransE,
    /// DistMult: score = <h, r, t> (element-wise product)
    DistMult,
    /// ComplEx: score = Re(<h, r, conj(t)>). The first half of a vector holds
    /// the real and the second half the imaginary parts.
    ComplEx,
}

impl ScoringFunction {
    fn model(self) -> Model {
        match self {
            Self::TransE => Model::TransE,
            Self::DistMult => Model::DistMult,
            Self::ComplEx => Model::ComplEx,
        }
    }
}

impl EmbeddingLinkPredictor {
    /// Creates a new embedding-based link predictor.
    pub fn new(embedding_dim: usize, scoring_fn: ScoringFunction) -> Self {
        Self {
            entity_embeddings: HashMap::new(),
            relation_embeddings: HashMap::new(),
            embedding_dim,
            scoring_fn,
        }
    }

    /// Trains embeddings on the links of an existing knowledge graph with the
    /// default [`TrainingConfig`]; see [`Self::train`].
    pub fn initialize_from_triples(&mut self, triples: &[Triple]) {
        self.fit(triples, &TrainingConfig::default());
    }

    /// Trains embeddings on the links of a knowledge graph. Triples with a
    /// literal as their object are no links and are passed over. Vectors of
    /// entities and relations that were known before are replaced.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the dimension or the number of
    /// corrupted triples is zero, the learning rate or margin is not a
    /// positive number, or the learning rate is so large that the vectors grow
    /// without bound. Earlier vectors are then kept.
    pub fn train(&mut self, triples: &[Triple], config: &TrainingConfig) -> LodResult<()> {
        let positive = |value: f64| value.is_finite() && value > 0.0;
        if self.embedding_dim == 0
            || config.negatives == 0
            || !positive(config.learning_rate)
            || !positive(config.margin)
        {
            return Err(LodError::SerializationError(format!(
                "training with {} dimensions and {config:?}",
                self.embedding_dim
            )));
        }
        if !self.fit(triples, config) {
            return Err(LodError::SerializationError(format!(
                "training diverged with the learning rate {}",
                config.learning_rate
            )));
        }
        Ok(())
    }

    /// Whether the training gave finite vectors; others are not taken over.
    fn fit(&mut self, triples: &[Triple], config: &TrainingConfig) -> bool {
        let trained = kge::train(
            triples,
            &Settings {
                model: self.scoring_fn.model(),
                dimension: self.embedding_dim,
                learning_rate: config.learning_rate,
                epochs: config.epochs,
                margin: config.margin,
                negatives: config.negatives,
                seed: config.seed,
            },
        );
        let finite = trained
            .entities
            .values()
            .chain(trained.relations.values())
            .flatten()
            .all(|value| value.is_finite());
        if finite {
            self.entity_embeddings.extend(trained.entities);
            self.relation_embeddings.extend(trained.relations);
        }
        finite
    }

    fn checked(&self, name: &str, embedding: Embedding) -> LodResult<Embedding> {
        if embedding.len() != self.embedding_dim {
            return Err(LodError::SerializationError(format!(
                "the embedding of {name} has {} components, not {}",
                embedding.len(),
                self.embedding_dim
            )));
        }
        if embedding.iter().any(|value| !value.is_finite()) {
            return Err(LodError::SerializationError(format!(
                "the embedding of {name} has a component that is not finite"
            )));
        }
        Ok(embedding)
    }

    /// Sets embedding for an entity.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the embedding has another
    /// dimension than the predictor or a component that is not finite.
    pub fn try_set_entity_embedding(
        &mut self,
        entity: impl Into<String>,
        embedding: Embedding,
    ) -> LodResult<()> {
        let entity = entity.into();
        let embedding = self.checked(&entity, embedding)?;
        self.entity_embeddings.insert(entity, embedding);
        Ok(())
    }

    /// Sets embedding for a relation.
    ///
    /// # Errors
    ///
    /// As [`Self::try_set_entity_embedding`].
    pub fn try_set_relation_embedding(
        &mut self,
        relation: impl Into<String>,
        embedding: Embedding,
    ) -> LodResult<()> {
        let relation = relation.into();
        let embedding = self.checked(&relation, embedding)?;
        self.relation_embeddings.insert(relation, embedding);
        Ok(())
    }

    /// Sets embedding for an entity; one that does not fit is not set.
    #[deprecated(
        since = "0.1.7",
        note = "an embedding that does not fit is dropped; use `try_set_entity_embedding`"
    )]
    pub fn set_entity_embedding(&mut self, entity: impl Into<String>, embedding: Embedding) {
        let _ = self.try_set_entity_embedding(entity, embedding);
    }

    /// Sets embedding for a relation; one that does not fit is not set.
    #[deprecated(
        since = "0.1.7",
        note = "an embedding that does not fit is dropped; use `try_set_relation_embedding`"
    )]
    pub fn set_relation_embedding(&mut self, relation: impl Into<String>, embedding: Embedding) {
        let _ = self.try_set_relation_embedding(relation, embedding);
    }

    /// Predicts the top-k most likely objects for a given (subject, relation) pair.
    pub fn predict_objects(&self, subject: &str, relation: &str, k: usize) -> Vec<PredictedLink> {
        let subject_emb = match self.entity_embeddings.get(subject) {
            Some(emb) => emb,
            None => return Vec::new(),
        };

        let relation_emb = match self.relation_embeddings.get(relation) {
            Some(emb) => emb,
            None => return Vec::new(),
        };

        // Score all possible objects
        let mut scores: Vec<(String, f64)> = self
            .entity_embeddings
            .iter()
            .filter(|(entity, _)| *entity != subject)
            .map(|(entity, obj_emb)| {
                let score = self.score_triple(subject_emb, relation_emb, obj_emb);
                (entity.clone(), score)
            })
            .collect();

        // Sort by score (descending)
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        // Return top-k
        scores
            .into_iter()
            .take(k)
            .map(|(object, score)| PredictedLink {
                subject: subject.to_string(),
                relation: relation.to_string(),
                object,
                score: self.normalize_score(score),
            })
            .collect()
    }

    /// Predicts the top-k most likely subjects for a given (relation, object) pair.
    pub fn predict_subjects(&self, relation: &str, object: &str, k: usize) -> Vec<PredictedLink> {
        let object_emb = match self.entity_embeddings.get(object) {
            Some(emb) => emb,
            None => return Vec::new(),
        };

        let relation_emb = match self.relation_embeddings.get(relation) {
            Some(emb) => emb,
            None => return Vec::new(),
        };

        // Score all possible subjects
        let mut scores: Vec<(String, f64)> = self
            .entity_embeddings
            .iter()
            .filter(|(entity, _)| *entity != object)
            .map(|(entity, subj_emb)| {
                let score = self.score_triple(subj_emb, relation_emb, object_emb);
                (entity.clone(), score)
            })
            .collect();

        // Sort by score (descending)
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        // Return top-k
        scores
            .into_iter()
            .take(k)
            .map(|(subject, score)| PredictedLink {
                subject,
                relation: relation.to_string(),
                object: object.to_string(),
                score: self.normalize_score(score),
            })
            .collect()
    }

    /// Scores a triple (subject, relation, object).
    fn score_triple(&self, subj_emb: &[f64], rel_emb: &[f64], obj_emb: &[f64]) -> f64 {
        kge::score(self.scoring_fn.model(), subj_emb, rel_emb, obj_emb)
    }

    fn normalize_score(&self, score: f64) -> f64 {
        // Normalize to [0, 1] range using sigmoid
        1.0 / (1.0 + (-score).exp())
    }

    /// Computes similarity between two entities based on their embeddings.
    pub fn entity_similarity(&self, entity1: &str, entity2: &str) -> Option<f64> {
        let emb1 = self.entity_embeddings.get(entity1)?;
        let emb2 = self.entity_embeddings.get(entity2)?;

        Some(self.cosine_similarity(emb1, emb2))
    }

    fn cosine_similarity(&self, a: &[f64], b: &[f64]) -> f64 {
        let dot: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
        let norm_a: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
        let norm_b: f64 = b.iter().map(|x| x * x).sum::<f64>().sqrt();

        if norm_a == 0.0 || norm_b == 0.0 {
            0.0
        } else {
            dot / (norm_a * norm_b)
        }
    }

    /// Finds the most similar entities to a given entity.
    pub fn find_similar_entities(&self, entity: &str, k: usize) -> Vec<(String, f64)> {
        let emb = match self.entity_embeddings.get(entity) {
            Some(e) => e,
            None => return Vec::new(),
        };

        let mut similarities: Vec<(String, f64)> = self
            .entity_embeddings
            .iter()
            .filter(|(e, _)| *e != entity)
            .map(|(e, other_emb)| (e.clone(), self.cosine_similarity(emb, other_emb)))
            .collect();

        similarities.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        similarities.truncate(k);
        similarities
    }

    /// Gets statistics about the predictor.
    pub fn stats(&self) -> LinkPredictorStats {
        LinkPredictorStats {
            num_entities: self.entity_embeddings.len(),
            num_relations: self.relation_embeddings.len(),
            embedding_dim: self.embedding_dim,
            scoring_function: self.scoring_fn,
        }
    }
}

/// Statistics about the link predictor.
#[derive(Debug, Clone)]
pub struct LinkPredictorStats {
    /// Number of entities with embeddings
    pub num_entities: usize,
    /// Number of relations with embeddings
    pub num_relations: usize,
    /// Embedding dimension
    pub embedding_dim: usize,
    /// Scoring function used
    pub scoring_function: ScoringFunction,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_predictor() -> EmbeddingLinkPredictor {
        let mut predictor = EmbeddingLinkPredictor::new(10, ScoringFunction::TransE);

        // Add some test embeddings
        predictor
            .try_set_entity_embedding("A", vec![0.1; 10])
            .unwrap();
        predictor
            .try_set_entity_embedding("B", vec![0.2; 10])
            .unwrap();
        predictor
            .try_set_entity_embedding("C", vec![0.3; 10])
            .unwrap();

        predictor
            .try_set_relation_embedding("r1", vec![0.15; 10])
            .unwrap();

        predictor
    }

    #[test]
    fn test_predictor_creation() {
        let predictor = EmbeddingLinkPredictor::new(10, ScoringFunction::TransE);
        assert_eq!(predictor.embedding_dim, 10);
        assert_eq!(predictor.scoring_fn, ScoringFunction::TransE);
    }

    #[test]
    fn test_set_embeddings() {
        let mut predictor = EmbeddingLinkPredictor::new(5, ScoringFunction::TransE);
        predictor
            .try_set_entity_embedding("test", vec![0.1, 0.2, 0.3, 0.4, 0.5])
            .unwrap();

        assert_eq!(predictor.entity_embeddings.len(), 1);
        assert!(predictor.entity_embeddings.contains_key("test"));
    }

    #[test]
    fn test_embedding_dimension_mismatch() {
        let mut predictor = EmbeddingLinkPredictor::new(5, ScoringFunction::TransE);
        assert!(
            predictor
                .try_set_entity_embedding("test", vec![0.1, 0.2])
                .is_err()
        );
        assert!(
            predictor
                .try_set_relation_embedding("test", vec![f64::NAN; 5])
                .is_err()
        );
        assert_eq!(predictor.stats().num_entities, 0);
        assert_eq!(predictor.stats().num_relations, 0);
    }

    #[test]
    fn test_predict_objects() {
        let predictor = create_test_predictor();
        let predictions = predictor.predict_objects("A", "r1", 2);

        assert_eq!(predictions.len(), 2);
        assert!(predictions.iter().all(|p| p.subject == "A"));
        assert!(predictions.iter().all(|p| p.relation == "r1"));
    }

    #[test]
    fn test_predict_subjects() {
        let predictor = create_test_predictor();
        let predictions = predictor.predict_subjects("r1", "C", 2);

        assert_eq!(predictions.len(), 2);
        assert!(predictions.iter().all(|p| p.object == "C"));
        assert!(predictions.iter().all(|p| p.relation == "r1"));
    }

    #[test]
    fn test_score_normalization() {
        let predictor = EmbeddingLinkPredictor::new(10, ScoringFunction::TransE);

        let score1 = predictor.normalize_score(0.0);
        assert!((score1 - 0.5).abs() < 0.01);

        let score2 = predictor.normalize_score(10.0);
        assert!(score2 > 0.9);

        let score3 = predictor.normalize_score(-10.0);
        assert!(score3 < 0.1);
    }

    #[test]
    fn test_entity_similarity() {
        let predictor = create_test_predictor();
        let sim = predictor.entity_similarity("A", "B");

        assert!(sim.is_some());
        let sim_val = sim.unwrap();
        assert!((-1.0..=1.0).contains(&sim_val));
    }

    #[test]
    fn test_cosine_similarity() {
        let predictor = EmbeddingLinkPredictor::new(3, ScoringFunction::TransE);

        let a = vec![1.0, 0.0, 0.0];
        let b = vec![1.0, 0.0, 0.0];
        let sim = predictor.cosine_similarity(&a, &b);
        assert!((sim - 1.0).abs() < 0.001);

        let c = vec![0.0, 1.0, 0.0];
        let sim2 = predictor.cosine_similarity(&a, &c);
        assert!(sim2.abs() < 0.001);
    }

    #[test]
    fn test_find_similar_entities() {
        let predictor = create_test_predictor();
        let similar = predictor.find_similar_entities("A", 2);

        assert_eq!(similar.len(), 2);
        assert!(similar.iter().all(|(e, _)| e != "A"));
    }

    #[test]
    fn test_initialize_from_triples() {
        let mut predictor = EmbeddingLinkPredictor::new(10, ScoringFunction::TransE);

        let triples = vec![
            Triple {
                subject: "E1".to_string(),
                predicate: "r1".to_string(),
                object: RdfValue::Uri("E2".to_string()),
            },
            Triple {
                subject: "E2".to_string(),
                predicate: "r2".to_string(),
                object: RdfValue::Uri("E3".to_string()),
            },
        ];

        predictor.initialize_from_triples(&triples);

        assert_eq!(predictor.entity_embeddings.len(), 3);
        assert_eq!(predictor.relation_embeddings.len(), 2);
    }

    #[test]
    fn test_predicted_link_to_triple() {
        let link = PredictedLink {
            subject: "A".to_string(),
            relation: "r1".to_string(),
            object: "B".to_string(),
            score: 0.9,
        };

        let triple = link.to_triple();
        assert_eq!(triple.subject, "A");
        assert_eq!(triple.predicate, "r1");
        assert!(matches!(triple.object, RdfValue::Uri(ref s) if s == "B"));
    }

    #[test]
    fn test_scoring_functions() {
        let score = |scoring_fn| {
            EmbeddingLinkPredictor::new(4, scoring_fn).score_triple(
                &[1.0, 2.0, 3.0, 4.0],
                &[0.5, 0.0, 1.0, 0.0],
                &[1.0, 1.0, 2.0, 0.0],
            )
        };
        // h + r - t = (0.5, 1, 2, 4)
        assert!((score(ScoringFunction::TransE) + 21.25_f64.sqrt()).abs() < 1e-12);
        assert!((score(ScoringFunction::DistMult) - 6.5).abs() < 1e-12);
        // Re((1 + 3i)(0.5 + i)(1 - 2i)) = Re((-2.5 + 2.5i)(1 - 2i)) = 2.5
        assert!((score(ScoringFunction::ComplEx) - 2.5).abs() < 1e-12);
    }

    #[test]
    fn a_missing_link_is_predicted() {
        // Every statute of a chapter is in the code of that chapter; one
        // such link is missing.
        let link = |s: String, p: &str, o: String| Triple {
            subject: s,
            predicate: p.to_string(),
            object: RdfValue::Uri(o),
        };
        let mut triples = Vec::new();
        for i in 0..40 {
            triples.push(link(format!("s{i}"), "inChapter", format!("ch{}", i % 8)));
            if i != 13 {
                triples.push(link(format!("s{i}"), "inCode", format!("code{}", i % 4)));
            }
        }
        let mut predictor = EmbeddingLinkPredictor::new(24, ScoringFunction::TransE);
        predictor.initialize_from_triples(&triples);
        let best = predictor.predict_objects("s13", "inCode", 1);
        assert_eq!(best[0].object, "code1");
        let none = TrainingConfig {
            negatives: 0,
            ..Default::default()
        };
        assert!(predictor.train(&triples, &none).is_err());
        let wild = TrainingConfig {
            learning_rate: 1e200,
            ..Default::default()
        };
        let mut bilinear = EmbeddingLinkPredictor::new(24, ScoringFunction::ComplEx);
        assert!(bilinear.train(&triples, &wild).is_err());
        assert_eq!(bilinear.stats().num_entities, 0);
    }

    #[test]
    fn test_stats() {
        let predictor = create_test_predictor();
        let stats = predictor.stats();

        assert_eq!(stats.num_entities, 3);
        assert_eq!(stats.num_relations, 1);
        assert_eq!(stats.embedding_dim, 10);
        assert_eq!(stats.scoring_function, ScoringFunction::TransE);
    }

    #[test]
    fn test_empty_predictions() {
        let predictor = EmbeddingLinkPredictor::new(10, ScoringFunction::TransE);

        // No embeddings, should return empty
        let predictions = predictor.predict_objects("unknown", "r1", 5);
        assert!(predictions.is_empty());
    }

    #[test]
    fn test_prediction_scores_normalized() {
        let predictor = create_test_predictor();
        let predictions = predictor.predict_objects("A", "r1", 2);

        for pred in &predictions {
            assert!(pred.score >= 0.0 && pred.score <= 1.0);
        }
    }

    #[test]
    fn test_predictions_sorted() {
        let predictor = create_test_predictor();
        let predictions = predictor.predict_objects("A", "r1", 2);

        // Scores should be in descending order
        for i in 0..predictions.len() - 1 {
            assert!(predictions[i].score >= predictions[i + 1].score);
        }
    }
}
