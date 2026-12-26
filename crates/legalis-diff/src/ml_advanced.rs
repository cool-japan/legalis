//! Advanced machine learning model integration for diff analysis.
//!
//! This module provides advanced ML capabilities including:
//! - Custom ML model training from diff history
//! - Transfer learning for domain-specific diffs
//! - Automated model retraining pipeline
//! - Model versioning and rollback
//! - A/B testing for ML predictions
//!
//! # Examples
//!
//! ```
//! use legalis_diff::ml_advanced::{ModelRegistry, ModelConfig};
//!
//! let registry = ModelRegistry::new();
//! let config = ModelConfig::default();
//! ```

use crate::ml::{DiffMLModel, LabeledDiff};
use crate::service_error::{ServiceError, ServiceResult};
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::sim_rng::SimRng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

mod ab;
mod training;

pub use ab::{ABArm, ABTestManager};
pub(crate) use training::classify as classify_fitted;
pub(crate) use training::train as train_classifier;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn taken(id: &str) -> ServiceError {
    ServiceError::invalid(format!("the registry has a version {id:?} already"))
}

/// Share held back to measure a retrained model when the configuration holds
/// back none.
const TEST_SHARE: f64 = 0.2;

/// Configuration for ML model training.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    /// Learning rate for training
    pub learning_rate: f64,
    /// Number of training epochs
    pub epochs: usize,
    /// Batch size for training
    pub batch_size: usize,
    /// Validation split ratio (0.0-1.0)
    pub validation_split: f64,
    /// Enable transfer learning
    pub enable_transfer_learning: bool,
    /// Base model for transfer learning
    pub base_model_id: Option<String>,
    /// Early stopping patience
    pub early_stopping_patience: usize,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            learning_rate: 0.001,
            epochs: 100,
            batch_size: 32,
            validation_split: 0.2,
            enable_transfer_learning: false,
            base_model_id: None,
            early_stopping_patience: 10,
        }
    }
}

/// Training history for a model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingHistory {
    /// Epoch number
    pub epoch: usize,
    /// Training loss
    pub train_loss: f64,
    /// Validation loss
    #[serde(deserialize_with = "crate::semantic::number_or_null")]
    pub val_loss: f64,
    /// Training accuracy
    pub train_accuracy: f64,
    /// Validation accuracy
    #[serde(deserialize_with = "crate::semantic::number_or_null")]
    pub val_accuracy: f64,
    /// Timestamp
    pub timestamp: String,
}

/// Model version information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelVersion {
    /// Version ID
    pub id: String,
    /// Model data
    pub model: DiffMLModel,
    /// Training configuration used
    pub config: ModelConfig,
    /// Training history
    pub history: Vec<TrainingHistory>,
    /// Performance metrics
    pub metrics: PerformanceMetrics,
    /// Creation timestamp
    pub created_at: String,
    /// Whether this is the active version
    pub is_active: bool,
}

/// Performance metrics for a model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceMetrics {
    /// Accuracy on test set
    pub accuracy: f64,
    /// Precision
    pub precision: f64,
    /// Recall
    pub recall: f64,
    /// F1 score
    pub f1_score: f64,
    /// Area under ROC curve
    #[serde(deserialize_with = "crate::semantic::number_or_null")]
    pub auc_roc: f64,
}

impl Default for PerformanceMetrics {
    fn default() -> Self {
        Self {
            accuracy: 0.0,
            precision: 0.0,
            recall: 0.0,
            f1_score: 0.0,
            auc_roc: 0.0,
        }
    }
}

/// A/B test configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ABTestConfig {
    /// Test ID
    pub id: String,
    /// Model A version ID
    pub model_a_id: String,
    /// Model B version ID
    pub model_b_id: String,
    /// Traffic split (0.0-1.0) for model A
    pub traffic_split: f64,
    /// Start time
    pub start_time: String,
    /// End time
    pub end_time: Option<String>,
    /// Whether the test is active
    pub is_active: bool,
}

