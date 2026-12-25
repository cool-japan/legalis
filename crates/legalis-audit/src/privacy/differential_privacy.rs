//! Differential Privacy for audit trail queries.
//!
//! Counts, sums, means and histograms over audit records with calibrated
//! noise. The noise is drawn by `legalis_crypto::dp`: exact discrete Laplace
//! and discrete Gaussian samplers on the integers (Canonne, Kamath and
//! Steinke 2020) from a CSPRNG, not floating-point Laplace (Mironov 2012).
//! Real values enter through a resolution of 10^-6 and are clamped into the
//! bounds that set the sensitivity.
//!
//! A released [`DpQueryResult`] never carries the true value.
//!
//! The methods of [`DifferentialPrivacy`] release one value each and do not
//! remember what was released before. Use [`DifferentialPrivacy::session`] to
//! have every release charged against one privacy budget.

use crate::{AuditError, AuditRecord, AuditResult};
use legalis_crypto::CryptoError;
use legalis_crypto::dp::{
    Bounds, Delta, Epsilon, GaussianMechanism, Neighbouring, Noise, PrivacyAccountant,
    PrivacyBudget, Resolution, noisy_count, noisy_histogram, noisy_mean, noisy_sum,
};
use legalis_crypto::rand::SystemRandom;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;

/// Digits after the point of the real values of sums and means.
const RESOLUTION_DIGITS: u8 = 6;

/// Differential privacy mechanism for audit queries
pub struct DifferentialPrivacy {
    epsilon: f64,
    delta: f64,
}

fn query_error(e: CryptoError) -> AuditError {
    AuditError::QueryError(format!("differential privacy: {e}"))
}

fn epsilon_of(value: f64) -> AuditResult<Epsilon> {
    Epsilon::from_f64(value).map_err(query_error)
}

/// Clamps real values into `[lower, upper]` and returns them in units, with
/// the bounds in units. A NaN counts as `lower`.
fn encode_bounded<F: Fn(&AuditRecord) -> f64>(
    records: &[AuditRecord],
    lower: f64,
    upper: f64,
    extractor: F,
) -> AuditResult<(Vec<i64>, Bounds, Resolution)> {
    if !(lower.is_finite() && upper.is_finite() && lower <= upper) {
        return Err(AuditError::QueryError(format!(
            "differential privacy: invalid bounds [{lower}, {upper}]"
        )));
    }
    let resolution = Resolution::new(RESOLUTION_DIGITS).map_err(query_error)?;
    let encode = |v: f64| resolution.encode(v).map_err(query_error);
    let bounds = Bounds::new(encode(lower)?, encode(upper)?).map_err(query_error)?;
    let values = records
        .iter()
        .map(|r| {
            let v = extractor(r);
            encode(if v.is_nan() {
                lower
            } else {
                v.clamp(lower, upper)
            })
        })
        .collect::<AuditResult<Vec<i64>>>()?;
    Ok((values, bounds, resolution))
}

impl DifferentialPrivacy {
    /// Create a new differential privacy mechanism
    ///
    /// # Arguments
    /// * `epsilon` - Privacy budget (smaller = more private, larger = more accurate)
    /// * `delta` - Probability of privacy breach (typically very small, e.g., 1e-5)
    pub fn new(epsilon: f64, delta: f64) -> Self {
        assert!(epsilon > 0.0, "Epsilon must be positive");
        assert!((0.0..1.0).contains(&delta), "Delta must be in [0, 1)");
        Self { epsilon, delta }
    }

    /// Standard privacy parameters (ε=1.0, δ=1e-5)
    pub fn standard() -> Self {
        Self::new(1.0, 1e-5)
    }

    /// Strong privacy parameters (ε=0.1, δ=1e-5)
    pub fn strong() -> Self {
        Self::new(0.1, 1e-5)
    }

