//! ML-based anomaly detection for audit trails.
//!
//! [`MLAnomalyDetector`] extracts six features from each record (hour of
//! day, day of week, override flag, discretion flag, number of context
//! attributes, number of evaluated conditions), learns from historical
//! records in [`MLAnomalyDetector::train`] and scores new records in
//! [`MLAnomalyDetector::detect`] with:
//!
//! * a per-feature z-score against the training mean and standard
//!   deviation (always on);
//! * an [Isolation Forest](iforest) (Liu, Ting and Zhou 2008), when
//!   [`MLAnomalyConfig::enable_isolation_forest`] is set;
//! * the [Local Outlier Factor](lof) (Breunig et al. 2000) of each record
//!   with respect to the training records, when
//!   [`MLAnomalyConfig::enable_lof`] is set;
//! * a [one-class SVM](ocsvm) (ν-OCSVM with an RBF kernel, solved as in
//!   LIBSVM), when [`MLAnomalyConfig::enable_one_class_svm`] is set.
//!
//! The three models are fitted on standardised features (training mean and
//! standard deviation, scale 1 for features that are constant in the
//! training data). The parameters that [`MLAnomalyConfig`] does not carry
//! (seed, tree count, neighbour count, `ν`, `γ`, reference-set size) are set
//! with [`MLModelOptions`] and [`MLAnomalyDetector::with_options`]; training
//! is deterministic for a given seed.
//!
//! # Scores and the sensitivity
//!
//! Each detector maps its native statistic to an anomaly score in `[0, 1]`
//! and flags a record when that score is positive and at least
//! [`MLAnomalyConfig::sensitivity`]:
//!
//! * z-score: as before, `Σ_f max(0, z_f - 3) / 10` over the features,
//!   divided by the number of features;
//! * Isolation Forest: `(s - 0.5) / 0.5` for the path-length score
//!   `s > 0.5` (0.5 is scikit-learn's default threshold; records at the
//!   edge of the training distribution can score slightly above it, so a
//!   higher sensitivity suppresses them). Trees split only on features that
//!   vary in the training data, so a feature that was constant there (an
//!   override flag when training had no overrides) does not affect `s`;
//!   the LOF and the SVM, which measure distances, do see it;
//! * LOF: `1 - 1.5 / LOF` for `LOF > 1.5` (1.5 is scikit-learn's default
//!   novelty threshold);
//! * one-class SVM: `min(1, -f(x) / ρ)` for a negative decision value
//!   `f(x)` (1 for a point infinitely far from every support vector).
//!
//! A record flagged by several detectors is reported once, with the highest
//! score and that detector's name; its
//! [`MLAnomaly::confidence`] is the share of the detectors run that flagged
//! it (their agreement), not a probability.
//! [`MLAnomalyDetector::scores`] returns the native statistics of every
//! record.

pub mod iforest;
pub mod lof;
pub mod ocsvm;

mod data;
#[cfg(test)]
mod tests_models;

use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Datelike, Timelike, Utc};
use data::Scaler;
use iforest::{IsolationForest, IsolationForestParams};
use legalis_core::sim_rng::SimRng;
use lof::LocalOutlierFactor;
use ocsvm::{OneClassSvm, OneClassSvmParams};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Configuration for ML-based anomaly detection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MLAnomalyConfig {
    /// Sensitivity threshold (0.0-1.0) applied to every detector's anomaly
    /// score (see the module documentation); lower values flag more records.
    pub sensitivity: f64,
    /// Minimum number of records required for training
    pub min_training_samples: usize,
    /// Window size for temporal analysis (in hours)
    pub temporal_window_hours: i64,
    /// Enable the Isolation Forest detector ([`iforest`]).
    pub enable_isolation_forest: bool,
    /// Enable the one-class SVM detector ([`ocsvm`]).
    pub enable_one_class_svm: bool,
    /// Enable the Local Outlier Factor detector ([`lof`]).
    pub enable_lof: bool,
}