/// A/B test results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ABTestResults {
    /// Test ID
    pub test_id: String,
    /// Model A metrics
    pub model_a_metrics: PerformanceMetrics,
    /// Model B metrics
    pub model_b_metrics: PerformanceMetrics,
    /// Number of samples for model A
    pub model_a_samples: usize,
    /// Number of samples for model B
    pub model_b_samples: usize,
    /// Statistical significance p-value
    pub p_value: f64,
    /// Winner (A or B, or None if no significant difference)
    pub winner: Option<String>,
}

/// Model registry for managing multiple model versions.
///
/// # Examples
///
/// ```
/// use legalis_diff::ml_advanced::ModelRegistry;
///
/// let registry = ModelRegistry::new();
/// assert_eq!(registry.list_versions().len(), 0);
/// ```
#[derive(Clone)]
pub struct ModelRegistry {
    versions: Arc<Mutex<HashMap<String, ModelVersion>>>,
    active_version_id: Arc<Mutex<Option<String>>>,
    ab_tests: Arc<Mutex<HashMap<String, ABTestConfig>>>,
}

impl Default for ModelRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelRegistry {
    /// Creates a new model registry.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::ModelRegistry;
    ///
    /// let registry = ModelRegistry::new();
    /// ```
    pub fn new() -> Self {
        Self {
            versions: Arc::new(Mutex::new(HashMap::new())),
            active_version_id: Arc::new(Mutex::new(None)),
            ab_tests: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Registers a new model version.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelRegistry, ModelVersion, ModelConfig, PerformanceMetrics};
    /// use legalis_diff::ml::DiffMLModel;
    ///
    /// let registry = ModelRegistry::new();
    /// let version = ModelVersion {
    ///     id: "v1.0".to_string(),
    ///     model: DiffMLModel::new("1.0"),
    ///     config: ModelConfig::default(),
    ///     history: Vec::new(),
    ///     metrics: PerformanceMetrics::default(),
    ///     created_at: "2024-01-01T00:00:00Z".to_string(),
    ///     is_active: false,
    /// };
    ///
    /// registry.register_version(version);
    /// assert_eq!(registry.list_versions().len(), 1);
    /// ```
    pub fn register_version(&self, version: ModelVersion) {
        let version_id = version.id.clone();
        let is_active = version.is_active;

        self.versions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(version_id.clone(), version);

        if is_active {
            *lock(&self.active_version_id) = Some(version_id);
        }
    }

    /// Registers a version unless its id is taken.
    fn register_new(&self, version: ModelVersion) -> ServiceResult<()> {
        let mut versions = lock(&self.versions);
        if versions.contains_key(&version.id) {
            return Err(taken(&version.id));
        }
        versions.insert(version.id.clone(), version);
        Ok(())
    }

    /// Gets a model version by ID.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelRegistry, ModelVersion, ModelConfig, PerformanceMetrics};
    /// use legalis_diff::ml::DiffMLModel;
    ///
    /// let registry = ModelRegistry::new();
    /// let version = ModelVersion {
    ///     id: "v1.0".to_string(),
    ///     model: DiffMLModel::new("1.0"),
    ///     config: ModelConfig::default(),
    ///     history: Vec::new(),
    ///     metrics: PerformanceMetrics::default(),
    ///     created_at: "2024-01-01T00:00:00Z".to_string(),
    ///     is_active: false,
    /// };
    ///
    /// registry.register_version(version);
    /// let retrieved = registry.get_version("v1.0");
    /// assert!(retrieved.is_some());
    /// ```
    pub fn get_version(&self, version_id: &str) -> Option<ModelVersion> {
        lock(&self.versions).get(version_id).cloned()
    }

    /// Gets the currently active model version.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelRegistry, ModelVersion, ModelConfig, PerformanceMetrics};
    /// use legalis_diff::ml::DiffMLModel;
    ///
    /// let registry = ModelRegistry::new();
    /// let version = ModelVersion {
    ///     id: "v1.0".to_string(),
    ///     model: DiffMLModel::new("1.0"),
    ///     config: ModelConfig::default(),
    ///     history: Vec::new(),
    ///     metrics: PerformanceMetrics::default(),
    ///     created_at: "2024-01-01T00:00:00Z".to_string(),
    ///     is_active: true,
    /// };
    ///
    /// registry.register_version(version);
    /// let active = registry.get_active_version();
    /// assert!(active.is_some());
    /// ```
    pub fn get_active_version(&self) -> Option<ModelVersion> {
        let active_id = lock(&self.active_version_id).clone()?;
        self.get_version(&active_id)
    }

    /// Activates a specific model version.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelRegistry, ModelVersion, ModelConfig, PerformanceMetrics};
    /// use legalis_diff::ml::DiffMLModel;
    ///
    /// let registry = ModelRegistry::new();
    /// let version = ModelVersion {
    ///     id: "v1.0".to_string(),
    ///     model: DiffMLModel::new("1.0"),
    ///     config: ModelConfig::default(),
    ///     history: Vec::new(),
    ///     metrics: PerformanceMetrics::default(),
    ///     created_at: "2024-01-01T00:00:00Z".to_string(),
    ///     is_active: false,
    /// };
    ///
    /// registry.register_version(version);
    /// registry.activate_version("v1.0");
    /// assert!(registry.get_active_version().is_some());
    /// ```
    pub fn activate_version(&self, version_id: &str) {
        let mut versions = lock(&self.versions);
        // An unknown id leaves the active version as it is.
        if !versions.contains_key(version_id) {
            return;
        }
        for (id, version) in versions.iter_mut() {
            version.is_active = id == version_id;
        }
        *lock(&self.active_version_id) = Some(version_id.to_string());
    }

    /// Rolls back to a previous model version.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelRegistry, ModelVersion, ModelConfig, PerformanceMetrics};
    /// use legalis_diff::ml::DiffMLModel;
    ///
    /// let registry = ModelRegistry::new();
    ///
    /// // Register version 1.0
    /// let v1 = ModelVersion {
    ///     id: "v1.0".to_string(),
    ///     model: DiffMLModel::new("1.0"),
    ///     config: ModelConfig::default(),
    ///     history: Vec::new(),
    ///     metrics: PerformanceMetrics::default(),
    ///     created_at: "2024-01-01T00:00:00Z".to_string(),
    ///     is_active: false,
    /// };
    /// registry.register_version(v1);
    ///
    /// // Register version 2.0 (active)
    /// let v2 = ModelVersion {
    ///     id: "v2.0".to_string(),
    ///     model: DiffMLModel::new("2.0"),
    ///     config: ModelConfig::default(),
    ///     history: Vec::new(),
    ///     metrics: PerformanceMetrics::default(),
    ///     created_at: "2024-02-01T00:00:00Z".to_string(),
    ///     is_active: true,
    /// };
    /// registry.register_version(v2);
    ///
    /// // Rollback to v1.0
    /// registry.rollback_to("v1.0");
    /// assert_eq!(registry.get_active_version().unwrap().id, "v1.0");
    /// ```
    pub fn rollback_to(&self, version_id: &str) {
        self.activate_version(version_id);
    }

    /// Lists all registered model versions.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelRegistry, ModelVersion, ModelConfig, PerformanceMetrics};
    /// use legalis_diff::ml::DiffMLModel;
    ///
    /// let registry = ModelRegistry::new();
    /// let version = ModelVersion {
    ///     id: "v1.0".to_string(),
    ///     model: DiffMLModel::new("1.0"),
    ///     config: ModelConfig::default(),
    ///     history: Vec::new(),
    ///     metrics: PerformanceMetrics::default(),
    ///     created_at: "2024-01-01T00:00:00Z".to_string(),
    ///     is_active: false,
    /// };
    ///
    /// registry.register_version(version);
    /// let versions = registry.list_versions();
    /// assert_eq!(versions.len(), 1);
    /// ```
    pub fn list_versions(&self) -> Vec<ModelVersion> {
        lock(&self.versions).values().cloned().collect()
    }

    /// Deletes a model version.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelRegistry, ModelVersion, ModelConfig, PerformanceMetrics};
    /// use legalis_diff::ml::DiffMLModel;
    ///
    /// let registry = ModelRegistry::new();
    /// let version = ModelVersion {
    ///     id: "v1.0".to_string(),
    ///     model: DiffMLModel::new("1.0"),
    ///     config: ModelConfig::default(),
    ///     history: Vec::new(),
    ///     metrics: PerformanceMetrics::default(),
    ///     created_at: "2024-01-01T00:00:00Z".to_string(),
    ///     is_active: false,
    /// };
    ///
    /// registry.register_version(version);
    /// registry.delete_version("v1.0");
    /// assert_eq!(registry.list_versions().len(), 0);
    /// ```
    pub fn delete_version(&self, version_id: &str) {
        lock(&self.versions).remove(version_id);

        // If this was the active version, clear the active version
        let active_id = lock(&self.active_version_id).clone();
        if active_id.as_deref() == Some(version_id) {
            *lock(&self.active_version_id) = None;
        }
    }
}

/// Model trainer for creating and training new models.
///
/// The trainer fits two logistic regressions (breaking; at least major) on the
/// features of the diffs, by mini-batch gradient descent with the learning
/// rate, batch size and number of epochs of the configuration. The share
/// `validation_split` is held back; after `early_stopping_patience` epochs
/// without a lower loss on it (0 to never stop early) the best weights are
/// kept. All numbers in the history are measured, and the same data, seed and
/// configuration give the same model.
///
/// # Examples
///
/// ```
/// use legalis_diff::ml_advanced::{ModelTrainer, ModelConfig};
///
/// let config = ModelConfig::default();
/// let trainer = ModelTrainer::new(config);
/// ```
pub struct ModelTrainer {
    config: ModelConfig,
    seed: u64,
    transfer_strength: f64,
}

impl ModelTrainer {
    /// Creates a new model trainer.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelTrainer, ModelConfig};
    ///
    /// let config = ModelConfig::default();
    /// let trainer = ModelTrainer::new(config);
    /// ```
    pub fn new(config: ModelConfig) -> Self {
        Self {
            config,
            seed: 0,
            transfer_strength: 0.1,
        }
    }