    /// Weak privacy parameters (ε=5.0, δ=1e-5)
    pub fn weak() -> Self {
        Self::new(5.0, 1e-5)
    }

    /// An accountant for one release of this mechanism's ε.
    fn one_release(&self) -> AuditResult<PrivacyAccountant> {
        PrivacyAccountant::new(PrivacyBudget::pure(epsilon_of(self.epsilon)?)).map_err(query_error)
    }

    fn released(&self, value: f64, mechanism: NoiseMechanism) -> DpQueryResult {
        DpQueryResult {
            value,
            true_value: None,
            epsilon: self.epsilon,
            delta: self.delta,
            mechanism,
        }
    }

    /// NaN stands for "nothing could be released" in the methods that have no
    /// error path.
    fn or_nan(&self, result: AuditResult<f64>) -> DpQueryResult {
        let value = result.unwrap_or_else(|e| {
            tracing::error!("differentially private query failed: {e}");
            f64::NAN
        });
        self.released(value, NoiseMechanism::Laplace)
    }

    fn count_with(&self, accountant: &mut PrivacyAccountant, count: usize) -> AuditResult<f64> {
        let noisy = noisy_count(
            accountant,
            Noise::Laplace(epsilon_of(self.epsilon)?),
            Neighbouring::AddRemove,
            count as u64,
            &mut SystemRandom,
        )
        .map_err(query_error)?;
        Ok(noisy.max(0) as f64)
    }

    /// Count query with differential privacy
    pub fn count_query(
        &self,
        records: &[AuditRecord],
        predicate: impl Fn(&AuditRecord) -> bool,
    ) -> DpQueryResult {
        let count = records.iter().filter(|r| predicate(r)).count();
        self.or_nan(
            self.one_release()
                .and_then(|mut a| self.count_with(&mut a, count)),
        )
    }

    fn sum_with<F: Fn(&AuditRecord) -> f64>(
        &self,
        accountant: &mut PrivacyAccountant,
        records: &[AuditRecord],
        (lower, upper): (f64, f64),
        extractor: F,
    ) -> AuditResult<f64> {
        let (values, bounds, resolution) = encode_bounded(records, lower, upper, extractor)?;
        let noisy = noisy_sum(
            accountant,
            Noise::Laplace(epsilon_of(self.epsilon)?),
            Neighbouring::AddRemove,
            &values,
            bounds,
            &mut SystemRandom,
        )
        .map_err(query_error)?;
        Ok(resolution.decode(noisy))
    }

    /// Sum query with differential privacy of values in `[0, 1]`: every value
    /// is clamped into that range first, which makes the sensitivity 1. For
    /// other ranges use [`DpSession::sum`].
    pub fn sum_query<F>(&self, records: &[AuditRecord], extractor: F) -> DpQueryResult
    where
        F: Fn(&AuditRecord) -> f64,
    {
        self.or_nan(
            self.one_release()
                .and_then(|mut a| self.sum_with(&mut a, records, (0.0, 1.0), extractor)),
        )
    }

    fn mean_with<F: Fn(&AuditRecord) -> f64>(
        &self,
        accountant: &mut PrivacyAccountant,
        records: &[AuditRecord],
        (lower, upper): (f64, f64),
        extractor: F,
    ) -> AuditResult<f64> {
        let (values, bounds, resolution) = encode_bounded(records, lower, upper, extractor)?;
        let noisy = noisy_mean(
            accountant,
            Noise::Laplace(epsilon_of(self.epsilon)?),
            Neighbouring::AddRemove,
            &values,
            bounds,
            &mut SystemRandom,
        )
        .map_err(query_error)?;
        // The mean is in units.
        Ok(noisy.mean() * resolution.decode(1))
    }