impl Default for MLAnomalyConfig {
    fn default() -> Self {
        Self {
            sensitivity: 0.1,
            min_training_samples: 100,
            temporal_window_hours: 24,
            enable_isolation_forest: true,
            enable_one_class_svm: false,
            enable_lof: true,
        }
    }
}

/// Detected anomaly with ML-based scoring.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MLAnomaly {
    /// Record that is anomalous
    pub record_id: Uuid,
    /// Timestamp of the anomaly
    pub timestamp: DateTime<Utc>,
    /// Anomaly score (0.0-1.0), higher = more anomalous
    pub anomaly_score: f64,
    /// Contributing factors
    pub factors: Vec<AnomalyFactor>,
    /// The detector that gave the highest score
    pub algorithm: String,
    /// Share of the detectors run that flagged the record (0.0-1.0)
    pub confidence: f64,
}

/// Factor contributing to anomaly detection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnomalyFactor {
    /// Feature name
    pub feature: String,
    /// Feature value
    pub value: f64,
    /// Expected range
    pub expected_range: (f64, f64),
    /// Contribution to anomaly score
    pub contribution: f64,
}

/// The parameters of the detectors that [`MLAnomalyConfig`] does not carry.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MLModelOptions {
    /// Seed of the random choices (Isolation Forest subsamples and splits,
    /// the reference-set sample).
    pub seed: u64,
    /// Isolation Forest parameters.
    pub isolation_forest: IsolationForestParams,
    /// Number of neighbours `k` of the Local Outlier Factor.
    pub lof_neighbors: usize,
    /// One-class SVM parameters.
    pub one_class_svm: OneClassSvmParams,
    /// The most training records the LOF and the one-class SVM keep (a
    /// seeded sample without replacement when there are more); both cost
    /// quadratic time in this number.
    pub max_reference_points: usize,
}

impl Default for MLModelOptions {
    fn default() -> Self {
        Self {
            seed: 0,
            isolation_forest: IsolationForestParams::default(),
            lof_neighbors: 10,
            one_class_svm: OneClassSvmParams::default(),
            max_reference_points: 2048,
        }
    }
}

impl MLModelOptions {
    /// Sets the seed.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Sets the Isolation Forest parameters.
    #[must_use]
    pub fn with_isolation_forest(mut self, params: IsolationForestParams) -> Self {
        self.isolation_forest = params;
        self
    }

    /// Sets the number of LOF neighbours.
    #[must_use]
    pub fn with_lof_neighbors(mut self, k: usize) -> Self {
        self.lof_neighbors = k;
        self
    }

    /// Sets the one-class SVM parameters.
    #[must_use]
    pub fn with_one_class_svm(mut self, params: OneClassSvmParams) -> Self {
        self.one_class_svm = params;
        self
    }

    /// Sets the reference-set cap.
    #[must_use]
    pub fn with_max_reference_points(mut self, max: usize) -> Self {
        self.max_reference_points = max;
        self
    }
}

/// The native statistics of one record ([`MLAnomalyDetector::scores`]);
/// `None` for a detector that is not enabled.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct RecordScores {
    /// The record.
    pub record_id: Uuid,
    /// Isolation Forest score `s(x)` in `(0, 1]`.
    pub isolation_score: Option<f64>,
    /// Local Outlier Factor with respect to the training records.
    pub local_outlier_factor: Option<f64>,
    /// One-class SVM decision value (negative outside the support).
    pub svm_decision: Option<f64>,
}

/// Feature vector extracted from an audit record.
#[derive(Debug, Clone)]
struct FeatureVector {
    record_id: Uuid,
    features: Vec<f64>,
    feature_names: Vec<String>,
}

/// The models fitted by [`MLAnomalyDetector::train`].
#[derive(Debug, Clone)]
struct TrainedModels {
    scaler: Scaler,
    iforest: Option<IsolationForest>,
    lof: Option<LocalOutlierFactor>,
    ocsvm: Option<OneClassSvm>,
}