    /// Sets the seed of the splits and of the order of the examples.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Sets how strongly transfer learning pulls the weights towards those of
    /// the base model (L2 strength, 0.1 by default).
    #[must_use]
    pub fn with_transfer_strength(mut self, strength: f64) -> Self {
        self.transfer_strength = strength;
        self
    }

    fn fit(
        &self,
        version: &str,
        base: Option<&DiffMLModel>,
        training_data: &[LabeledDiff],
        clock: &dyn Clock,
    ) -> ServiceResult<(DiffMLModel, Vec<TrainingHistory>)> {
        let settings = training::Settings {
            config: &self.config,
            seed: self.seed,
            base: base.map(|model| (model, self.transfer_strength)),
        };
        training::fit(version, training_data, &settings, clock)
    }

    /// Trains a new model from scratch.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when the data lack examples of both
    /// classes (two of each with a validation split), the configuration is out
    /// of range or the descent diverges.
    pub fn try_train_from_scratch(
        &self,
        version: &str,
        training_data: &[LabeledDiff],
    ) -> ServiceResult<(DiffMLModel, Vec<TrainingHistory>)> {
        self.fit(version, None, training_data, &SystemClock)
    }

    /// Fine-tunes a base model on new data: starts from its coefficients, takes
    /// a tenth of the learning rate and is pulled towards them.
    ///
    /// # Errors
    ///
    /// Those of [`ModelTrainer::try_train_from_scratch`], and
    /// [`ServiceError::InvalidInput`] for a base model that has weights but no
    /// fitted coefficients (such as one that [`DiffMLModel::train`] could fit
    /// no classifier to, because its data had a single class).
    pub fn try_transfer_learn(
        &self,
        base_model: &DiffMLModel,
        training_data: &[LabeledDiff],
    ) -> ServiceResult<(DiffMLModel, Vec<TrainingHistory>)> {
        self.fit(
            &base_model.version,
            Some(base_model),
            training_data,
            &SystemClock,
        )
    }

