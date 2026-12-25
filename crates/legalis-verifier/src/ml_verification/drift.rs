//! Drift between a reference sample and a current sample
//! ([`DriftDetector`]).
//!
//! * **Covariate shift** (P(X)): each feature is modelled as a Gaussian with
//!   the sample mean and variance; the measure is the mean over the features
//!   of `KL(reference || current) = (ln(v2/v1) + (v1 + (m1 - m2)²)/v2 - 1)/2`
//!   (an approximation: a change that keeps mean and variance is not seen).
//!   A feature that is constant in both samples has divergence 0 when the
//!   constants are equal and infinite otherwise; a feature constant in one
//!   sample only has infinite divergence.
//! * **Prior shift** (P(Y)): the Kullback-Leibler divergence of the label
//!   rates, with `0·ln 0 = 0`, infinite when the reference has a label the
//!   current sample lacks.
//! * **Label drift**: the total variation distance `|p1 - p2|` of the label
//!   rates.
//! * **Concept drift** (P(Y|X)): the largest drop of the model's accuracy
//!   from the reference to the current sample, over all rows and over the
//!   rows of each predicted class. It needs the model's predictions; a
//!   change of P(Y|X) that leaves every one of these accuracies alone is
//!   not seen, and a covariate shift can lower them too.
//!
//! A measure above `drift_threshold` counts as drift.

use super::{DriftDetectionResult, DriftDetector, DriftType};
use crate::checks::NOT_CHECKED_PREFIX;
use crate::error::VerifierError;

/// A labelled sample with the model's predictions, for
/// [`DriftDetector::detect_drift_with_predictions`]. The three slices have
/// one entry per row.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct LabelledSample<'a> {
    /// The rows of features.
    pub data: &'a [Vec<f64>],
    /// The model's prediction for each row.
    pub predictions: &'a [bool],
    /// The true label of each row.
    pub labels: &'a [bool],
}

impl<'a> LabelledSample<'a> {
    /// A sample of rows, predictions and true labels.
    #[must_use]
    pub fn new(data: &'a [Vec<f64>], predictions: &'a [bool], labels: &'a [bool]) -> Self {
        Self {
            data,
            predictions,
            labels,
        }
    }

    fn check(&self, which: &str) -> Result<(), VerifierError> {
        let n = self.data.len();
        if self.predictions.len() != n || self.labels.len() != n {
            return Err(VerifierError::invalid_input(format!(
                "the {which} sample has {n} rows, {} predictions and {} labels",
                self.predictions.len(),
                self.labels.len()
            )));
        }
        Ok(())
    }

    /// The accuracy over the rows with prediction `class` (all rows for
    /// `None`); `None` when there is no such row.
    fn accuracy(&self, class: Option<bool>) -> Option<f64> {
        let (mut rows, mut correct) = (0usize, 0usize);
        for (p, y) in self.predictions.iter().zip(self.labels) {
            if class.is_none_or(|c| c == *p) {
                rows += 1;
                correct += usize::from(p == y);
            }
        }
        (rows > 0).then(|| correct as f64 / rows as f64)
    }
}

impl DriftDetector {
    /// As [`DriftDetector::try_detect_drift`], for callers of 0.1.6. When
    /// the samples cannot be compared the result reports drift
    /// (`drift_detected` is true, `drift_magnitude` is NaN) with a
    /// recommendation that starts with "not checked: ".
    pub fn detect_drift(
        &self,
        reference_data: &[Vec<f64>],
        current_data: &[Vec<f64>],
        reference_labels: &[bool],
        current_labels: &[bool],
    ) -> DriftDetectionResult {
        self.try_detect_drift(
            reference_data,
            current_data,
            reference_labels,
            current_labels,
        )
        .unwrap_or_else(|e| DriftDetectionResult {
            drift_detected: true,
            drift_type: Vec::new(),
            drift_magnitude: f64::NAN,
            recommendation: format!("{NOT_CHECKED_PREFIX}{e}"),
        })
    }

    /// Covariate shift and prior shift between two samples (see the
    /// [module documentation](self)).
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when a sample or its labels are empty,
    /// the rows do not all have the same positive width, or a value is not
    /// finite.
    pub fn try_detect_drift(
        &self,
        reference_data: &[Vec<f64>],
        current_data: &[Vec<f64>],
        reference_labels: &[bool],
        current_labels: &[bool],
    ) -> Result<DriftDetectionResult, VerifierError> {
        let mut found = Vec::new();
        let covariate = covariate_divergence(reference_data, current_data)?;
        if covariate > self.config.drift_threshold {
            found.push((
                covariate,
                DriftType::CovariateShift {
                    kl_divergence: covariate,
                },
            ));
        }
        let (p, q) = (
            positive_rate(reference_labels, "reference")?,
            positive_rate(current_labels, "current")?,
        );
        let prior = bernoulli_divergence(p, q);
        if prior > self.config.drift_threshold {
            found.push((
                prior,
                DriftType::PriorShift {
                    kl_divergence: prior,
                },
            ));
        }
        Ok(result(found))
    }

