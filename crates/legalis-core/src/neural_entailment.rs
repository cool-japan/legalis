//! Neural legal entailment for automated reasoning.
//!
//! This module provides neural network-based legal entailment checking, determining
//! whether one legal statement logically entails another. This enables automated
//! legal reasoning, statute implication detection, and fact-to-conclusion inference.
//!
//! ## Features
//!
//! - **Neural Backend Abstraction**: Trait-based design for any ML framework
//! - **Entailment Classification**: Entails, Contradicts, or Neutral
//! - **Confidence Scoring**: Probabilistic outputs for uncertainty quantification
//! - **Batch Processing**: Efficient batch entailment checking
//! - **Embedding Support**: Vector embeddings for legal text
//!
//! ## Example
//!
//! ```
//! use legalis_core::neural_entailment::{EntailmentChecker, EntailmentLabel};
//!
//! let checker = EntailmentChecker::new();
//!
//! // Check if premise entails hypothesis
//! let premise = "All persons over 18 may vote";
//! let hypothesis = "A 25-year-old may vote";
//!
//! // Without a backend there is no model to ask, so the answer is an error,
//! // never a guess.
//! assert!(checker.check_entailment(premise, hypothesis).is_err());
//! ```
//!
//! ## Backends
//!
//! This crate contains no neural network. A model is plugged in through
//! [`NeuralBackend`]; [`command::CommandBackend`] runs a user-configured
//! executable (for instance a script around an NLI model) that speaks a
//! small JSON protocol, and reports `NotConfigured` when no executable is
//! given.

use std::collections::{HashMap, VecDeque};

pub mod command;

/// Neural entailment backend trait.
///
/// Implementors can use PyTorch, TensorFlow, ONNX, or other ML frameworks.
pub trait NeuralBackend: Send + Sync {
    /// Predicts entailment between premise and hypothesis.
    fn predict_entailment(
        &self,
        premise: &str,
        hypothesis: &str,
    ) -> Result<EntailmentPrediction, NeuralError>;

    /// Batch predicts entailment for multiple premise-hypothesis pairs.
    fn batch_predict(
        &self,
        pairs: &[(String, String)],
    ) -> Result<Vec<EntailmentPrediction>, NeuralError>;

    /// Generates embeddings for legal text.
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, NeuralError>;

    /// Returns the name of the neural backend.
    fn backend_name(&self) -> &str;

    /// Returns whether the backend is loaded and ready.
    fn is_ready(&self) -> bool;
}

/// Entailment prediction result.
#[derive(Debug, Clone, PartialEq)]
pub struct EntailmentPrediction {
    /// The predicted entailment label
    pub label: EntailmentLabel,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Probability distribution over labels
    pub probabilities: HashMap<EntailmentLabel, f64>,
}

impl EntailmentPrediction {
    /// Creates a new entailment prediction.
    pub fn new(label: EntailmentLabel, confidence: f64) -> Self {
        let mut probabilities = HashMap::new();
        probabilities.insert(label, confidence);

        Self {
            label,
            confidence,
            probabilities,
        }
    }

    /// Returns whether the prediction has high confidence (>= 0.8).
    pub fn is_high_confidence(&self) -> bool {
        self.confidence >= 0.8
    }

    /// Returns the probability for a specific label.
    pub fn probability(&self, label: &EntailmentLabel) -> f64 {
        self.probabilities.get(label).copied().unwrap_or(0.0)
    }
}

/// Entailment labels following NLI (Natural Language Inference) standard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntailmentLabel {
    /// Premise entails the hypothesis
    Entails,
    /// Premise contradicts the hypothesis
    Contradicts,
    /// Neither entailment nor contradiction
    Neutral,
}

impl std::fmt::Display for EntailmentLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EntailmentLabel::Entails => write!(f, "entails"),
            EntailmentLabel::Contradicts => write!(f, "contradicts"),
            EntailmentLabel::Neutral => write!(f, "neutral"),
        }
    }
}

/// Errors that can occur in neural entailment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeuralError {
    /// Neural backend not initialized
    BackendNotReady,
    /// Model loading failed
    ModelLoadError(String),
    /// Inference failed
    InferenceError(String),
    /// Input validation failed
    InvalidInput(String),
    /// Embedding generation failed
    EmbeddingError(String),
}

impl std::fmt::Display for NeuralError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NeuralError::BackendNotReady => write!(f, "Neural backend not ready"),
            NeuralError::ModelLoadError(msg) => write!(f, "Model load error: {}", msg),
            NeuralError::InferenceError(msg) => write!(f, "Inference error: {}", msg),
            NeuralError::InvalidInput(msg) => write!(f, "Invalid input: {}", msg),
            NeuralError::EmbeddingError(msg) => write!(f, "Embedding error: {}", msg),
        }
    }
}