    /// Average query with differential privacy of values in `[0, 1]` (values
    /// are clamped into that range). The sum and the count each use half of
    /// ε, so the whole release costs ε.
    pub fn average_query<F>(&self, records: &[AuditRecord], extractor: F) -> DpQueryResult
    where
        F: Fn(&AuditRecord) -> f64,
    {
        self.or_nan(
            self.one_release()
                .and_then(|mut a| self.mean_with(&mut a, records, (0.0, 1.0), extractor)),
        )
    }

    /// Histogram query with differential privacy over the keys that occur in
    /// the data.
    ///
    /// Which keys occur is itself private information, so this is (ε, δ)-, not
    /// ε-, differentially private: a bin is released only when its noisy
    /// count reaches `1 + ceil(ln(1 / (δ (1 + e^-ε))) / ε)`, which a key that
    /// only one record has reaches with probability at most δ. With δ = 0
    /// nothing is released. For a pure ε release with a fixed set of keys use
    /// [`DpSession::histogram`].
    pub fn histogram_query<F, K>(
        &self,
        records: &[AuditRecord],
        extractor: F,
    ) -> HashMap<K, DpQueryResult>
    where
        F: Fn(&AuditRecord) -> K,
        K: Eq + std::hash::Hash + Clone,
    {
        if self.delta <= 0.0 {
            tracing::error!(
                "a histogram over keys taken from the data needs delta > 0; nothing is released"
            );
            return HashMap::new();
        }
        let mut histogram: HashMap<K, u64> = HashMap::new();
        for record in records {
            *histogram.entry(extractor(record)).or_insert(0) += 1;
        }
        let threshold = self.release_threshold();
        let (keys, counts): (Vec<K>, Vec<u64>) = histogram.into_iter().unzip();
        let noisy = self
            .one_release()
            .and_then(|mut a| self.histogram_with(&mut a, &counts));
        match noisy {
            Ok(noisy) => keys
                .into_iter()
                .zip(noisy)
                .filter(|&(_, n)| n as f64 >= threshold)
                .map(|(k, n)| (k, self.released(n as f64, NoiseMechanism::Laplace)))
                .collect(),
            Err(e) => {
                tracing::error!("differentially private histogram failed: {e}");
                HashMap::new()
            }
        }
    }

    fn release_threshold(&self) -> f64 {
        let tail = self.delta * (-self.epsilon).exp().ln_1p().exp();
        1.0 + (-tail.ln() / self.epsilon).ceil().max(0.0)
    }

    fn histogram_with(
        &self,
        accountant: &mut PrivacyAccountant,
        counts: &[u64],
    ) -> AuditResult<Vec<i64>> {
        noisy_histogram(
            accountant,
            Noise::Laplace(epsilon_of(self.epsilon)?),
            Neighbouring::AddRemove,
            counts,
            &mut SystemRandom,
        )
        .map_err(query_error)
    }

    /// A session in which every release costs this mechanism's ε and the
    /// releases together may not exceed `total_epsilon`.
    pub fn session(&self, total_epsilon: f64) -> AuditResult<DpSession> {
        let budget = PrivacyBudget::pure(epsilon_of(total_epsilon)?);
        DpSession::new(self, budget)
    }

    /// A session with an (ε, δ) budget, which also allows
    /// [`DpSession::gaussian_sum`].
    pub fn approximate_session(
        &self,
        total_epsilon: f64,
        total_delta: f64,
    ) -> AuditResult<DpSession> {
        let delta = Delta::from_f64(total_delta).map_err(query_error)?;
        let budget = PrivacyBudget::approximate(epsilon_of(total_epsilon)?, delta);
        DpSession::new(self, budget)
    }

    /// Calculate privacy budget consumed
    pub fn privacy_budget_consumed(&self) -> f64 {
        self.epsilon
    }

    /// Check if privacy budget allows another query
    pub fn can_query(&self, total_budget: f64, consumed: f64) -> bool {
        consumed + self.epsilon <= total_budget
    }
}