    /// Every drift of the [module documentation](self): covariate and prior
    /// shift, label drift and concept drift.
    ///
    /// # Errors
    ///
    /// As [`DriftDetector::try_detect_drift`], and
    /// [`VerifierError::InvalidInput`] when a sample does not have one
    /// prediction and one label per row.
    pub fn detect_drift_with_predictions(
        &self,
        reference: LabelledSample<'_>,
        current: LabelledSample<'_>,
    ) -> Result<DriftDetectionResult, VerifierError> {
        reference.check("reference")?;
        current.check("current")?;
        let base = self.try_detect_drift(
            reference.data,
            current.data,
            reference.labels,
            current.labels,
        )?;
        let mut found: Vec<(f64, DriftType)> = base
            .drift_type
            .into_iter()
            .map(|t| (base.drift_magnitude, t))
            .collect();
        let change = (positive_rate(reference.labels, "reference")?
            - positive_rate(current.labels, "current")?)
        .abs();
        if change > self.config.drift_threshold {
            found.push((
                change,
                DriftType::LabelDrift {
                    distribution_change: change,
                },
            ));
        }
        let drop = [None, Some(true), Some(false)]
            .into_iter()
            .filter_map(|class| Some(reference.accuracy(class)? - current.accuracy(class)?))
            .fold(0.0, f64::max);
        if drop > self.config.drift_threshold {
            found.push((
                drop,
                DriftType::ConceptDrift {
                    accuracy_drop: drop,
                },
            ));
        }
        Ok(result(found))
    }
}

fn result(found: Vec<(f64, DriftType)>) -> DriftDetectionResult {
    let drift_magnitude = found.iter().map(|(m, _)| *m).fold(0.0, f64::max);
    let drift_detected = !found.is_empty();
    DriftDetectionResult {
        drift_detected,
        drift_type: found.into_iter().map(|(_, t)| t).collect(),
        drift_magnitude,
        recommendation: if drift_detected {
            "Model retraining recommended due to detected drift"
        } else {
            "No significant drift detected; model remains valid"
        }
        .to_string(),
    }
}

fn positive_rate(labels: &[bool], which: &str) -> Result<f64, VerifierError> {
    if labels.is_empty() {
        return Err(VerifierError::invalid_input(format!(
            "the {which} sample has no labels"
        )));
    }
    Ok(labels.iter().filter(|&&l| l).count() as f64 / labels.len() as f64)
}

/// `KL(Bernoulli(p) || Bernoulli(q))`.
fn bernoulli_divergence(p: f64, q: f64) -> f64 {
    let term = |p: f64, q: f64| {
        if p == 0.0 {
            0.0
        } else if q == 0.0 {
            f64::INFINITY
        } else {
            p * (p / q).ln()
        }
    };
    (term(p, q) + term(1.0 - p, 1.0 - q)).max(0.0)
}

/// The mean over the features of the Gaussian divergence.
fn covariate_divergence(a: &[Vec<f64>], b: &[Vec<f64>]) -> Result<f64, VerifierError> {
    let (Some(first), Some(_)) = (a.first(), b.first()) else {
        return Err(VerifierError::invalid_input("a sample has no rows"));
    };
    let width = first.len();
    if width == 0 || a.iter().chain(b).any(|row| row.len() != width) {
        return Err(VerifierError::invalid_input(
            "the rows of the samples do not all have the same positive width",
        ));
    }
    if a.iter().chain(b).flatten().any(|v| !v.is_finite()) {
        return Err(VerifierError::invalid_input("a value is not finite"));
    }
    let total: f64 = (0..width)
        .map(|f| {
            let column = |rows: &[Vec<f64>]| rows.iter().map(|r| r[f]).collect::<Vec<f64>>();
            gaussian_divergence(&column(a), &column(b))
        })
        .sum();
    if total.is_nan() {
        return Err(VerifierError::invalid_input(
            "the divergence of the samples is not a number",
        ));
    }
    Ok(total / width as f64)
}