impl std::error::Error for NeuralError {}

/// Entailment checker using neural models.
///
/// # Example
///
/// ```
/// use legalis_core::neural_entailment::EntailmentChecker;
///
/// let checker = EntailmentChecker::new();
/// assert!(!checker.is_ready()); // No backend loaded
/// assert_eq!(checker.cache_size(), 0);
/// ```
pub struct EntailmentChecker {
    /// Optional neural backend
    backend: Option<Box<dyn NeuralBackend>>,
    /// Prediction cache
    cache: HashMap<(String, String), EntailmentPrediction>,
    /// Insertion order of the cache keys (oldest first), for eviction
    cache_order: VecDeque<(String, String)>,
    /// Maximum number of cached predictions
    cache_capacity: usize,
    /// Statistics
    stats: EntailmentStats,
}

/// Default number of predictions kept by [`EntailmentChecker`].
pub const DEFAULT_CACHE_CAPACITY: usize = 10_000;

impl EntailmentChecker {
    /// Creates a new entailment checker.
    pub fn new() -> Self {
        Self {
            backend: None,
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cache_capacity: DEFAULT_CACHE_CAPACITY,
            stats: EntailmentStats::new(),
        }
    }

    /// Sets the neural backend.
    pub fn with_backend(mut self, backend: Box<dyn NeuralBackend>) -> Self {
        self.backend = Some(backend);
        self
    }

    /// Sets the number of predictions kept (the oldest is dropped first); 0
    /// disables caching.
    #[must_use]
    pub fn with_cache_capacity(mut self, capacity: usize) -> Self {
        self.cache_capacity = capacity;
        while self.cache.len() > capacity {
            self.evict_oldest();
        }
        self
    }

    fn evict_oldest(&mut self) {
        if let Some(key) = self.cache_order.pop_front() {
            self.cache.remove(&key);
        }
    }

    fn validated(prediction: EntailmentPrediction) -> Result<EntailmentPrediction, NeuralError> {
        let unit = |p: f64| p.is_finite() && (0.0..=1.0).contains(&p);
        if !unit(prediction.confidence) || !prediction.probabilities.values().copied().all(unit) {
            return Err(NeuralError::InferenceError(format!(
                "backend returned probabilities outside [0, 1] (confidence {})",
                prediction.confidence
            )));
        }
        Ok(prediction)
    }

    fn require_backend(&self) -> Result<&dyn NeuralBackend, NeuralError> {
        match self.backend.as_deref() {
            Some(backend) if backend.is_ready() => Ok(backend),
            _ => Err(NeuralError::BackendNotReady),
        }
    }

    fn require_texts(premise: &str, hypothesis: &str) -> Result<(), NeuralError> {
        if premise.trim().is_empty() || hypothesis.trim().is_empty() {
            return Err(NeuralError::InvalidInput(
                "premise and hypothesis must not be empty".to_string(),
            ));
        }
        Ok(())
    }

    /// Checks if premise entails hypothesis, without recording anything.
    ///
    /// A cached prediction is returned; otherwise the backend is asked. The
    /// answer is not cached and the statistics are not updated, because this
    /// method takes `&self`; use [`Self::check_entailment_cached`] for that.
    ///
    /// # Errors
    ///
    /// [`NeuralError::BackendNotReady`] without a ready backend,
    /// [`NeuralError::InvalidInput`] for an empty text, and whatever the
    /// backend reports ([`NeuralError::InferenceError`] also for
    /// probabilities outside `[0, 1]`).
    pub fn check_entailment(
        &self,
        premise: &str,
        hypothesis: &str,
    ) -> Result<EntailmentPrediction, NeuralError> {
        let key = (premise.to_string(), hypothesis.to_string());
        if let Some(cached) = self.cache.get(&key) {
            return Ok(cached.clone());
        }
        Self::require_texts(premise, hypothesis)?;
        let backend = self.require_backend()?;
        Self::validated(backend.predict_entailment(premise, hypothesis)?)
    }

    fn record(&mut self, prediction: &EntailmentPrediction) {
        self.stats.total_checks += 1;
        match prediction.label {
            EntailmentLabel::Entails => self.stats.entails_count += 1,
            EntailmentLabel::Contradicts => self.stats.contradicts_count += 1,
            EntailmentLabel::Neutral => self.stats.neutral_count += 1,
        }
    }

    fn remember(&mut self, key: (String, String), prediction: &EntailmentPrediction) {
        if self.cache_capacity == 0 || self.cache.contains_key(&key) {
            return;
        }
        while self.cache.len() >= self.cache_capacity {
            self.evict_oldest();
        }
        self.cache_order.push_back(key.clone());
        self.cache.insert(key, prediction.clone());
    }