/// Releases charged against one budget: a query that would exceed it is
/// refused and releases nothing.
pub struct DpSession {
    mechanism: DifferentialPrivacy,
    accountant: PrivacyAccountant,
}

impl DpSession {
    fn new(mechanism: &DifferentialPrivacy, budget: PrivacyBudget) -> AuditResult<Self> {
        Ok(Self {
            mechanism: DifferentialPrivacy::new(mechanism.epsilon, mechanism.delta),
            accountant: PrivacyAccountant::new(budget).map_err(query_error)?,
        })
    }

    /// Number of releases made.
    pub fn releases(&self) -> u64 {
        self.accountant.releases()
    }

    /// A noisy count of the records that satisfy `predicate`.
    pub fn count(
        &mut self,
        records: &[AuditRecord],
        predicate: impl Fn(&AuditRecord) -> bool,
    ) -> AuditResult<DpQueryResult> {
        let count = records.iter().filter(|r| predicate(r)).count();
        let value = self.mechanism.count_with(&mut self.accountant, count)?;
        Ok(self.mechanism.released(value, NoiseMechanism::Laplace))
    }

    /// A noisy sum of values clamped into `[lower, upper]`.
    pub fn sum(
        &mut self,
        records: &[AuditRecord],
        lower: f64,
        upper: f64,
        extractor: impl Fn(&AuditRecord) -> f64,
    ) -> AuditResult<DpQueryResult> {
        let value =
            self.mechanism
                .sum_with(&mut self.accountant, records, (lower, upper), extractor)?;
        Ok(self.mechanism.released(value, NoiseMechanism::Laplace))
    }

    /// A noisy mean of values clamped into `[lower, upper]`.
    pub fn mean(
        &mut self,
        records: &[AuditRecord],
        lower: f64,
        upper: f64,
        extractor: impl Fn(&AuditRecord) -> f64,
    ) -> AuditResult<DpQueryResult> {
        let value =
            self.mechanism
                .mean_with(&mut self.accountant, records, (lower, upper), extractor)?;
        Ok(self.mechanism.released(value, NoiseMechanism::Laplace))
    }

    /// Noisy counts for exactly the keys of `keys` (which must not be derived
    /// from the data); records with other keys are left out. ε-differentially
    /// private.
    pub fn histogram<K>(
        &mut self,
        records: &[AuditRecord],
        keys: &[K],
        extractor: impl Fn(&AuditRecord) -> K,
    ) -> AuditResult<HashMap<K, DpQueryResult>>
    where
        K: Eq + std::hash::Hash + Clone,
    {
        let mut index: HashMap<&K, usize> = HashMap::new();
        for (i, key) in keys.iter().enumerate() {
            if index.insert(key, i).is_some() {
                return Err(AuditError::QueryError(
                    "differential privacy: a histogram key is listed twice".to_string(),
                ));
            }
        }
        let mut counts = vec![0u64; keys.len()];
        for record in records {
            if let Some(&i) = index.get(&extractor(record)) {
                counts[i] += 1;
            }
        }
        let noisy = self
            .mechanism
            .histogram_with(&mut self.accountant, &counts)?;
        Ok(keys
            .iter()
            .cloned()
            .zip(noisy)
            .map(|(k, n)| {
                let value = n.max(0) as f64;
                (k, self.mechanism.released(value, NoiseMechanism::Laplace))
            })
            .collect())
    }

