//! Group fairness of binary predictions ([`FairnessVerifier`]).
//!
//! For every protected attribute the rows split into two groups (the
//! attribute false, the attribute true). With `Ŷ` the prediction and `Y` the
//! true label:
//!
//! * **demographic parity**: `P(Ŷ=1 | group)` is equal;
//! * **equal opportunity**: the true positive rate `P(Ŷ=1 | Y=1, group)` is
//!   equal (Hardt, Price and Srebro, "Equality of Opportunity in Supervised
//!   Learning", NIPS 2016);
//! * **equalized odds**: the true positive rate and the false positive rate
//!   `P(Ŷ=1 | Y=0, group)` are equal (ibid.);
//! * **calibration**: `P(Y=1 | Ŷ=ŷ, group)` is equal, for `ŷ = 1` and for
//!   `ŷ = 0` (one metric each, in this order).
//!
//! Equal means a difference of at most `fairness_threshold`. A rate over no
//! rows is undefined: the metric is left out, a violation says that it was
//! not checked, and the result is not fair.

use super::{FairnessMetric, FairnessVerificationResult, FairnessVerifier, FairnessViolation};
use crate::checks::NOT_CHECKED_PREFIX;
use crate::error::VerifierError;

type Predictions = [(Vec<f64>, bool)];
type ProtectedAttributes = [(String, Vec<bool>)];

/// The share of the selected rows that satisfy `hit`.
fn rate(n: usize, selected: impl Fn(usize) -> bool, hit: impl Fn(usize) -> bool) -> Option<f64> {
    let rows: Vec<usize> = (0..n).filter(|&i| selected(i)).collect();
    (!rows.is_empty()).then(|| rows.iter().filter(|&&i| hit(i)).count() as f64 / rows.len() as f64)
}

/// The metrics and violations found so far.
struct Findings {
    threshold: f64,
    metrics: Vec<FairnessMetric>,
    violations: Vec<FairnessViolation>,
}

impl Findings {
    fn compare(&mut self, kind: &str, what: &str, attribute: &str, difference: f64) {
        if difference > self.threshold {
            self.violations.push(FairnessViolation {
                fairness_type: kind.to_string(),
                attribute: attribute.to_string(),
                severity: difference,
                description: format!(
                    "{what} differs by {:.1}% between groups for attribute '{attribute}'",
                    difference * 100.0
                ),
            });
        }
    }

    fn unchecked(&mut self, kind: &str, attribute: &str, reason: &str) {
        self.violations.push(FairnessViolation {
            fairness_type: kind.to_string(),
            attribute: attribute.to_string(),
            severity: 1.0,
            description: format!("{NOT_CHECKED_PREFIX}{reason}"),
        });
    }

    fn finish(self, attributes: &ProtectedAttributes) -> FairnessVerificationResult {
        FairnessVerificationResult {
            is_fair: self.violations.is_empty(),
            metrics: self.metrics,
            violations: self.violations,
            protected_attributes: attributes.iter().map(|(name, _)| name.clone()).collect(),
        }
    }
}

impl FairnessVerifier {
    /// Demographic parity, as [`FairnessVerifier::try_verify_fairness`], for
    /// callers of 0.1.6. When it cannot be computed the result is not fair
    /// and its only violation starts with "not checked: ".
    pub fn verify_fairness(
        &self,
        predictions: &[(Vec<f64>, bool)],
        protected_attributes: &[(String, Vec<bool>)],
    ) -> FairnessVerificationResult {
        self.try_verify_fairness(predictions, protected_attributes)
            .unwrap_or_else(|e| {
                let mut findings = self.findings();
                findings.unchecked("Demographic Parity", "", &e.to_string());
                findings.finish(protected_attributes)
            })
    }

    /// Demographic parity of `predictions` for every protected attribute
    /// (see the [module documentation](self)). The metrics that need true
    /// labels are computed by
    /// [`FairnessVerifier::verify_fairness_with_labels`].
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when there are no predictions, no
    /// protected attributes, or an attribute does not have one value per
    /// prediction.
    pub fn try_verify_fairness(
        &self,
        predictions: &[(Vec<f64>, bool)],
        protected_attributes: &[(String, Vec<bool>)],
    ) -> Result<FairnessVerificationResult, VerifierError> {
        check(predictions, protected_attributes)?;
        let mut findings = self.findings();
        for (name, member) in protected_attributes {
            parity(&mut findings, predictions, name, member);
        }
        Ok(findings.finish(protected_attributes))
    }