    /// Trains a new model from scratch. Where
    /// [`ModelTrainer::try_train_from_scratch`] would fail, the result is an
    /// untrained model and an empty history.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{ModelTrainer, ModelConfig};
    /// use legalis_diff::ml::LabeledDiff;
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::diff;
    ///
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let mut revoked = old.clone();
    /// revoked.effect = Effect::new(EffectType::Revoke, "Gone");
    /// let data: Vec<LabeledDiff> = (0..20)
    ///     .map(|i| LabeledDiff {
    ///         diff: diff(&old, if i % 2 == 0 { &revoked } else { &old }).unwrap(),
    ///         is_breaking: i % 2 == 0,
    ///         is_major: false,
    ///     })
    ///     .collect();
    ///
    /// let trainer = ModelTrainer::new(ModelConfig::default());
    /// let (_model, history) = trainer.train_from_scratch("1.0", &data);
    /// assert!(!history.is_empty());
    /// ```
    pub fn train_from_scratch(
        &self,
        version: &str,
        training_data: &[LabeledDiff],
    ) -> (DiffMLModel, Vec<TrainingHistory>) {
        self.try_train_from_scratch(version, training_data)
            .unwrap_or_else(|_| (DiffMLModel::new(version), Vec::new()))
    }

    /// Trains a model using transfer learning from a base model. Where
    /// [`ModelTrainer::try_transfer_learn`] would fail, the base model is
    /// returned unchanged with an empty history.
    pub fn transfer_learn(
        &self,
        base_model: &DiffMLModel,
        training_data: &[LabeledDiff],
    ) -> (DiffMLModel, Vec<TrainingHistory>) {
        self.try_transfer_learn(base_model, training_data)
            .unwrap_or_else(|_| (base_model.clone(), Vec::new()))
    }
}

/// Automated retraining pipeline.
///
/// # Examples
///
/// ```
/// use legalis_diff::ml_advanced::{RetrainingPipeline, ModelConfig};
///
/// let config = ModelConfig::default();
/// let pipeline = RetrainingPipeline::new(config);
/// ```
pub struct RetrainingPipeline {
    config: ModelConfig,
    trainer: ModelTrainer,
    registry: ModelRegistry,
}

impl RetrainingPipeline {
    /// Creates a new retraining pipeline with a registry of its own.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{RetrainingPipeline, ModelConfig};
    ///
    /// let config = ModelConfig::default();
    /// let pipeline = RetrainingPipeline::new(config);
    /// ```
    pub fn new(config: ModelConfig) -> Self {
        Self::with_registry(config, ModelRegistry::new())
    }