    /// Like [`Self::check_entailment`], and counts the check in the
    /// statistics (a hit or a miss of the cache, the predicted label) and
    /// caches a backend answer. Failed checks are not counted.
    ///
    /// # Errors
    ///
    /// As [`Self::check_entailment`].
    pub fn check_entailment_cached(
        &mut self,
        premise: &str,
        hypothesis: &str,
    ) -> Result<EntailmentPrediction, NeuralError> {
        let key = (premise.to_string(), hypothesis.to_string());
        if let Some(cached) = self.cache.get(&key).cloned() {
            self.stats.cache_hits += 1;
            self.record(&cached);
            return Ok(cached);
        }
        let prediction = self.check_entailment(premise, hypothesis)?;
        self.stats.cache_misses += 1;
        self.record(&prediction);
        self.remember(key, &prediction);
        Ok(prediction)
    }

    /// Checks many pairs; cached pairs are answered from the cache and the
    /// others are sent to the backend in one batch. The result has one
    /// prediction per pair, in order. Nothing is recorded when the batch
    /// fails.
    ///
    /// # Errors
    ///
    /// As [`Self::check_entailment`]; also [`NeuralError::InferenceError`]
    /// when the backend returns a different number of predictions than
    /// pairs.
    pub fn check_batch(
        &mut self,
        pairs: &[(String, String)],
    ) -> Result<Vec<EntailmentPrediction>, NeuralError> {
        for (premise, hypothesis) in pairs {
            Self::require_texts(premise, hypothesis)?;
        }
        let missing: Vec<(String, String)> = pairs
            .iter()
            .filter(|p| !self.cache.contains_key(*p))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut fresh: HashMap<(String, String), EntailmentPrediction> = HashMap::new();
        if !missing.is_empty() {
            let backend = self.require_backend()?;
            let predictions = backend.batch_predict(&missing)?;
            if predictions.len() != missing.len() {
                return Err(NeuralError::InferenceError(format!(
                    "backend returned {} predictions for {} pairs",
                    predictions.len(),
                    missing.len()
                )));
            }
            for (pair, prediction) in missing.into_iter().zip(predictions) {
                fresh.insert(pair, Self::validated(prediction)?);
            }
        }
        let mut out = Vec::with_capacity(pairs.len());
        for pair in pairs {
            if let Some(cached) = self.cache.get(pair).cloned() {
                self.stats.cache_hits += 1;
                self.record(&cached);
                out.push(cached);
            } else if let Some(prediction) = fresh.get(pair).cloned() {
                self.stats.cache_misses += 1;
                self.record(&prediction);
                self.remember(pair.clone(), &prediction);
                out.push(prediction);
            } else {
                return Err(NeuralError::InferenceError(
                    "internal: pair neither cached nor predicted".to_string(),
                ));
            }
        }
        Ok(out)
    }

    /// The embedding of `text` from the backend.
    ///
    /// # Errors
    ///
    /// [`NeuralError::BackendNotReady`] without a ready backend, otherwise
    /// the backend's error; [`NeuralError::EmbeddingError`] for an empty or
    /// non-finite embedding.
    pub fn embed(&self, text: &str) -> Result<Vec<f32>, NeuralError> {
        let embedding = self.require_backend()?.embed_text(text)?;
        if embedding.is_empty() || embedding.iter().any(|x| !x.is_finite()) {
            return Err(NeuralError::EmbeddingError(
                "backend returned an empty or non-finite embedding".to_string(),
            ));
        }
        Ok(embedding)
    }

    /// Returns whether the checker is ready (backend loaded).
    pub fn is_ready(&self) -> bool {
        self.backend.as_ref().is_some_and(|b| b.is_ready())
    }

    /// Returns the number of cached predictions.
    pub fn cache_size(&self) -> usize {
        self.cache.len()
    }

    /// Clears the prediction cache.
    pub fn clear_cache(&mut self) {
        self.cache.clear();
        self.cache_order.clear();
    }

    /// Returns entailment statistics (updated by
    /// [`Self::check_entailment_cached`] and [`Self::check_batch`]).
    pub fn stats(&self) -> &EntailmentStats {
        &self.stats
    }
}

