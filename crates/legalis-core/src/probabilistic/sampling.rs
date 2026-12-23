//! Sampling from a Bayesian network: ancestral sampling and likelihood
//! weighting.
//!
//! **Ancestral sampling** draws every node in topological order from its
//! conditional probability given the already drawn parents, so that a
//! complete assignment has exactly the probability the network gives it.
//! **Likelihood weighting** (Fung and Chang 1989; Koller and Friedman,
//! algorithm 12.2) handles evidence: observed nodes are not drawn but set
//! to their observed value, and the sample is weighted by the probability
//! of that value given the drawn parents. The estimate of
//! `P(target | evidence)` is the weighted fraction of samples in which the
//! target is true; the effective sample size `(Σw)² / Σw²` measures how
//! much the weights cost. The interval is the Wilson score interval
//! (Wilson 1927) at 95 % for that effective size. It describes the samples
//! drawn: when the target is a rare event under the evidence and no sample
//! hit it, the interval is narrow around 0 although the true value may not
//! be; use [`BayesianNetwork::try_query`] when exactness matters.
//!
//! All randomness comes from a [`SimRng`](crate::sim_rng::SimRng), so a
//! run is reproducible from its seed. Nodes are visited in topological
//! order with ties broken by id, never in hash-map order.

use super::inference::{Plan, resolve_evidence};
use super::{BayesianNetwork, NetworkError};
use crate::sim_rng::SimRng;

/// The z value of a 95 % two-sided interval.
const Z_95: f64 = 1.959_963_984_540_054;

/// A likelihood-weighting estimate.
#[derive(Debug, Clone, PartialEq)]
pub struct WeightedEstimate {
    /// Estimated `P(target = true | evidence)`.
    pub probability: f64,
    /// Samples drawn.
    pub samples: usize,
    /// Samples with positive weight.
    pub positive_weight_samples: usize,
    /// Samples (with positive weight) in which the target was true.
    pub true_samples: usize,
    /// The effective sample size `(Σw)² / Σw²`.
    pub effective_sample_size: f64,
    /// Wilson score interval at 95 % for the effective sample size.
    pub interval: (f64, f64),
}

/// The Wilson score interval for proportion `p` of `n` observations.
pub(crate) fn wilson_interval(p: f64, n: f64) -> (f64, f64) {
    if n <= 0.0 {
        return (0.0, 1.0);
    }
    let z2 = Z_95 * Z_95;
    let denominator = 1.0 + z2 / n;
    let center = (p + z2 / (2.0 * n)) / denominator;
    let half = Z_95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / denominator;
    ((center - half).max(0.0), (center + half).min(1.0))
}

fn draw(rng: &mut SimRng, plan: &Plan, i: usize, config: usize) -> Result<bool, NetworkError> {
    let p = plan.tables[i][config];
    if p.is_nan() {
        return Err(plan.missing_row(i, config));
    }
    rng.gen_bool(p)
        .ok_or_else(|| NetworkError::InvalidProbability {
            context: format!("probability of {}", plan.ids[i]),
            value: p,
        })
}

/// The result of one run of likelihood weighting.
#[derive(Debug, Clone)]
pub(crate) struct Run {
    pub(crate) samples: usize,
    pub(crate) positive: usize,
    pub(crate) true_count: usize,
    pub(crate) sum_w: f64,
    pub(crate) sum_w_true: f64,
    pub(crate) sum_w2: f64,
}

impl Run {
    pub(crate) fn estimate(&self) -> Result<WeightedEstimate, NetworkError> {
        if self.sum_w <= 0.0 || self.positive == 0 {
            return Err(NetworkError::ZeroWeight);
        }
        let probability = (self.sum_w_true / self.sum_w).clamp(0.0, 1.0);
        let effective = self.sum_w * self.sum_w / self.sum_w2;
        Ok(WeightedEstimate {
            probability,
            samples: self.samples,
            positive_weight_samples: self.positive,
            true_samples: self.true_count,
            effective_sample_size: effective,
            interval: wilson_interval(probability, effective),
        })
    }
}

pub(crate) fn run_weighted(
    plan: &Plan,
    target: usize,
    observed: &[(usize, bool)],
    samples: usize,
    rng: &mut SimRng,
) -> Result<Run, NetworkError> {
    if samples == 0 {
        return Err(NetworkError::ZeroSamples);
    }
    let mut fixed: Vec<Option<bool>> = vec![None; plan.ids.len()];
    for (i, value) in observed {
        fixed[*i] = Some(*value);
    }
    let mut run = Run {
        samples,
        positive: 0,
        true_count: 0,
        sum_w: 0.0,
        sum_w_true: 0.0,
        sum_w2: 0.0,
    };
    let mut values = vec![false; plan.ids.len()];
    for _ in 0..samples {
        let mut weight = 1.0f64;
        for i in 0..plan.ids.len() {
            let config = plan.parents[i]
                .iter()
                .enumerate()
                .fold(0usize, |acc, (m, p)| acc | (usize::from(values[*p]) << m));
            match fixed[i] {
                Some(value) => {
                    let p = plan.tables[i][config];
                    if p.is_nan() {
                        return Err(plan.missing_row(i, config));
                    }
                    weight *= if value { p } else { 1.0 - p };
                    values[i] = value;
                }
                None => values[i] = draw(rng, plan, i, config)?,
            }
        }
        if weight > 0.0 {
            run.positive += 1;
            run.sum_w += weight;
            run.sum_w2 += weight * weight;
            if values[target] {
                run.true_count += 1;
                run.sum_w_true += weight;
            }
        }
    }
    Ok(run)
}

impl BayesianNetwork {
    /// Estimates `P(target = true | evidence)` by likelihood weighting with
    /// `samples` samples (see the module documentation of `sampling`). Use
    /// it when [`BayesianNetwork::try_query`] is too large; the estimate
    /// converges to the exact value, with error of order
    /// `1 / sqrt(effective_sample_size)`.
    ///
    /// # Errors
    ///
    /// [`NetworkError`]: the errors of [`BayesianNetwork::try_query`] that
    /// do not concern the size, [`NetworkError::ZeroSamples`] and
    /// [`NetworkError::ZeroWeight`] (every sample contradicted the
    /// evidence).
    pub fn likelihood_weighting<S: AsRef<str>>(
        &self,
        target: &str,
        evidence: &[(S, bool)],
        samples: usize,
        rng: &mut SimRng,
    ) -> Result<WeightedEstimate, NetworkError> {
        let mut roots: Vec<&str> = vec![target];
        roots.extend(evidence.iter().map(|(id, _)| id.as_ref()));
        let plan = self.plan(&roots)?;
        let observed = resolve_evidence(&plan, evidence)?;
        let target_position = plan
            .position(target)
            .ok_or_else(|| NetworkError::UnknownNode(target.to_string()))?;
        run_weighted(&plan, target_position, &observed, samples, rng)?.estimate()
    }
}