    /// Creates a pipeline that reads its base models from `registry` and
    /// registers what it trains there.
    #[must_use]
    pub fn with_registry(config: ModelConfig, registry: ModelRegistry) -> Self {
        Self {
            trainer: ModelTrainer::new(config.clone()),
            config,
            registry,
        }
    }

    /// The registry of the pipeline.
    #[must_use]
    pub fn registry(&self) -> &ModelRegistry {
        &self.registry
    }

    /// Checks if retraining is needed based on performance degradation.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{RetrainingPipeline, ModelConfig, PerformanceMetrics};
    ///
    /// let config = ModelConfig::default();
    /// let pipeline = RetrainingPipeline::new(config);
    ///
    /// let current_metrics = PerformanceMetrics::default();
    /// let threshold = 0.8;
    /// let needs_retrain = pipeline.needs_retraining(&current_metrics, threshold);
    /// ```
    pub fn needs_retraining(&self, current_metrics: &PerformanceMetrics, threshold: f64) -> bool {
        current_metrics.accuracy < threshold || current_metrics.f1_score < threshold
    }

    /// The model that transfer learning starts from, if it is to be used.
    fn base_model(&self) -> ServiceResult<Option<DiffMLModel>> {
        if !self.config.enable_transfer_learning {
            return Ok(None);
        }
        match &self.config.base_model_id {
            Some(id) => self
                .registry
                .get_version(id)
                .map(|v| Some(v.model))
                .ok_or_else(|| {
                    ServiceError::not_configured(format!("base model {id:?} in the registry"))
                }),
            None => Ok(self.registry.get_active_version().map(|v| v.model)),
        }
    }