impl TrainedModels {
    fn fit(
        raw: &[Vec<f64>],
        config: &MLAnomalyConfig,
        options: &MLModelOptions,
    ) -> AuditResult<Self> {
        let scaler = Scaler::fit(raw)?;
        let scaled = scaler.transform_all(raw)?;
        let mut rng = SimRng::seed_from_u64(options.seed);
        let iforest = if config.enable_isolation_forest {
            Some(IsolationForest::fit(
                &scaled,
                options.isolation_forest,
                &mut rng,
            )?)
        } else {
            None
        };
        let needs_reference = config.enable_lof || config.enable_one_class_svm;
        let reference: Vec<Vec<f64>> =
            if needs_reference && scaled.len() > options.max_reference_points {
                let mut chosen = data::sample_without_replacement(
                    scaled.len(),
                    options.max_reference_points.max(2),
                    &mut rng,
                );
                chosen.sort_unstable();
                chosen.into_iter().map(|i| scaled[i].clone()).collect()
            } else {
                scaled
            };
        let lof = if config.enable_lof {
            Some(LocalOutlierFactor::fit(&reference, options.lof_neighbors)?)
        } else {
            None
        };
        let ocsvm = if config.enable_one_class_svm {
            Some(OneClassSvm::fit(&reference, options.one_class_svm)?)
        } else {
            None
        };
        Ok(Self {
            scaler,
            iforest,
            lof,
            ocsvm,
        })
    }
}

/// ML-based anomaly detector.
pub struct MLAnomalyDetector {
    config: MLAnomalyConfig,
    trained: bool,
    feature_stats: HashMap<String, FeatureStats>,
    options: MLModelOptions,
    models: Option<TrainedModels>,
}

/// Statistics for a feature.
#[derive(Debug, Clone)]
struct FeatureStats {
    mean: f64,
    std_dev: f64,
}

/// Isolation Forest anomaly score from the path-length score `s`.
fn isolation_anomaly_score(s: f64) -> f64 {
    ((s - 0.5) / 0.5).clamp(0.0, 1.0)
}

/// The LOF value at which [`lof_anomaly_score`] starts to be positive.
const LOF_THRESHOLD: f64 = 1.5;

