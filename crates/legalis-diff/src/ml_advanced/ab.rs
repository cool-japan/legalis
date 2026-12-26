//! A/B tests of model versions: deterministic assignment of requests to the
//! two arms, outcomes that the caller records, and a two-proportion z-test on
//! the accuracy of the arms.

use super::{ABTestConfig, ABTestResults, ModelRegistry, PerformanceMetrics, lock};
use crate::learning::Evaluation;
use crate::service_error::{ServiceError, ServiceResult};
use crate::special::two_sided_normal;
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Most outcomes kept for one test.
const MAX_OUTCOMES: usize = 1_000_000;
/// Level below which a difference counts.
const SIGNIFICANCE: f64 = 0.05;

/// The arm of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ABArm {
    /// Model A.
    A,
    /// Model B.
    B,
}

/// Outcomes by test id and request id.
type Outcomes = HashMap<String, HashMap<String, (ABArm, f64, bool)>>;

/// A/B testing manager for comparing model performance.
///
/// # Examples
///
/// ```
/// use legalis_diff::ml_advanced::ABTestManager;
///
/// let manager = ABTestManager::new();
/// manager.try_start_test("t", "v1", "v2", 0.5)?;
/// let arm = manager.assign("t", "request-1")?;
/// assert_eq!(manager.record_outcome("t", "request-1", 0.9, true)?, arm);
/// # Ok::<(), legalis_diff::service_error::ServiceError>(())
/// ```
#[derive(Clone)]
pub struct ABTestManager {
    registry: ModelRegistry,
    outcomes: Arc<Mutex<Outcomes>>,
}

impl Default for ABTestManager {
    fn default() -> Self {
        Self::new()
    }
}

fn arm_metrics(outcomes: &[(f64, bool)]) -> (PerformanceMetrics, Evaluation) {
    let measured = Evaluation::from_scores(outcomes);
    let metrics = if outcomes.is_empty() {
        PerformanceMetrics::default()
    } else {
        PerformanceMetrics {
            accuracy: measured.accuracy(),
            precision: measured.precision(),
            recall: measured.recall(),
            f1_score: measured.f1(),
            auc_roc: measured.roc_auc.unwrap_or(f64::NAN),
        }
    };
    (metrics, measured)
}

/// Two-sided p-value of the z-test for two proportions with the pooled
/// variance; 1 when an arm is empty or the outcomes do not vary.
fn two_proportion_p(a: (usize, usize), b: (usize, usize)) -> f64 {
    let ((right_a, n_a), (right_b, n_b)) = (a, b);
    if n_a == 0 || n_b == 0 {
        return 1.0;
    }
    let (na, nb) = (n_a as f64, n_b as f64);
    let pooled = (right_a + right_b) as f64 / (na + nb);
    let variance = pooled * (1.0 - pooled) * (1.0 / na + 1.0 / nb);
    if variance <= 0.0 {
        return 1.0;
    }
    two_sided_normal((right_b as f64 / nb - right_a as f64 / na) / variance.sqrt())
}

impl ABTestManager {
    /// Creates a new A/B test manager.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::ABTestManager;
    ///
    /// let manager = ABTestManager::new();
    /// ```
    pub fn new() -> Self {
        Self::with_registry(ModelRegistry::new())
    }

    /// A manager that keeps its tests in `registry`.
    #[must_use]
    pub fn with_registry(registry: ModelRegistry) -> Self {
        Self {
            registry,
            outcomes: Arc::default(),
        }
    }

    fn insert(&self, config: ABTestConfig) -> ABTestConfig {
        lock(&self.outcomes).remove(&config.id);
        lock(&self.registry.ab_tests).insert(config.id.clone(), config.clone());
        config
    }

    fn config(
        test_id: &str,
        model_a_id: &str,
        model_b_id: &str,
        traffic_split: f64,
        clock: &dyn Clock,
    ) -> ABTestConfig {
        ABTestConfig {
            id: test_id.to_string(),
            model_a_id: model_a_id.to_string(),
            model_b_id: model_b_id.to_string(),
            traffic_split,
            start_time: clock.now().to_rfc3339(),
            end_time: None,
            is_active: true,
        }
    }

    /// Starts an A/B test between two model versions, replacing a test of the
    /// same id and its outcomes. Nothing is checked;
    /// [`ABTestManager::try_start_test`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::ABTestManager;
    ///
    /// let manager = ABTestManager::new();
    /// let config = manager.start_test("test-1", "v1.0", "v2.0", 0.5);
    /// assert_eq!(config.id, "test-1");
    /// ```
    pub fn start_test(
        &self,
        test_id: &str,
        model_a_id: &str,
        model_b_id: &str,
        traffic_split: f64,
    ) -> ABTestConfig {
        self.insert(Self::config(
            test_id,
            model_a_id,
            model_b_id,
            traffic_split,
            &SystemClock,
        ))
    }

    /// Starts an A/B test.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an empty or already used test id,
    /// empty model ids, or a split outside 0 to 1.
    pub fn try_start_test(
        &self,
        test_id: &str,
        model_a_id: &str,
        model_b_id: &str,
        traffic_split: f64,
    ) -> ServiceResult<ABTestConfig> {
        if test_id.is_empty()
            || model_a_id.is_empty()
            || model_b_id.is_empty()
            || !(0.0..=1.0).contains(&traffic_split)
        {
            return Err(ServiceError::invalid(
                "a test needs ids and a share of traffic from 0 to 1",
            ));
        }
        if lock(&self.registry.ab_tests).contains_key(test_id) {
            return Err(ServiceError::invalid(format!(
                "the test {test_id:?} exists already"
            )));
        }
        Ok(self.start_test(test_id, model_a_id, model_b_id, traffic_split))
    }