    /// Demographic parity, equal opportunity, equalized odds and calibration
    /// of `predictions` against the true `labels` for every protected
    /// attribute (see the [module documentation](self)).
    ///
    /// # Errors
    ///
    /// As [`FairnessVerifier::try_verify_fairness`], and
    /// [`VerifierError::InvalidInput`] when there is not one label per
    /// prediction.
    pub fn verify_fairness_with_labels(
        &self,
        predictions: &[(Vec<f64>, bool)],
        labels: &[bool],
        protected_attributes: &[(String, Vec<bool>)],
    ) -> Result<FairnessVerificationResult, VerifierError> {
        check(predictions, protected_attributes)?;
        let n = predictions.len();
        if labels.len() != n {
            return Err(VerifierError::invalid_input(format!(
                "{n} predictions and {} labels",
                labels.len()
            )));
        }
        let mut findings = self.findings();
        for (name, member) in protected_attributes {
            parity(&mut findings, predictions, name, member);
            // P(prediction | label, group) and P(label | prediction, group).
            let predicted = |label: bool, group: bool| {
                rate(
                    n,
                    |i| labels[i] == label && member[i] == group,
                    |i| predictions[i].1,
                )
            };
            let actual = |prediction: bool, group: bool| {
                rate(
                    n,
                    |i| predictions[i].1 == prediction && member[i] == group,
                    |i| labels[i],
                )
            };

            let tpr = predicted(true, false).zip(predicted(true, true));
            let fpr = predicted(false, false).zip(predicted(false, true));
            match tpr {
                Some((a, b)) => {
                    let difference = (a - b).abs();
                    findings.metrics.push(FairnessMetric::EqualOpportunity {
                        attribute: name.clone(),
                        group1_tpr: a,
                        group2_tpr: b,
                        difference,
                    });
                    findings.compare("Equal Opportunity", "True positive rate", name, difference);
                }
                None => findings.unchecked(
                    "Equal Opportunity",
                    name,
                    "a group has no row with a positive label, so its true positive rate is undefined",
                ),
            }
            match (tpr, fpr) {
                (Some((t1, t2)), Some((f1, f2))) => {
                    let (tpr_difference, fpr_difference) = ((t1 - t2).abs(), (f1 - f2).abs());
                    findings.metrics.push(FairnessMetric::EqualizedOdds {
                        attribute: name.clone(),
                        tpr_difference,
                        fpr_difference,
                    });
                    findings.compare(
                        "Equalized Odds",
                        "True or false positive rate",
                        name,
                        tpr_difference.max(fpr_difference),
                    );
                }
                _ => findings.unchecked(
                    "Equalized Odds",
                    name,
                    "a group lacks rows with a positive or with a negative label, so a rate is undefined",
                ),
            }
            for prediction in [true, false] {
                match actual(prediction, false).zip(actual(prediction, true)) {
                    Some((a, b)) => {
                        let difference = (a - b).abs();
                        findings.metrics.push(FairnessMetric::Calibration {
                            attribute: name.clone(),
                            group1_calibration: a,
                            group2_calibration: b,
                            difference,
                        });
                        findings.compare(
                            "Calibration",
                            &format!("Rate of positive labels among predictions of {prediction}"),
                            name,
                            difference,
                        );
                    }
                    None => findings.unchecked(
                        "Calibration",
                        name,
                        &format!("a group has no prediction of {prediction}"),
                    ),
                }
            }
        }
        Ok(findings.finish(protected_attributes))
    }

    fn findings(&self) -> Findings {
        Findings {
            threshold: self.config.fairness_threshold,
            metrics: Vec::new(),
            violations: Vec::new(),
        }
    }
}

fn check(predictions: &Predictions, attributes: &ProtectedAttributes) -> Result<(), VerifierError> {
    if predictions.is_empty() {
        return Err(VerifierError::invalid_input("there are no predictions"));
    }
    if attributes.is_empty() {
        return Err(VerifierError::invalid_input(
            "there is no protected attribute to compare groups by",
        ));
    }
    for (name, values) in attributes {
        if values.len() != predictions.len() {
            return Err(VerifierError::invalid_input(format!(
                "{} predictions and {} values of attribute {name:?}",
                predictions.len(),
                values.len()
            )));
        }
    }
    Ok(())
}