    /// Trains a model on a part of the data, measures it on the rest
    /// (`validation_split` of each class, a fifth when that is 0), and
    /// registers it as an inactive version under a new id. With transfer learning it starts
    /// from `base_model_id`, or else from the active version.
    ///
    /// The metrics are those of the question whether a change is breaking
    /// (at least major when the data has no breaking examples). `auc_roc` is
    /// NaN when it cannot be computed.
    ///
    /// # Errors
    ///
    /// Those of [`ModelTrainer::try_train_from_scratch`], four examples of each
    /// class at the least, and [`ServiceError::NotConfigured`] for a
    /// `base_model_id` that the registry does not have.
    pub fn try_retrain(
        &self,
        new_version: &str,
        training_data: &[LabeledDiff],
    ) -> ServiceResult<ModelVersion> {
        if self.registry.get_version(new_version).is_some() {
            return Err(taken(new_version));
        }
        let base = self.base_model()?;
        let head = training::primary(training_data, 4)?;
        let labels: Vec<bool> = training_data.iter().map(|e| head.label(e)).collect();
        let share = if self.config.validation_split > 0.0 {
            self.config.validation_split
        } else {
            TEST_SHARE
        };
        let mut rng = SimRng::seed_from_u64(self.trainer.seed.wrapping_add(1));
        let (kept, held) = training::split_positions(&labels, share, &mut rng)?;
        let rest: Vec<LabeledDiff> = kept.iter().map(|&i| training_data[i].clone()).collect();
        let (mut model, history) =
            self.trainer
                .fit(new_version, base.as_ref(), &rest, &SystemClock)?;
        model.version = new_version.to_string();
        let measured = training::evaluate(&model, head, held.iter().map(|&i| &training_data[i]));
        model.metadata.accuracy = measured.accuracy();
        let version = ModelVersion {
            id: new_version.to_string(),
            model,
            config: self.config.clone(),
            history,
            metrics: PerformanceMetrics {
                accuracy: measured.accuracy(),
                precision: measured.precision(),
                recall: measured.recall(),
                f1_score: measured.f1(),
                auc_roc: measured.roc_auc.unwrap_or(f64::NAN),
            },
            created_at: SystemClock.now().to_rfc3339(),
            is_active: false,
        };
        self.registry.register_new(version.clone())?;
        Ok(version)
    }