    fn active(&self, test_id: &str) -> ServiceResult<ABTestConfig> {
        lock(&self.registry.ab_tests)
            .get(test_id)
            .filter(|config| config.is_active)
            .cloned()
            .ok_or_else(|| ServiceError::invalid(format!("no active test {test_id:?}")))
    }

    /// The arm of a request: decided by a hash of the test id and the request
    /// id, so that a request always gets the same one. Arm A takes the share
    /// `traffic_split`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] without an active test of that id.
    pub fn assign(&self, test_id: &str, request_id: &str) -> ServiceResult<ABArm> {
        let config = self.active(test_id)?;
        let word = crate::hashing::sha256_words(&[
            crate::crypto_contexts::AB_ASSIGNMENT.as_bytes(),
            test_id.as_bytes(),
            request_id.as_bytes(),
        ])[0];
        // The upper 53 bits as a number in [0, 1).
        let position = (word >> 11) as f64 / (1u64 << 53) as f64;
        Ok(if position < config.traffic_split {
            ABArm::A
        } else {
            ABArm::B
        })
    }

    /// Records what the model of the request's arm predicted (`score`, the
    /// probability of the positive class) and what was true. Returns the arm.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] without an active test, for a score
    /// outside 0 to 1, a request recorded before, or more than a million
    /// outcomes.
    pub fn record_outcome(
        &self,
        test_id: &str,
        request_id: &str,
        score: f64,
        actual_positive: bool,
    ) -> ServiceResult<ABArm> {
        if !(0.0..=1.0).contains(&score) {
            return Err(ServiceError::invalid("a score lies between 0 and 1"));
        }
        let arm = self.assign(test_id, request_id)?;
        let mut outcomes = lock(&self.outcomes);
        let test = outcomes.entry(test_id.to_string()).or_default();
        if test.len() >= MAX_OUTCOMES || test.contains_key(request_id) {
            return Err(ServiceError::invalid(format!(
                "the outcome of {request_id:?} cannot be recorded (again)"
            )));
        }
        test.insert(request_id.to_string(), (arm, score, actual_positive));
        Ok(arm)
    }

    fn results(&self, test_id: &str) -> ABTestResults {
        let mut arms: [Vec<(f64, bool)>; 2] = [Vec::new(), Vec::new()];
        if let Some(test) = lock(&self.outcomes).get(test_id) {
            let mut ordered: Vec<_> = test.iter().collect();
            ordered.sort_by(|a, b| a.0.cmp(b.0));
            for (_, &(arm, score, actual)) in ordered {
                arms[usize::from(arm == ABArm::B)].push((score, actual));
            }
        }
        let (model_a_metrics, a) = arm_metrics(&arms[0]);
        let (model_b_metrics, b) = arm_metrics(&arms[1]);
        let right = |e: &Evaluation| (e.true_positives + e.true_negatives, e.examples());
        let p_value = two_proportion_p(right(&a), right(&b));
        let winner = (p_value < SIGNIFICANCE).then(|| {
            if a.accuracy() > b.accuracy() {
                "A".to_string()
            } else {
                "B".to_string()
            }
        });
        ABTestResults {
            test_id: test_id.to_string(),
            model_a_metrics,
            model_b_metrics,
            model_a_samples: a.examples(),
            model_b_samples: b.examples(),
            p_value,
            winner,
        }
    }

    fn close(&self, test_id: &str, clock: &dyn Clock) {
        if let Some(config) = lock(&self.registry.ab_tests).get_mut(test_id)
            && config.is_active
        {
            config.is_active = false;
            config.end_time = Some(clock.now().to_rfc3339());
        }
    }

    /// Ends an A/B test and returns the measured results: for each arm the
    /// metrics of its recorded outcomes (a score of at least 0.5 counts as
    /// positive), the two-sided p-value of the difference in accuracy, and the
    /// better arm when that is below 0.05. Without outcomes (or for an unknown
    /// id) there are no samples, the p-value is 1 and there is no winner.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::ABTestManager;
    ///
    /// let manager = ABTestManager::new();
    /// manager.start_test("test-1", "v1.0", "v2.0", 0.5);
    /// let results = manager.end_test("test-1");
    /// assert_eq!(results.winner, None);
    /// ```
    pub fn end_test(&self, test_id: &str) -> ABTestResults {
        self.close(test_id, &SystemClock);
        self.results(test_id)
    }

    /// [`ABTestManager::end_test`], refused when there is nothing to compare.
    /// The test stays open then.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown test or an arm without
    /// outcomes.
    pub fn try_end_test(&self, test_id: &str) -> ServiceResult<ABTestResults> {
        if !lock(&self.registry.ab_tests).contains_key(test_id) {
            return Err(ServiceError::invalid(format!("no test {test_id:?}")));
        }
        let results = self.results(test_id);
        if results.model_a_samples == 0 || results.model_b_samples == 0 {
            return Err(ServiceError::invalid(
                "both arms need recorded outcomes before they can be compared",
            ));
        }
        self.close(test_id, &SystemClock);
        Ok(results)
    }

    /// Gets the status of an active A/B test.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::ml_advanced::ABTestManager;
    ///
    /// let manager = ABTestManager::new();
    /// manager.start_test("test-1", "v1.0", "v2.0", 0.5);
    /// let status = manager.get_test_status("test-1");
    /// assert!(status.is_some());
    /// ```
    pub fn get_test_status(&self, test_id: &str) -> Option<ABTestConfig> {
        lock(&self.registry.ab_tests).get(test_id).cloned()
    }
}
