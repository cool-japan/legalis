//! Feature attributions of a [`DenseNetwork`] and measures of their quality.
//!
//! * Attribution of a prediction: gradient × input of the predicted output
//!   `f_c` (Shrikumar et al., "Not just a black box", 2016; Ancona et al.,
//!   "Towards better understanding of gradient-based attribution methods",
//!   ICLR 2018, §2): `a_i = x_i · ∂f_c/∂x_i`, by feature index.
//! * Occlusion attribution (Zeiler and Fergus, ECCV 2014): `o_i = f_c(x) -
//!   f_c(x with x_i = 0)`.
//! * **Fidelity**: how well the local linear explanation `f_c(x) + ∇f_c(x)·δ`
//!   predicts the model at perturbed inputs `x + δ` — the coefficient of
//!   determination `R² = 1 - SS_res / SS_tot` pooled over all perturbations
//!   (the local fidelity of Ribeiro et al., "Why should I trust you?", KDD
//!   2016, §3.2, with R² as the measure), clamped below at 0. With no
//!   variation in the model's outputs (`SS_tot = 0`) it is 1 when the
//!   explanation is exact as well and 0 otherwise. A linear model has
//!   fidelity 1.
//! * **Stability**: the mean Spearman rank correlation between the
//!   attributions at `x` and at `x + δ` for the class predicted at `x`
//!   (Alvarez-Melis and Jaakkola, "On the robustness of interpretability
//!   methods", 2018, measure robustness of explanations under small input
//!   changes; rank correlation is used here so that the scale does not
//!   matter).
//! * **Consistency**: the mean Spearman rank correlation, per input, between
//!   the gradient × input and the occlusion attributions: whether two
//!   attribution methods rank the features alike. They coincide for a
//!   linear model without bias effects on the zero baseline.
//!
//! Spearman's ρ is Pearson's correlation of the average ranks (ties share
//! their mean rank). Two constant vectors count as ρ = 1 (identical
//! rankings), one constant and one varying vector as ρ = 0.
//!
//! Perturbations `δ` are drawn uniformly from `[-r, r]` per feature from a
//! seeded [`SimRng`], [`EXPLANATION_SAMPLES`] per input, for at most
//! [`MAX_EXPLAINED_INPUTS`] inputs.

use super::network::DenseNetwork;
use crate::error::VerifierError;
use legalis_core::sim_rng::SimRng;

/// Perturbations drawn per input.
pub const EXPLANATION_SAMPLES: usize = 32;

/// The largest number of inputs measured (the first ones are used).
pub const MAX_EXPLAINED_INPUTS: usize = 256;

/// The predicted class of `x` and the gradient × input attribution of its
/// output.
///
/// # Errors
///
/// As for [`DenseNetwork::forward`].
pub fn gradient_times_input(
    network: &DenseNetwork,
    x: &[f64],
) -> Result<(usize, Vec<f64>), VerifierError> {
    let class = network.predict(x)?;
    Ok((class, attribution_for(network, x, class)?))
}

fn attribution_for(
    network: &DenseNetwork,
    x: &[f64],
    class: usize,
) -> Result<Vec<f64>, VerifierError> {
    let grad = network.class_gradient(x, class)?;
    Ok(grad.iter().zip(x).map(|(g, v)| g * v).collect())
}

/// The occlusion attribution of output `class` at `x` (zero baseline).
///
/// # Errors
///
/// As for [`DenseNetwork::forward`].
pub fn occlusion(
    network: &DenseNetwork,
    x: &[f64],
    class: usize,
) -> Result<Vec<f64>, VerifierError> {
    let base = output_of(network, x, class)?;
    let mut occluded = x.to_vec();
    let mut out = Vec::with_capacity(x.len());
    for i in 0..x.len() {
        let kept = occluded[i];
        occluded[i] = 0.0;
        out.push(base - output_of(network, &occluded, class)?);
        occluded[i] = kept;
    }
    Ok(out)
}

fn output_of(network: &DenseNetwork, x: &[f64], class: usize) -> Result<f64, VerifierError> {
    network
        .forward(x)?
        .get(class)
        .copied()
        .ok_or_else(|| VerifierError::invalid_input(format!("class {class} out of range")))
}

/// Average ranks (1-based) of `values`; ties share their mean rank.
fn ranks(values: &[f64]) -> Vec<f64> {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|a, b| values[*a].total_cmp(&values[*b]));
    let mut out = vec![0.0; values.len()];
    let mut start = 0;
    while start < order.len() {
        let mut end = start + 1;
        while end < order.len() && values[order[end]] == values[order[start]] {
            end += 1;
        }
        let mean_rank = (start + end + 1) as f64 / 2.0;
        for idx in &order[start..end] {
            out[*idx] = mean_rank;
        }
        start = end;
    }
    out
}

/// Spearman's rank correlation (see the module documentation for constant
/// vectors). Vectors of different lengths give `None`.
#[must_use]
pub fn spearman(a: &[f64], b: &[f64]) -> Option<f64> {
    if a.len() != b.len() {
        return None;
    }
    let ra = ranks(a);
    let rb = ranks(b);
    let n = ra.len() as f64;
    if ra.is_empty() {
        return Some(1.0);
    }
    let ma = ra.iter().sum::<f64>() / n;
    let mb = rb.iter().sum::<f64>() / n;
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in ra.iter().zip(&rb) {
        sab += (x - ma) * (y - mb);
        saa += (x - ma) * (x - ma);
        sbb += (y - mb) * (y - mb);
    }
    Some(match (saa == 0.0, sbb == 0.0) {
        (true, true) => 1.0,
        (true, false) | (false, true) => 0.0,
        (false, false) => (sab / (saa * sbb).sqrt()).clamp(-1.0, 1.0),
    })
}