impl Default for EntailmentChecker {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics for neural entailment checking.
#[derive(Debug, Clone, Default)]
pub struct EntailmentStats {
    /// Total number of entailment checks
    pub total_checks: u64,
    /// Number of entailment predictions
    pub entails_count: u64,
    /// Number of contradiction predictions
    pub contradicts_count: u64,
    /// Number of neutral predictions
    pub neutral_count: u64,
    /// Number of cache hits
    pub cache_hits: u64,
    /// Number of cache misses
    pub cache_misses: u64,
}

impl EntailmentStats {
    /// Creates new entailment statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the cache hit rate (0.0 to 1.0).
    pub fn cache_hit_rate(&self) -> f64 {
        let total = self.cache_hits + self.cache_misses;
        if total == 0 {
            0.0
        } else {
            self.cache_hits as f64 / total as f64
        }
    }

    /// Returns the percentage of entailment predictions.
    pub fn entailment_rate(&self) -> f64 {
        if self.total_checks == 0 {
            0.0
        } else {
            self.entails_count as f64 / self.total_checks as f64
        }
    }

    /// Returns the percentage of contradiction predictions.
    pub fn contradiction_rate(&self) -> f64 {
        if self.total_checks == 0 {
            0.0
        } else {
            self.contradicts_count as f64 / self.total_checks as f64
        }
    }
}

/// Training example for fine-tuning entailment models.
#[derive(Debug, Clone)]
pub struct EntailmentExample {
    /// Premise text
    pub premise: String,
    /// Hypothesis text
    pub hypothesis: String,
    /// True label
    pub label: EntailmentLabel,
    /// Optional metadata
    pub metadata: HashMap<String, String>,
}

impl EntailmentExample {
    /// Creates a new training example.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::neural_entailment::{EntailmentExample, EntailmentLabel};
    ///
    /// let example = EntailmentExample::new(
    ///     "All citizens may vote".to_string(),
    ///     "John is a citizen, so he may vote".to_string(),
    ///     EntailmentLabel::Entails,
    /// );
    ///
    /// assert_eq!(example.label, EntailmentLabel::Entails);
    /// ```
    pub fn new(premise: String, hypothesis: String, label: EntailmentLabel) -> Self {
        Self {
            premise,
            hypothesis,
            label,
            metadata: HashMap::new(),
        }
    }

    /// Adds metadata to the example.
    pub fn with_metadata(mut self, key: String, value: String) -> Self {
        self.metadata.insert(key, value);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_entailment_prediction() {
        let pred = EntailmentPrediction::new(EntailmentLabel::Entails, 0.9);
        assert_eq!(pred.label, EntailmentLabel::Entails);
        assert_eq!(pred.confidence, 0.9);
        assert!(pred.is_high_confidence());
    }

    #[test]
    fn test_entailment_label_display() {
        assert_eq!(format!("{}", EntailmentLabel::Entails), "entails");
        assert_eq!(format!("{}", EntailmentLabel::Contradicts), "contradicts");
        assert_eq!(format!("{}", EntailmentLabel::Neutral), "neutral");
    }

    #[test]
    fn test_neural_error_display() {
        let err = NeuralError::BackendNotReady;
        assert_eq!(format!("{}", err), "Neural backend not ready");

        let err = NeuralError::ModelLoadError("Failed to load".to_string());
        assert_eq!(format!("{}", err), "Model load error: Failed to load");
    }

    #[test]
    fn test_entailment_checker() {
        let checker = EntailmentChecker::new();
        assert!(!checker.is_ready());
        assert_eq!(checker.cache_size(), 0);
    }

    #[test]
    fn test_entailment_stats() {
        let mut stats = EntailmentStats::new();
        stats.total_checks = 100;
        stats.entails_count = 40;
        stats.contradicts_count = 30;
        stats.neutral_count = 30;
        stats.cache_hits = 80;
        stats.cache_misses = 20;

        assert_eq!(stats.cache_hit_rate(), 0.8);
        assert_eq!(stats.entailment_rate(), 0.4);
        assert_eq!(stats.contradiction_rate(), 0.3);
    }

    #[test]
    fn test_entailment_example() {
        let example = EntailmentExample::new(
            "All dogs are animals".to_string(),
            "Fido is a dog, so Fido is an animal".to_string(),
            EntailmentLabel::Entails,
        );

        assert_eq!(example.label, EntailmentLabel::Entails);
        assert!(example.premise.contains("dogs"));
        assert!(example.hypothesis.contains("Fido"));
    }

    #[test]
    fn test_prediction_probability() {
        let mut pred = EntailmentPrediction::new(EntailmentLabel::Entails, 0.85);
        pred.probabilities.insert(EntailmentLabel::Neutral, 0.10);
        pred.probabilities
            .insert(EntailmentLabel::Contradicts, 0.05);

        assert_eq!(pred.probability(&EntailmentLabel::Entails), 0.85);
        assert_eq!(pred.probability(&EntailmentLabel::Neutral), 0.10);
    }
}

#[cfg(test)]
mod behaviour_tests;