/// LOF anomaly score: `1 - 1.5 / LOF` above 1.5, else 0.
fn lof_anomaly_score(lof: f64) -> f64 {
    if lof > LOF_THRESHOLD {
        (1.0 - LOF_THRESHOLD / lof).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// One-class SVM anomaly score from the decision value.
fn svm_anomaly_score(decision: f64, rho: f64) -> f64 {
    if decision >= 0.0 {
        0.0
    } else if rho > 0.0 {
        (-decision / rho).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

impl MLAnomalyDetector {
    /// Creates a new ML anomaly detector with default configuration.
    pub fn new() -> Self {
        Self::with_config(MLAnomalyConfig::default())
    }

    /// Creates a new ML anomaly detector with custom configuration and the
    /// default [`MLModelOptions`].
    pub fn with_config(config: MLAnomalyConfig) -> Self {
        Self::with_options(config, MLModelOptions::default())
    }

    /// Creates a detector with a configuration and model options.
    #[must_use]
    pub fn with_options(config: MLAnomalyConfig, options: MLModelOptions) -> Self {
        Self {
            config,
            trained: false,
            feature_stats: HashMap::new(),
            options,
            models: None,
        }
    }

    /// The model options.
    #[must_use]
    pub fn options(&self) -> &MLModelOptions {
        &self.options
    }

    /// Trains the detector on historical audit records: the z-score
    /// statistics and every enabled model.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for fewer records than
    /// [`MLAnomalyConfig::min_training_samples`] (or none at all), invalid
    /// model parameters, or a one-class SVM that does not converge. A failed
    /// training leaves the detector untrained.
    pub fn train(&mut self, records: &[AuditRecord]) -> AuditResult<()> {
        if records.len() < self.config.min_training_samples {
            return Err(AuditError::InvalidRecord(format!(
                "Insufficient training data: {} records, need at least {}",
                records.len(),
                self.config.min_training_samples
            )));
        }

        let feature_vectors = Self::extract_features(records);
        let raw: Vec<Vec<f64>> = feature_vectors.iter().map(|f| f.features.clone()).collect();
        self.trained = false;
        self.models = None;
        let models = TrainedModels::fit(&raw, &self.config, &self.options)?;
        self.feature_stats = Self::compute_feature_stats(&feature_vectors);
        self.models = Some(models);
        self.trained = true;
        Ok(())
    }

    fn trained_models(&self) -> AuditResult<&TrainedModels> {
        match (&self.models, self.trained) {
            (Some(m), true) => Ok(m),
            _ => Err(AuditError::InvalidRecord(
                "Detector must be trained before detection".to_string(),
            )),
        }
    }

    /// The native statistics of every enabled model for each record, in
    /// the order of `records`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the detector is not trained.
    pub fn scores(&self, records: &[AuditRecord]) -> AuditResult<Vec<RecordScores>> {
        let models = self.trained_models()?;
        Self::extract_features(records)
            .iter()
            .map(|fv| {
                let x = models.scaler.transform(&fv.features)?;
                Ok(RecordScores {
                    record_id: fv.record_id,
                    isolation_score: models.iforest.as_ref().map(|m| m.score(&x)).transpose()?,
                    local_outlier_factor: models.lof.as_ref().map(|m| m.score(&x)).transpose()?,
                    svm_decision: models
                        .ocsvm
                        .as_ref()
                        .map(|m| m.decision_function(&x))
                        .transpose()?,
                })
            })
            .collect()
    }

    /// Detects anomalies in the given records using the trained models (see
    /// the module documentation for the scores).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the detector is not trained.
    pub fn detect(&self, records: &[AuditRecord]) -> AuditResult<Vec<MLAnomaly>> {
        let models = self.trained_models()?;
        let feature_vectors = Self::extract_features(records);
        let sensitivity = self.config.sensitivity;
        let flagged = |score: f64| score > 0.0 && score >= sensitivity;
        let detectors_run = 1
            + usize::from(models.iforest.is_some())
            + usize::from(models.lof.is_some())
            + usize::from(models.ocsvm.is_some());

        let mut candidates: Vec<MLAnomaly> = Vec::new();
        for (record, fv) in records.iter().zip(&feature_vectors) {
            let mut push = |score: f64, algorithm: &str, factors: Vec<AnomalyFactor>| {
                candidates.push(MLAnomaly {
                    record_id: record.id,
                    timestamp: record.timestamp,
                    anomaly_score: score,
                    factors,
                    algorithm: algorithm.to_string(),
                    confidence: 0.0,
                });
            };

            let (z_score, z_factors) = self.z_score(fv);
            if flagged(z_score) {
                push(z_score, "Statistical Z-Score", z_factors);
            }

            let x = models.scaler.transform(&fv.features)?;
            if let Some(forest) = &models.iforest {
                let s = forest.score(&x)?;
                let score = isolation_anomaly_score(s);
                if flagged(score) {
                    push(
                        score,
                        "Isolation Forest",
                        vec![AnomalyFactor {
                            feature: "isolation_score".to_string(),
                            value: s,
                            expected_range: (0.0, 0.5),
                            contribution: score,
                        }],
                    );
                }
            }
            if let Some(lof) = &models.lof {
                let factor = lof.score(&x)?;
                let score = lof_anomaly_score(factor);
                if flagged(score) {
                    push(
                        score,
                        "Local Outlier Factor",
                        vec![AnomalyFactor {
                            feature: "local_outlier_factor".to_string(),
                            value: factor,
                            expected_range: (0.0, LOF_THRESHOLD),
                            contribution: score,
                        }],
                    );
                }
            }
            if let Some(svm) = &models.ocsvm {
                let decision = svm.decision_function(&x)?;
                let score = svm_anomaly_score(decision, svm.rho());
                if flagged(score) {
                    let ceiling = svm.coefficients().iter().sum::<f64>() - svm.rho();
                    push(
                        score,
                        "One-Class SVM",
                        vec![AnomalyFactor {
                            feature: "svm_decision".to_string(),
                            value: decision,
                            expected_range: (0.0, ceiling.max(0.0)),
                            contribution: score,
                        }],
                    );
                }
            }
        }
        Ok(merge(candidates, detectors_run))
    }

    /// The z-score anomaly score of one feature vector and its factors.
    fn z_score(&self, fv: &FeatureVector) -> (f64, Vec<AnomalyFactor>) {
        let mut total_score = 0.0;
        let mut factors = Vec::new();
        for (value, feature_name) in fv.features.iter().zip(&fv.feature_names) {
            if let Some(stats) = self.feature_stats.get(feature_name) {
                let z_score = if stats.std_dev > 0.0 {
                    (value - stats.mean).abs() / stats.std_dev
                } else {
                    0.0
                };
                // Anomaly if z-score > 3 (99.7% rule)
                if z_score > 3.0 {
                    let contribution = (z_score - 3.0) / 10.0;
                    factors.push(AnomalyFactor {
                        feature: feature_name.clone(),
                        value: *value,
                        expected_range: (
                            stats.mean - 3.0 * stats.std_dev,
                            stats.mean + 3.0 * stats.std_dev,
                        ),
                        contribution: contribution.min(1.0),
                    });
                    total_score += contribution;
                }
            }
        }
        let score = if fv.features.is_empty() {
            0.0
        } else {
            (total_score / fv.features.len() as f64).min(1.0)
        };
        (score, factors)
    }

    /// Extracts feature vectors from audit records.
    fn extract_features(records: &[AuditRecord]) -> Vec<FeatureVector> {
        records
            .iter()
            .map(|record| {
                let mut features = Vec::new();
                let mut feature_names = Vec::new();

                // Temporal features
                let hour_of_day = record.timestamp.time().hour() as f64;
                features.push(hour_of_day);
                feature_names.push("hour_of_day".to_string());

                let day_of_week = record.timestamp.weekday().num_days_from_monday() as f64;
                features.push(day_of_week);
                feature_names.push("day_of_week".to_string());

                // Decision type features
                let is_override = match &record.result {
                    crate::DecisionResult::Overridden { .. } => 1.0,
                    _ => 0.0,
                };
                features.push(is_override);
                feature_names.push("is_override".to_string());

                let is_discretionary = match &record.result {
                    crate::DecisionResult::RequiresDiscretion { .. } => 1.0,
                    _ => 0.0,
                };
                features.push(is_discretionary);
                feature_names.push("is_discretionary".to_string());

                // Context complexity
                let context_size = record.context.attributes.len() as f64;
                features.push(context_size);
                feature_names.push("context_complexity".to_string());

                let conditions_count = record.context.evaluated_conditions.len() as f64;
                features.push(conditions_count);
                feature_names.push("conditions_count".to_string());

                FeatureVector {
                    record_id: record.id,
                    features,
                    feature_names,
                }
            })
            .collect()
    }

    /// Computes statistics for each feature across all vectors.
    fn compute_feature_stats(vectors: &[FeatureVector]) -> HashMap<String, FeatureStats> {
        let mut stats_map = HashMap::new();
        let Some(first) = vectors.first() else {
            return stats_map;
        };
        for (i, feature_name) in first.feature_names.iter().enumerate() {
            let values: Vec<f64> = vectors
                .iter()
                .filter_map(|v| v.features.get(i).copied())
                .collect();
            let count = values.len() as f64;
            let mean = values.iter().sum::<f64>() / count;
            let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / count;
            stats_map.insert(
                feature_name.clone(),
                FeatureStats {
                    mean,
                    std_dev: variance.sqrt(),
                },
            );
        }
        stats_map
    }

    /// Returns true if the detector has been trained.
    pub fn is_trained(&self) -> bool {
        self.trained
    }

    /// Gets the configuration.
    pub fn config(&self) -> &MLAnomalyConfig {
        &self.config
    }
}

/// Merges the candidates: one entry per record (the highest score, in the
/// order records first appear), with the factors of every detector that
/// flagged it and the agreement as confidence; sorted by score, highest
/// first.
fn merge(candidates: Vec<MLAnomaly>, detectors_run: usize) -> Vec<MLAnomaly> {
    let mut order: Vec<Uuid> = Vec::new();
    let mut best: HashMap<Uuid, (MLAnomaly, Vec<String>)> = HashMap::new();
    for candidate in candidates {
        match best.get_mut(&candidate.record_id) {
            // The same record given twice: each detector counts once.
            Some((_, seen)) if seen.contains(&candidate.algorithm) => {}
            Some((kept, seen)) => {
                seen.push(candidate.algorithm.clone());
                if candidate.anomaly_score > kept.anomaly_score {
                    let mut factors = std::mem::take(&mut kept.factors);
                    factors.extend(candidate.factors.iter().cloned());
                    *kept = candidate;
                    kept.factors = factors;
                } else {
                    kept.factors.extend(candidate.factors);
                }
            }
            None => {
                order.push(candidate.record_id);
                let seen = vec![candidate.algorithm.clone()];
                best.insert(candidate.record_id, (candidate, seen));
            }
        }
    }
    let mut merged: Vec<MLAnomaly> = order
        .into_iter()
        .filter_map(|id| best.remove(&id))
        .map(|(mut anomaly, seen)| {
            anomaly.confidence = seen.len() as f64 / detectors_run.max(1) as f64;
            anomaly
        })
        .collect();
    merged.sort_by(|a, b| b.anomaly_score.total_cmp(&a.anomaly_score));
    merged
}

impl Default for MLAnomalyDetector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;

    fn create_test_record(hour: u32, is_override: bool) -> AuditRecord {
        // A fixed Monday, so that the day-of-week feature does not depend
        // on the day the test runs.
        let timestamp = chrono::NaiveDate::from_ymd_opt(2026, 3, 2)
            .unwrap()
            .and_hms_opt(hour, 0, 0)
            .unwrap()
            .and_utc();

        let result = if is_override {
            DecisionResult::Overridden {
                original_result: Box::new(DecisionResult::Deterministic {
                    effect_applied: "approved".to_string(),
                    parameters: HashMap::new(),
                }),
                new_result: Box::new(DecisionResult::Deterministic {
                    effect_applied: "denied".to_string(),
                    parameters: HashMap::new(),
                }),
                justification: "test override".to_string(),
            }
        } else {
            DecisionResult::Deterministic {
                effect_applied: "approved".to_string(),
                parameters: HashMap::new(),
            }
        };

        AuditRecord {
            id: Uuid::new_v4(),
            timestamp,
            event_type: EventType::AutomaticDecision,
            actor: Actor::System {
                component: "test".to_string(),
            },
            statute_id: "test-statute".to_string(),
            subject_id: Uuid::new_v4(),
            context: DecisionContext::default(),
            result,
            previous_hash: None,
            record_hash: String::new(),
        }
    }

    #[test]
    fn test_ml_anomaly_detector_creation() {
        let detector = MLAnomalyDetector::new();
        assert!(!detector.is_trained());
        assert_eq!(detector.config().sensitivity, 0.1);
    }

    #[test]
    fn test_ml_anomaly_detector_training() {
        let mut detector = MLAnomalyDetector::new();

        // Create training data
        let mut records = Vec::new();
        for i in 0..150 {
            records.push(create_test_record(9 + (i % 8), false));
        }

        let result = detector.train(&records);
        assert!(result.is_ok());
        assert!(detector.is_trained());
    }

    #[test]
    fn test_ml_anomaly_detector_insufficient_training() {
        let mut detector = MLAnomalyDetector::new();

        // Create insufficient training data
        let records: Vec<_> = (0..50)
            .map(|i| create_test_record(9 + (i % 8), false))
            .collect();

        let result = detector.train(&records);
        assert!(result.is_err());
    }

    #[test]
    fn test_ml_anomaly_detection() {
        // Use custom config with lower sensitivity threshold for easier detection
        let config = MLAnomalyConfig {
            sensitivity: 0.01, // Lower threshold to detect more anomalies
            ..Default::default()
        };
        let mut detector = MLAnomalyDetector::with_config(config);

        // Create normal training data (business hours, no overrides)
        let mut training_records = Vec::new();
        for i in 0..150 {
            training_records.push(create_test_record(9 + (i % 8) as u32, false));
        }

        detector.train(&training_records).unwrap();

        // Create test data with anomalies
        let test_records = vec![
            create_test_record(10, false), // Normal
            create_test_record(3, true),   // Anomalous: late night override
            create_test_record(11, false), // Normal
        ];

        let anomalies = detector.detect(&test_records).unwrap();

        // Should detect the late night override
        assert!(!anomalies.is_empty());
    }

    #[test]
    fn test_feature_extraction() {
        let record = create_test_record(10, true);
        let vectors = MLAnomalyDetector::extract_features(&[record]);

        assert_eq!(vectors.len(), 1);
        assert!(!vectors[0].features.is_empty());
        assert_eq!(vectors[0].features.len(), vectors[0].feature_names.len());
    }

    fn fixed_record(day: u32, hour: u32, is_override: bool) -> AuditRecord {
        let mut r = create_test_record(hour, is_override);
        r.timestamp = chrono::NaiveDate::from_ymd_opt(2026, 3, 2 + day)
            .and_then(|d| d.and_hms_opt(hour, 0, 0))
            .map(|t| t.and_utc())
            .unwrap_or_default();
        r
    }

    fn only(iforest: bool, svm: bool, lof: bool) -> MLAnomalyConfig {
        MLAnomalyConfig {
            enable_isolation_forest: iforest,
            enable_one_class_svm: svm,
            enable_lof: lof,
            ..Default::default()
        }
    }

    fn training() -> Vec<AuditRecord> {
        (0..150)
            .map(|i| fixed_record(0, 9 + (i % 8), false))
            .collect()
    }

    #[test]
    fn pretence_isolation_forest_does_not_flag_training_like_records() {
        let mut d = MLAnomalyDetector::with_config(only(true, false, false));
        d.train(&training()).unwrap();
        let found = d.detect(&[fixed_record(0, 10, false)]).unwrap();
        assert!(found.iter().all(|a| a.algorithm != "Isolation Forest"));
    }

    #[test]
    fn pretence_one_class_svm_flag_detects_outlier() {
        let mut d = MLAnomalyDetector::with_config(only(false, true, false));
        d.train(&training()).unwrap();
        let found = d.detect(&[fixed_record(0, 3, true)]).unwrap();
        assert!(found.iter().any(|a| a.algorithm == "One-Class SVM"));
    }

    #[test]
    fn pretence_lof_flags_outlier_but_not_inlier() {
        let mut d = MLAnomalyDetector::with_config(only(false, false, true));
        d.train(&training()).unwrap();
        let inlier = fixed_record(0, 10, false);
        let outlier = fixed_record(0, 3, true);
        let found = d.detect(&[inlier.clone(), outlier.clone()]).unwrap();
        assert!(
            found
                .iter()
                .any(|a| a.algorithm == "Local Outlier Factor" && a.record_id == outlier.id)
        );
        assert!(
            !found
                .iter()
                .any(|a| a.algorithm == "Local Outlier Factor" && a.record_id == inlier.id)
        );
    }

    #[test]
    fn test_euclidean_distance() {
        let a = vec![0.0, 0.0];
        let b = vec![3.0, 4.0];
        let distance = data::distance(&a, &b);
        assert!((distance - 5.0).abs() < 0.001);
    }
}