/// One input and the perturbations measured around it.
pub(crate) struct Neighbourhood {
    pub(crate) point: Vec<f64>,
    pub(crate) deltas: Vec<Vec<f64>>,
}

/// Fidelity (R², see the module documentation) over given neighbourhoods.
pub(crate) fn fidelity_over(
    network: &DenseNetwork,
    cases: &[Neighbourhood],
) -> Result<f64, VerifierError> {
    let mut actual = Vec::new();
    let mut predicted = Vec::new();
    for case in cases {
        let class = network.predict(&case.point)?;
        let base = output_of(network, &case.point, class)?;
        let grad = network.class_gradient(&case.point, class)?;
        for delta in &case.deltas {
            let moved: Vec<f64> = case.point.iter().zip(delta).map(|(v, d)| v + d).collect();
            actual.push(output_of(network, &moved, class)?);
            predicted.push(base + grad.iter().zip(delta).map(|(g, d)| g * d).sum::<f64>());
        }
    }
    if actual.is_empty() {
        return Err(VerifierError::invalid_input("no perturbations to measure"));
    }
    let mean = actual.iter().sum::<f64>() / actual.len() as f64;
    let ss_tot: f64 = actual.iter().map(|y| (y - mean) * (y - mean)).sum();
    let ss_res: f64 = actual
        .iter()
        .zip(&predicted)
        .map(|(y, p)| (y - p) * (y - p))
        .sum();
    // Values below the rounding noise of the outputs count as zero.
    let scale = actual
        .iter()
        .map(|y| y * y)
        .sum::<f64>()
        .max(f64::MIN_POSITIVE);
    let noise = 1e-24 * scale;
    if ss_tot <= noise {
        return Ok(if ss_res <= noise { 1.0 } else { 0.0 });
    }
    Ok((1.0 - ss_res / ss_tot).max(0.0))
}

/// Stability (mean rank correlation, see the module documentation) over
/// given neighbourhoods.
pub(crate) fn stability_over(
    network: &DenseNetwork,
    cases: &[Neighbourhood],
) -> Result<f64, VerifierError> {
    let mut total = 0.0;
    let mut count = 0usize;
    for case in cases {
        let (class, at_point) = gradient_times_input(network, &case.point)?;
        for delta in &case.deltas {
            let moved: Vec<f64> = case.point.iter().zip(delta).map(|(v, d)| v + d).collect();
            let near = attribution_for(network, &moved, class)?;
            total += spearman(&at_point, &near).unwrap_or(0.0);
            count += 1;
        }
    }
    if count == 0 {
        return Err(VerifierError::invalid_input("no perturbations to measure"));
    }
    Ok(total / count as f64)
}

/// Consistency (mean rank correlation of gradient × input and occlusion,
/// see the module documentation) over `inputs`.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] for no inputs; as for
/// [`DenseNetwork::forward`].
pub fn consistency(network: &DenseNetwork, inputs: &[Vec<f64>]) -> Result<f64, VerifierError> {
    if inputs.is_empty() {
        return Err(VerifierError::invalid_input("no inputs to explain"));
    }
    let mut total = 0.0;
    for x in inputs {
        let (class, gxi) = gradient_times_input(network, x)?;
        let occ = occlusion(network, x, class)?;
        total += spearman(&gxi, &occ).unwrap_or(0.0);
    }
    Ok(total / inputs.len() as f64)
}

/// The three measured qualities of the attributions.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ExplanationQuality {
    /// R² of the local linear explanation (see the module documentation).
    pub fidelity: f64,
    /// Rank agreement of gradient × input and occlusion.
    pub consistency: f64,
    /// Rank agreement of attributions under perturbation.
    pub stability: f64,
}

/// Draws the neighbourhoods of `inputs` (radius `radius`).
pub(crate) fn neighbourhoods(
    inputs: &[Vec<f64>],
    radius: f64,
    rng: &mut SimRng,
) -> Result<Vec<Neighbourhood>, VerifierError> {
    if !(radius.is_finite() && radius >= 0.0) {
        return Err(VerifierError::invalid_input(format!(
            "perturbation radius {radius} must be finite and not negative"
        )));
    }
    let mut cases = Vec::new();
    for point in inputs.iter().take(MAX_EXPLAINED_INPUTS) {
        let mut deltas = Vec::with_capacity(EXPLANATION_SAMPLES);
        for _ in 0..EXPLANATION_SAMPLES {
            let delta = point
                .iter()
                .map(|_| {
                    if radius == 0.0 {
                        0.0
                    } else {
                        rng.gen_range_f64(-radius, radius).unwrap_or(0.0)
                    }
                })
                .collect();
            deltas.push(delta);
        }
        cases.push(Neighbourhood {
            point: point.clone(),
            deltas,
        });
    }
    Ok(cases)
}

/// Fidelity, consistency and stability of the attributions of `network` on
/// `inputs`, with perturbations of radius `radius` drawn from `rng`.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] for no inputs, an invalid radius, or an
/// input the network cannot evaluate.
pub fn explanation_quality(
    network: &DenseNetwork,
    inputs: &[Vec<f64>],
    radius: f64,
    rng: &mut SimRng,
) -> Result<ExplanationQuality, VerifierError> {
    if inputs.is_empty() {
        return Err(VerifierError::invalid_input("no inputs to explain"));
    }
    let used = &inputs[..inputs.len().min(MAX_EXPLAINED_INPUTS)];
    let cases = neighbourhoods(used, radius, rng)?;
    Ok(ExplanationQuality {
        fidelity: fidelity_over(network, &cases)?,
        consistency: consistency(network, used)?,
        stability: stability_over(network, &cases)?,
    })
}