    /// Triggers an automated retraining job. Where
    /// [`RetrainingPipeline::try_retrain`] would fail, the result is an
    /// untrained model with no history and all metrics zero, and nothing is
    /// registered.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::{RetrainingPipeline, ModelConfig};
    ///
    /// let pipeline = RetrainingPipeline::new(ModelConfig::default());
    /// let version = pipeline.retrain("2.0", &[]);
    /// assert_eq!(version.id, "2.0");
    /// assert_eq!(version.metrics.accuracy, 0.0);
    /// ```
    pub fn retrain(&self, new_version: &str, training_data: &[LabeledDiff]) -> ModelVersion {
        self.try_retrain(new_version, training_data)
            .unwrap_or_else(|_| ModelVersion {
                id: new_version.to_string(),
                model: DiffMLModel::new(new_version),
                config: self.config.clone(),
                history: Vec::new(),
                metrics: PerformanceMetrics::default(),
                created_at: SystemClock.now().to_rfc3339(),
                is_active: false,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_model_registry_creation() {
        let registry = ModelRegistry::new();
        assert_eq!(registry.list_versions().len(), 0);
    }

    #[test]
    fn test_register_and_get_version() {
        let registry = ModelRegistry::new();
        let version = ModelVersion {
            id: "v1.0".to_string(),
            model: DiffMLModel::new("1.0"),
            config: ModelConfig::default(),
            history: Vec::new(),
            metrics: PerformanceMetrics::default(),
            created_at: "2024-01-01T00:00:00Z".to_string(),
            is_active: false,
        };

        registry.register_version(version);
        assert_eq!(registry.list_versions().len(), 1);

        let retrieved = registry.get_version("v1.0");
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_activate_version() {
        let registry = ModelRegistry::new();
        let version = ModelVersion {
            id: "v1.0".to_string(),
            model: DiffMLModel::new("1.0"),
            config: ModelConfig::default(),
            history: Vec::new(),
            metrics: PerformanceMetrics::default(),
            created_at: "2024-01-01T00:00:00Z".to_string(),
            is_active: false,
        };

        registry.register_version(version);
        registry.activate_version("v1.0");

        let active = registry.get_active_version();
        assert!(active.is_some());
        assert_eq!(active.unwrap().id, "v1.0");
    }

    #[test]
    fn test_rollback() {
        let registry = ModelRegistry::new();

        // Register v1.0
        let v1 = ModelVersion {
            id: "v1.0".to_string(),
            model: DiffMLModel::new("1.0"),
            config: ModelConfig::default(),
            history: Vec::new(),
            metrics: PerformanceMetrics::default(),
            created_at: "2024-01-01T00:00:00Z".to_string(),
            is_active: false,
        };
        registry.register_version(v1);

        // Register v2.0 (active)
        let v2 = ModelVersion {
            id: "v2.0".to_string(),
            model: DiffMLModel::new("2.0"),
            config: ModelConfig::default(),
            history: Vec::new(),
            metrics: PerformanceMetrics::default(),
            created_at: "2024-02-01T00:00:00Z".to_string(),
            is_active: true,
        };
        registry.register_version(v2);

        // Rollback to v1.0
        registry.rollback_to("v1.0");
        assert_eq!(registry.get_active_version().unwrap().id, "v1.0");
    }

    #[test]
    fn test_delete_version() {
        let registry = ModelRegistry::new();
        let version = ModelVersion {
            id: "v1.0".to_string(),
            model: DiffMLModel::new("1.0"),
            config: ModelConfig::default(),
            history: Vec::new(),
            metrics: PerformanceMetrics::default(),
            created_at: "2024-01-01T00:00:00Z".to_string(),
            is_active: false,
        };

        registry.register_version(version);
        assert_eq!(registry.list_versions().len(), 1);

        registry.delete_version("v1.0");
        assert_eq!(registry.list_versions().len(), 0);
    }

    /// The metrics of a retrained model are those of `classify` on the
    /// examples that were held back from it.
    #[test]
    fn retraining_metrics_are_those_of_the_returned_model() {
        use crate::diff;
        use legalis_core::{Effect, EffectType, Statute};
        let data: Vec<LabeledDiff> = (0..90)
            .map(|i| {
                let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "x"));
                let mut new = old.clone();
                new.title = "New".to_string();
                if i % 2 == 0 {
                    new.effect = Effect::new(EffectType::Revoke, "Gone");
                }
                LabeledDiff {
                    diff: diff(&old, &new).expect("same id"),
                    // Every seventh label is wrong, so nothing is perfect.
                    is_breaking: (i % 2 == 0) != (i % 7 == 0),
                    is_major: false,
                }
            })
            .collect();
        let pipeline = RetrainingPipeline::new(ModelConfig {
            epochs: 60,
            learning_rate: 0.1,
            ..ModelConfig::default()
        });
        let version = pipeline.try_retrain("2", &data).expect("retrained");
        let labels: Vec<bool> = data.iter().map(|e| e.is_breaking).collect();
        let (_, held) =
            training::split_positions(&labels, 0.2, &mut SimRng::seed_from_u64(1)).expect("split");
        let (mut tp, mut fp, mut tn, mut fneg) = (0.0, 0.0, 0.0, 0.0);
        let mut scored = Vec::new();
        for &i in &held {
            let classified = version.model.classify(&data[i].diff);
            let predicted = classified.category == crate::ml::ChangeCategory::Breaking;
            let p = if predicted {
                classified.confidence
            } else {
                1.0 - classified.confidence
            };
            scored.push((p, data[i].is_breaking));
            match (predicted, data[i].is_breaking) {
                (true, true) => tp += 1.0,
                (true, false) => fp += 1.0,
                (false, false) => tn += 1.0,
                (false, true) => fneg += 1.0,
            }
        }
        let m = &version.metrics;
        assert!(m.accuracy > 0.6 && m.accuracy < 1.0, "{m:?}");
        assert_eq!(m.accuracy, (tp + tn) / held.len() as f64);
        assert_eq!(m.precision, tp / (tp + fp));
        assert_eq!(m.recall, tp / (tp + fneg));
        assert_eq!(m.f1_score, 2.0 * tp / (2.0 * tp + fp + fneg));
        // AUC: the share of (positive, negative) pairs in the right order.
        let (mut ordered, mut pairs) = (0.0, 0.0);
        for (p, _) in scored.iter().filter(|s| s.1) {
            for (q, _) in scored.iter().filter(|s| !s.1) {
                pairs += 1.0;
                ordered += if (p - q).abs() < 1e-12 {
                    0.5
                } else if p > q {
                    1.0
                } else {
                    0.0
                };
            }
        }
        assert!((m.auc_roc - ordered / pairs).abs() < 1e-12, "{m:?}");
        assert_eq!(pipeline.registry().list_versions().len(), 1);
        pipeline.registry().activate_version("2");
        assert!(pipeline.try_retrain("2", &data).is_err(), "the id is taken");
        assert_eq!(
            pipeline.registry().get_active_version().map(|v| v.id),
            Some("2".to_string())
        );
        assert!(
            pipeline
                .registry()
                .get_version("2")
                .is_some_and(|v| v.is_active)
        );
        pipeline.registry().activate_version("2");
        pipeline.registry().activate_version("missing");
        assert!(
            pipeline
                .registry()
                .get_version("2")
                .is_some_and(|v| v.is_active)
        );

        let missing = RetrainingPipeline::new(ModelConfig {
            enable_transfer_learning: true,
            base_model_id: Some("nowhere".to_string()),
            ..ModelConfig::default()
        });
        assert!(
            missing
                .try_retrain("3", &data)
                .is_err_and(|e| e.is_not_configured())
        );
    }

    #[test]
    fn test_ab_test_manager() {
        let manager = ABTestManager::new();
        let config = manager.start_test("test-1", "v1.0", "v2.0", 0.5);

        assert_eq!(config.id, "test-1");
        assert_eq!(config.traffic_split, 0.5);
        assert!(config.is_active);

        let results = manager.end_test("test-1");
        assert_eq!(results.test_id, "test-1");
        assert!(results.winner.is_none());
    }

    #[test]
    fn test_retraining_pipeline() {
        let config = ModelConfig::default();
        let pipeline = RetrainingPipeline::new(config);

        let metrics = PerformanceMetrics {
            accuracy: 0.75,
            precision: 0.73,
            recall: 0.77,
            f1_score: 0.75,
            auc_roc: 0.78,
        };

        assert!(pipeline.needs_retraining(&metrics, 0.8));
        assert!(!pipeline.needs_retraining(&metrics, 0.7));
    }
}