    /// A sum of values clamped into `[lower, upper]` with discrete Gaussian
    /// noise calibrated for the mechanism's (ε, δ). Needs a session made by
    /// [`DifferentialPrivacy::approximate_session`] and δ > 0.
    pub fn gaussian_sum(
        &mut self,
        records: &[AuditRecord],
        lower: f64,
        upper: f64,
        extractor: impl Fn(&AuditRecord) -> f64,
    ) -> AuditResult<DpQueryResult> {
        let (values, bounds, resolution) = encode_bounded(records, lower, upper, extractor)?;
        let sensitivity = bounds
            .sum_sensitivity(Neighbouring::AddRemove)
            .map_err(query_error)?;
        let delta = Delta::from_f64(self.mechanism.delta).map_err(query_error)?;
        let gaussian = GaussianMechanism::approximate(
            epsilon_of(self.mechanism.epsilon)?,
            delta,
            u128::from(sensitivity) * u128::from(sensitivity),
        )
        .map_err(query_error)?;
        let total: i128 = values.iter().map(|&v| i128::from(v)).sum();
        let total = i64::try_from(total).map_err(|_| {
            AuditError::QueryError("differential privacy: the sum is too large".to_string())
        })?;
        let noisy = gaussian
            .release_with(&mut self.accountant, total, &mut SystemRandom)
            .map_err(query_error)?;
        Ok(self
            .mechanism
            .released(resolution.decode(noisy), NoiseMechanism::Gaussian))
    }
}

/// Result of a differentially private query
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DpQueryResult {
    /// Noisy (private) value; NaN when nothing could be released.
    #[serde(deserialize_with = "nan_from_null")]
    pub value: f64,
    /// Always `None` in results of this crate: the true value is never
    /// released (0.1.6 filled it in and serialised it). The field remains for
    /// values that callers build themselves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub true_value: Option<f64>,
    /// Epsilon used
    pub epsilon: f64,
    /// Delta used
    pub delta: f64,
    /// Noise mechanism
    pub mechanism: NoiseMechanism,
}

impl DpQueryResult {
    /// Get the relative error between noisy and true values
    pub fn relative_error(&self) -> Option<f64> {
        self.true_value.map(|true_val| {
            if true_val != 0.0 {
                ((self.value - true_val) / true_val).abs()
            } else {
                0.0
            }
        })
    }

    /// Get the absolute error between noisy and true values
    pub fn absolute_error(&self) -> Option<f64> {
        self.true_value
            .map(|true_val| (self.value - true_val).abs())
    }
}

/// serde_json writes NaN as `null`.
fn nan_from_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or(f64::NAN))
}

/// Noise mechanism used for differential privacy
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum NoiseMechanism {
    /// Laplace mechanism (for ε-DP)
    Laplace,
    /// Gaussian mechanism (for (ε,δ)-DP)
    Gaussian,
    /// Exponential mechanism (for categorical queries)
    Exponential,
}

/// Privacy budget tracker for managing multiple queries
pub struct PrivacyBudgetTracker {
    total_budget: f64,
    consumed: f64,
    queries: Vec<QueryRecord>,
}

impl PrivacyBudgetTracker {
    /// Create a new privacy budget tracker
    pub fn new(total_budget: f64) -> Self {
        Self {
            total_budget,
            consumed: 0.0,
            queries: Vec::new(),
        }
    }

    /// Record a query and consume budget
    pub fn record_query(&mut self, epsilon: f64, description: String) -> AuditResult<()> {
        if !(epsilon.is_finite() && epsilon > 0.0) {
            return Err(crate::AuditError::QueryError(format!(
                "a query must cost a positive epsilon, not {epsilon}"
            )));
        }
        if self.consumed + epsilon > self.total_budget {
            return Err(crate::AuditError::QueryError(
                "Privacy budget exceeded".to_string(),
            ));
        }

        self.consumed += epsilon;
        self.queries.push(QueryRecord {
            epsilon,
            description,
            timestamp: chrono::Utc::now(),
        });

        Ok(())
    }

    /// Get remaining budget
    pub fn remaining_budget(&self) -> f64 {
        self.total_budget - self.consumed
    }

    /// Get consumed budget
    pub fn consumed_budget(&self) -> f64 {
        self.consumed
    }

    /// Get query history
    pub fn query_history(&self) -> &[QueryRecord] {
        &self.queries
    }

    /// Reset the budget (use with caution!)
    pub fn reset(&mut self) {
        self.consumed = 0.0;
        self.queries.clear();
    }
}

