//! Gradient attacks on a [`DenseNetwork`] within an L∞ ball.
//!
//! The attack maximises the margin loss `L(x') = max_{j≠c} f_j(x') -
//! f_c(x')`, where `c` is the class predicted for the clean input `x`
//! (Carlini and Wagner, "Towards evaluating the robustness of neural
//! networks", IEEE S&P 2017, objective f₆), with analytic gradients from
//! back-propagation:
//!
//! 1. one fast-gradient-sign step `x' = x + ε·sign(∇L(x))` (Goodfellow et
//!    al., "Explaining and harnessing adversarial examples", ICLR 2015);
//! 2. then projected gradient ascent from `x`, `x' ← Π(x' + α·sign(∇L(x')))`
//!    with `α = 2.5 ε / steps` and `Π` the projection onto the ball (Madry
//!    et al., "Towards deep learning models resistant to adversarial
//!    attacks", ICLR 2018, §2.1 and appendix).
//!
//! A point counts as adversarial only when the forward pass predicts a
//! different class there. The attack is deterministic (no random start).
//! Failing to find an adversarial input proves nothing; certification is
//! [`DenseNetwork::certify_linf`].

use super::network::{DenseNetwork, argmax};
use crate::error::VerifierError;

/// The default number of projected-gradient steps.
pub const DEFAULT_ATTACK_STEPS: usize = 40;

/// An adversarial input found by [`find_adversarial`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AttackOutcome {
    /// The perturbed input.
    pub input: Vec<f64>,
    /// The class predicted for the clean input.
    pub original_class: usize,
    /// The class predicted for the perturbed input.
    pub adversarial_class: usize,
    /// The L∞ distance between the clean and the perturbed input.
    pub linf_distance: f64,
}

/// Searches for an input within L∞ distance `epsilon` of `x` that the
/// network classifies differently (see the module documentation).
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] for an input of the wrong length, a
/// non-finite value, or an `epsilon` that is negative or not finite.
pub fn find_adversarial(
    network: &DenseNetwork,
    x: &[f64],
    epsilon: f64,
    steps: usize,
) -> Result<Option<AttackOutcome>, VerifierError> {
    if !(epsilon.is_finite() && epsilon >= 0.0) {
        return Err(VerifierError::invalid_input(format!(
            "epsilon {epsilon} must be finite and not negative"
        )));
    }
    let original_class = network.predict(x)?;
    if epsilon == 0.0 || network.output_dim() < 2 {
        return Ok(None);
    }
    let check = |candidate: &[f64]| -> Result<Option<AttackOutcome>, VerifierError> {
        let class = network.predict(candidate)?;
        if class == original_class {
            return Ok(None);
        }
        let linf_distance = candidate
            .iter()
            .zip(x)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        Ok(Some(AttackOutcome {
            input: candidate.to_vec(),
            original_class,
            adversarial_class: class,
            linf_distance,
        }))
    };
    let project = |candidate: &mut [f64]| {
        for (v, centre) in candidate.iter_mut().zip(x) {
            *v = v.clamp(centre - epsilon, centre + epsilon);
        }
    };

    // Fast gradient sign step.
    let grad = margin_gradient(network, x, original_class)?;
    let mut candidate: Vec<f64> = x
        .iter()
        .zip(&grad)
        .map(|(v, g)| v + epsilon * sign(*g))
        .collect();
    project(&mut candidate);
    if let Some(found) = check(&candidate)? {
        return Ok(Some(found));
    }

    // Projected gradient ascent.
    let alpha = 2.5 * epsilon / steps.max(1) as f64;
    let mut current = x.to_vec();
    for _ in 0..steps {
        let grad = margin_gradient(network, &current, original_class)?;
        if grad.iter().all(|g| *g == 0.0) {
            break;
        }
        for (v, g) in current.iter_mut().zip(&grad) {
            *v += alpha * sign(*g);
        }
        project(&mut current);
        if let Some(found) = check(&current)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// `∇(f_{j*} - f_c)` where `j*` is the largest output other than `c`.
fn margin_gradient(
    network: &DenseNetwork,
    x: &[f64],
    class: usize,
) -> Result<Vec<f64>, VerifierError> {
    let output = network.forward(x)?;
    let mut others = output.clone();
    others[class] = f64::NEG_INFINITY;
    let rival = argmax(&others);
    let mut w = vec![0.0; output.len()];
    w[rival] += 1.0;
    w[class] -= 1.0;
    network.gradient(x, &w)
}

fn sign(v: f64) -> f64 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}