/// `KL(N(m1, v1) || N(m2, v2))` with the moments of two non-empty finite
/// samples. Constant samples are recognised by comparing values, not by a
/// computed variance of zero.
fn gaussian_divergence(a: &[f64], b: &[f64]) -> f64 {
    let constant = |x: &[f64]| x.iter().all(|v| *v == x[0]);
    match (constant(a), constant(b)) {
        (true, true) if a[0] == b[0] => return 0.0,
        (false, false) => {}
        _ => return f64::INFINITY,
    }
    // The divergence does not change under a common shift and scale; both
    // keep the squares away from overflow and underflow.
    let centre = a[0] / 2.0;
    let shifted = |x: &[f64]| x.iter().map(|v| v / 2.0 - centre).collect::<Vec<f64>>();
    let (a, b) = (shifted(a), shifted(b));
    let scale = a.iter().chain(&b).fold(0.0f64, |m, v| m.max(v.abs()));
    let moments = |x: &[f64]| {
        let n = x.len() as f64;
        let mean = x.iter().map(|v| v / scale).sum::<f64>() / n;
        let variance = x.iter().map(|v| (v / scale - mean).powi(2)).sum::<f64>() / n;
        (mean, variance)
    };
    let ((m1, v1), (m2, v2)) = (moments(&a), moments(&b));
    if v1 == 0.0 || v2 == 0.0 {
        // One spread is beyond the range of f64 below the other.
        return f64::INFINITY;
    }
    ((((v2 / v1).ln() + (v1 + (m1 - m2).powi(2)) / v2) - 1.0) / 2.0).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ml_verification::MLVerificationConfig;

    fn detector() -> DriftDetector {
        DriftDetector::new(MLVerificationConfig::default())
    }

    #[test]
    fn divergences_match_values_computed_by_hand() {
        // N(0, 1) against N(1, 4): (ln 4 + (1 + 1)/4 - 1)/2.
        let d = gaussian_divergence(&[-1.0, 1.0], &[-1.0, 3.0]);
        assert!((d - (4f64.ln() - 0.5) / 2.0).abs() < 1e-12, "{d}");
        // The same samples, scaled far down and far up.
        for s in [1e-200, 1e200] {
            let e = gaussian_divergence(&[-s, s], &[-s, 3.0 * s]);
            assert!((d - e).abs() < 1e-12, "{s:e}: {e}");
        }
        let k = bernoulli_divergence(0.5, 0.25);
        assert!((k - 0.5 * (4f64 / 3.0).ln()).abs() < 1e-12, "{k}");
        assert_eq!(bernoulli_divergence(0.0, 1.0), f64::INFINITY);
        assert_eq!(bernoulli_divergence(1.0, 1.0), 0.0);
    }

    #[test]
    fn concept_and_label_drift_are_measured() -> Result<(), VerifierError> {
        let data: Vec<Vec<f64>> = (0..8).map(|i| vec![f64::from(i)]).collect();
        let predictions = [true, true, true, true, false, false, false, false];
        let good = LabelledSample::new(&data, &predictions, &predictions);
        let none = detector().detect_drift_with_predictions(good, good)?;
        assert!(!none.drift_detected, "{none:?}");

        // Same rows, same label rate, other labels: only P(Y|X) changed.
        let flipped = [false, false, true, true, true, true, false, false];
        let r = detector().detect_drift_with_predictions(
            good,
            LabelledSample::new(&data, &predictions, &flipped),
        )?;
        assert!(
            matches!(r.drift_type[..], [DriftType::ConceptDrift { accuracy_drop }] if accuracy_drop == 0.5),
            "{r:?}"
        );

        // Better on one predicted class, worse on the other: the overall
        // accuracy is 0.75 in both samples.
        let before = [true, true, true, true, true, true, false, false];
        let after = [false, false, true, true, false, false, false, false];
        let r = detector().detect_drift_with_predictions(
            LabelledSample::new(&data, &predictions, &before),
            LabelledSample::new(&data, &predictions, &after),
        )?;
        assert!(
            r.drift_type.iter().any(
                |t| matches!(t, DriftType::ConceptDrift { accuracy_drop } if *accuracy_drop == 0.5)
            ),
            "{r:?}"
        );
        // The label rate went from 6/8 to 2/8.
        assert!(
            r.drift_type
                .iter()
                .any(|t| matches!(t, DriftType::LabelDrift { distribution_change } if *distribution_change == 0.5)),
            "{r:?}"
        );
        Ok(())
    }

    #[test]
    fn samples_with_missing_labels_are_refused() {
        let data = vec![vec![1.0], vec![2.0]];
        let full = LabelledSample::new(&data, &[true, false], &[true, false]);
        let short = LabelledSample::new(&data, &[true, false], &[true]);
        assert!(
            detector()
                .detect_drift_with_predictions(full, short)
                .is_err()
        );
        assert!(
            detector()
                .detect_drift_with_predictions(short, full)
                .is_err()
        );
        assert!(
            detector()
                .try_detect_drift(&data, &[vec![1.0, 2.0]], &[true], &[true])
                .is_err()
        );
    }
}