fn parity(findings: &mut Findings, predictions: &Predictions, name: &str, member: &[bool]) {
    let positive = |group: bool| {
        rate(
            predictions.len(),
            |i| member[i] == group,
            |i| predictions[i].1,
        )
    };
    match positive(false).zip(positive(true)) {
        Some((group1_rate, group2_rate)) => {
            let difference = (group1_rate - group2_rate).abs();
            findings.metrics.push(FairnessMetric::DemographicParity {
                attribute: name.to_string(),
                group1_rate,
                group2_rate,
                difference,
            });
            findings.compare("Demographic Parity", "Prediction rate", name, difference);
        }
        None => findings.unchecked(
            "Demographic Parity",
            name,
            "one of the two groups has no rows, so its prediction rate is undefined",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ml_verification::MLVerificationConfig;

    fn verifier() -> FairnessVerifier {
        FairnessVerifier::new(MLVerificationConfig::default())
    }

    fn rows(predictions: &[u8]) -> Vec<(Vec<f64>, bool)> {
        predictions.iter().map(|p| (vec![], *p == 1)).collect()
    }

    fn bools(v: &[u8]) -> Vec<bool> {
        v.iter().map(|x| *x == 1).collect()
    }

    fn attribute(v: &[u8]) -> Vec<(String, Vec<bool>)> {
        vec![("gender".to_string(), bools(v))]
    }

    /// Confusion matrices by hand. Group 0: 4 rows, TP 2, FN 0, FP 1, TN 1.
    /// Group 1: 4 rows, TP 1, FN 1, FP 0, TN 2.
    #[test]
    fn metrics_match_the_confusion_matrices() -> Result<(), VerifierError> {
        let group = attribute(&[0, 0, 0, 0, 1, 1, 1, 1]);
        let labels = bools(&[1, 1, 0, 0, 1, 1, 0, 0]);
        let predictions = rows(&[1, 1, 1, 0, 1, 0, 0, 0]);
        let r = verifier().verify_fairness_with_labels(&predictions, &labels, &group)?;
        assert!(!r.is_fair);
        assert_eq!(r.metrics.len(), 5);
        assert!(matches!(
            r.metrics[0],
            FairnessMetric::DemographicParity { group1_rate, group2_rate, .. }
                if group1_rate == 0.75 && group2_rate == 0.25
        ));
        assert!(matches!(
            r.metrics[1],
            FairnessMetric::EqualOpportunity { group1_tpr, group2_tpr, difference, .. }
                if group1_tpr == 1.0 && group2_tpr == 0.5 && difference == 0.5
        ));
        assert!(matches!(
            r.metrics[2],
            FairnessMetric::EqualizedOdds { tpr_difference, fpr_difference, .. }
                if tpr_difference == 0.5 && fpr_difference == 0.5
        ));
        assert!(matches!(
            r.metrics[3],
            FairnessMetric::Calibration { group1_calibration, group2_calibration, .. }
                if group1_calibration == 2.0 / 3.0 && group2_calibration == 1.0
        ));
        assert!(matches!(
            r.metrics[4],
            FairnessMetric::Calibration { group1_calibration, group2_calibration, .. }
                if group1_calibration == 0.0 && group2_calibration == 1.0 / 3.0
        ));
        assert_eq!(r.violations.len(), 5);
        assert_eq!(r.violations[0].severity, 0.5);
        Ok(())
    }

    /// Equal positive rates, yet the qualified of one group are refused.
    #[test]
    fn parity_does_not_hide_unequal_opportunity() -> Result<(), VerifierError> {
        let group = attribute(&[0, 0, 0, 0, 1, 1, 1, 1]);
        let labels = bools(&[1, 1, 0, 0, 1, 1, 0, 0]);
        let predictions = rows(&[1, 1, 0, 0, 0, 0, 1, 1]);
        assert!(
            verifier()
                .try_verify_fairness(&predictions, &group)?
                .is_fair
        );
        let r = verifier().verify_fairness_with_labels(&predictions, &labels, &group)?;
        assert!(!r.is_fair);
        assert!(
            r.violations
                .iter()
                .any(|v| v.fairness_type == "Equal Opportunity" && v.severity == 1.0)
        );
        // Perfect predictions are fair by every measure.
        let r = verifier().verify_fairness_with_labels(
            &rows(&[1, 1, 0, 0, 1, 1, 0, 0]),
            &labels,
            &group,
        )?;
        assert!(r.is_fair, "{:?}", r.violations);
        Ok(())
    }

    /// 0.1.6 gave an empty group the rate 0 and cut longer lists short.
    #[test]
    fn undefined_rates_and_unequal_lengths_are_not_fair() {
        let one_group = attribute(&[0, 0]);
        let r = verifier().verify_fairness(&rows(&[0, 0]), &one_group);
        assert!(!r.is_fair && r.metrics.is_empty());
        assert!(r.violations[0].description.starts_with("not checked: "));
        for (p, a) in [
            (rows(&[1, 0, 1]), attribute(&[0, 1])),
            (rows(&[]), attribute(&[])),
            (rows(&[1]), Vec::new()),
        ] {
            assert!(verifier().try_verify_fairness(&p, &a).is_err());
            let r = verifier().verify_fairness(&p, &a);
            assert!(!r.is_fair);
            assert!(r.violations[0].description.starts_with("not checked: "));
        }
        assert!(
            verifier()
                .verify_fairness_with_labels(&rows(&[1, 0]), &[true], &attribute(&[0, 1]))
                .is_err()
        );
        let no_positive = verifier()
            .verify_fairness_with_labels(&rows(&[1, 0]), &[false, true], &attribute(&[0, 1]))
            .expect("same lengths");
        assert!(
            no_positive
                .violations
                .iter()
                .any(|v| v.fairness_type == "Equal Opportunity"
                    && v.description.starts_with("not checked: "))
        );
    }
}