/// Record of a privacy-consuming query
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryRecord {
    pub epsilon: f64,
    pub description: String,
    pub timestamp: chrono::DateTime<chrono::Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use uuid::Uuid;

    fn create_test_records(count: usize) -> Vec<AuditRecord> {
        (0..count)
            .map(|i| {
                AuditRecord::new(
                    EventType::AutomaticDecision,
                    Actor::System {
                        component: "test".to_string(),
                    },
                    format!("statute-{}", i % 3),
                    Uuid::new_v4(),
                    DecisionContext::default(),
                    DecisionResult::Deterministic {
                        effect_applied: "approved".to_string(),
                        parameters: HashMap::new(),
                    },
                    None,
                )
            })
            .collect()
    }

    /// A mechanism whose noise is almost surely zero.
    fn exact() -> DifferentialPrivacy {
        DifferentialPrivacy::new(1000.0, 1e-5)
    }

    #[test]
    fn test_count_query() {
        let records = create_test_records(100);
        let result = exact().count_query(&records, |r| r.statute_id.starts_with("statute-0"));
        assert_eq!(result.value, 34.0);
        assert!(result.true_value.is_none());
        assert_eq!(result.epsilon, 1000.0);
    }

    #[test]
    fn test_histogram_query() {
        let records = create_test_records(90);
        let histogram = exact().histogram_query(&records, |r| r.statute_id.clone());
        assert_eq!(histogram.len(), 3);
        for result in histogram.values() {
            assert_eq!(result.value, 30.0);
            assert!(result.true_value.is_none());
        }
    }

    #[test]
    fn rare_keys_and_a_zero_delta_release_nothing() {
        let records = create_test_records(2);
        let dp = DifferentialPrivacy::standard();
        // Threshold 1 + ceil(ln(1 / (1e-5 (1 + e^-1)))) = 13; a key with one
        // record passes it with probability about 1e-5.
        assert_eq!(dp.release_threshold(), 13.0);
        assert!(dp.histogram_query(&records, |r| r.id).len() <= 1);
        let pure = DifferentialPrivacy::new(1000.0, 0.0);
        assert!(
            pure.histogram_query(&records, |r| r.statute_id.clone())
                .is_empty()
        );
    }

    #[test]
    fn values_are_clamped_to_the_bounds_that_set_the_noise() {
        let records = create_test_records(10);
        let dp = exact();
        // Out of range values are clamped to 1.
        assert!((dp.sum_query(&records, |_| 1e9).value - 10.0).abs() < 0.1);
        assert!((dp.average_query(&records, |_| 0.25).value - 0.25).abs() < 0.01);
        let mut session = dp.session(1e6).expect("session");
        let sum = session.sum(&records, -5.0, 5.0, |_| -100.0).expect("sum");
        assert!((sum.value + 50.0).abs() < 0.5, "{}", sum.value);
        assert!(session.sum(&records, 2.0, 1.0, |_| 0.0).is_err());
    }

    #[test]
    fn the_noise_has_the_variance_of_the_laplace_distribution() {
        // Discrete Laplace with scale 1: variance 2 e^-1 / (1 - e^-1)^2 = 1.8413.
        let dp = DifferentialPrivacy::standard();
        let records = create_test_records(1000);
        let n = 4000;
        let errors: Vec<f64> = (0..n)
            .map(|_| dp.count_query(&records, |_| true).value - 1000.0)
            .collect();
        let mean = errors.iter().sum::<f64>() / f64::from(n);
        let variance = errors.iter().map(|e| (e - mean).powi(2)).sum::<f64>() / f64::from(n);
        assert!(mean.abs() < 0.15, "{mean}");
        assert!((1.5..2.25).contains(&variance), "{variance}");
    }

    #[test]
    fn a_session_refuses_to_exceed_its_budget() {
        let records = create_test_records(10);
        let mut session = DifferentialPrivacy::standard()
            .session(2.0)
            .expect("session");
        session.count(&records, |_| true).expect("first");
        session
            .histogram(&records, &["statute-0".to_string()], |r| {
                r.statute_id.clone()
            })
            .expect("second");
        let refused = session.count(&records, |_| true).expect_err("over budget");
        assert!(refused.to_string().contains("budget"), "{refused}");
        assert_eq!(session.releases(), 2);
    }

    #[test]
    fn gaussian_noise_needs_an_approximate_budget() {
        let records = create_test_records(10);
        let dp = DifferentialPrivacy::standard();
        let mut pure = dp.session(5.0).expect("session");
        assert!(pure.gaussian_sum(&records, 0.0, 1.0, |_| 1.0).is_err());
        let mut approximate = dp.approximate_session(5.0, 1e-4).expect("session");
        let result = approximate
            .gaussian_sum(&records, 0.0, 1.0, |_| 1.0)
            .expect("release");
        assert!(matches!(result.mechanism, NoiseMechanism::Gaussian));
        assert!((result.value - 10.0).abs() < 100.0);
    }

    #[test]
    fn a_nan_result_survives_json() {
        let result = DifferentialPrivacy::standard().released(f64::NAN, NoiseMechanism::Laplace);
        let json = serde_json::to_string(&result).expect("json");
        let back: DpQueryResult = serde_json::from_str(&json).expect("back");
        assert!(back.value.is_nan());
    }

    #[test]
    fn the_tracker_refuses_costs_that_would_refund_the_budget() {
        let mut tracker = PrivacyBudgetTracker::new(1.0);
        for bad in [-1.0, 0.0, f64::NAN, f64::INFINITY] {
            assert!(tracker.record_query(bad, "q".to_string()).is_err());
        }
        assert_eq!(tracker.consumed_budget(), 0.0);
    }

    #[test]
    fn test_privacy_parameters() {
        let strong = DifferentialPrivacy::strong();
        assert_eq!(strong.epsilon, 0.1);

        let standard = DifferentialPrivacy::standard();
        assert_eq!(standard.epsilon, 1.0);

        let weak = DifferentialPrivacy::weak();
        assert_eq!(weak.epsilon, 5.0);
    }

    #[test]
    fn test_privacy_budget_tracker() {
        let mut tracker = PrivacyBudgetTracker::new(5.0);

        // First query
        tracker
            .record_query(1.0, "count query".to_string())
            .unwrap();
        assert_eq!(tracker.consumed_budget(), 1.0);
        assert_eq!(tracker.remaining_budget(), 4.0);

        // Second query
        tracker
            .record_query(2.0, "histogram query".to_string())
            .unwrap();
        assert_eq!(tracker.consumed_budget(), 3.0);
        assert_eq!(tracker.remaining_budget(), 2.0);

        // Third query exceeds budget
        let result = tracker.record_query(3.0, "sum query".to_string());
        assert!(result.is_err());

        assert_eq!(tracker.query_history().len(), 2);
    }

    #[test]
    fn test_budget_reset() {
        let mut tracker = PrivacyBudgetTracker::new(5.0);
        tracker.record_query(2.0, "test query".to_string()).unwrap();
        assert_eq!(tracker.consumed_budget(), 2.0);

        tracker.reset();
        assert_eq!(tracker.consumed_budget(), 0.0);
        assert_eq!(tracker.query_history().len(), 0);
    }

    #[test]
    fn test_query_result_errors() {
        let result = DpQueryResult {
            value: 105.0,
            true_value: Some(100.0),
            epsilon: 1.0,
            delta: 1e-5,
            mechanism: NoiseMechanism::Laplace,
        };

        assert_eq!(result.absolute_error().unwrap(), 5.0);
        assert_eq!(result.relative_error().unwrap(), 0.05);
    }
}
