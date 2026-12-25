//! One-class support vector machine (ν-OCSVM) with an RBF kernel.
//!
//! The model of B. Schölkopf, J. C. Platt, J. Shawe-Taylor, A. J. Smola,
//! R. C. Williamson, "Estimating the Support of a High-Dimensional
//! Distribution", Neural Computation 13 (2001), in the scaling of LIBSVM
//! (C.-C. Chang, C.-J. Lin, "LIBSVM: A Library for Support Vector
//! Machines", ACM TIST 2011, section 2.3): the dual problem
//!
//! ```text
//! min_α ½ αᵀQα   subject to 0 ≤ α_i ≤ 1,  Σ α_i = ν·l,   Q_ij = K(x_i, x_j)
//! ```
//!
//! with `K(x, y) = exp(-γ‖x - y‖²)`, and the decision function
//! `f(x) = Σ α_i K(x_i, x) - ρ` (negative outside the estimated support).
//!
//! The solver is LIBSVM's sequential minimal optimisation without
//! shrinking: the initial point sets the first `floor(ν·l)` multipliers to
//! 1 and the next to the remainder, the working set is chosen with the
//! second-order rule of R.-E. Fan, P.-H. Chen, C.-J. Lin, "Working Set
//! Selection Using Second Order Information for Training SVM", JMLR 6
//! (2005), algorithm WSS 1, and the stopping criterion is
//! `m(α) - M(α) < ε`. `ρ` is the mean gradient over the free multipliers, or
//! the midpoint of the bounds when none is free (LIBSVM's `calculate_rho`).
//! Kernel rows are computed when needed, so memory stays `O(l·d)`; time per
//! iteration is `O(l·d)`. Training fails, rather than returning an
//! unconverged model, when LIBSVM's iteration bound
//! `max(10_000_000, 100·l)` is reached.

use super::data::{check_matrix, check_point, squared_distance};
use crate::{AuditError, AuditResult};

/// LIBSVM's `TAU`, the smallest curvature used in a working-set step.
const TAU: f64 = 1e-12;

/// The RBF kernel width `γ`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Gamma {
    /// `1 / (d · Var(X))` over all entries of the training matrix
    /// (scikit-learn's `gamma="scale"`); 1 when the variance is 0.
    Scale,
    /// A fixed positive value.
    Value(f64),
}

/// Parameters of a [`OneClassSvm`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct OneClassSvmParams {
    /// `ν` in `(0, 1]`: an upper bound on the fraction of training points
    /// outside the support and a lower bound on the fraction of support
    /// vectors.
    pub nu: f64,
    /// The kernel width.
    pub gamma: Gamma,
    /// The stopping tolerance `ε` (LIBSVM's default is 1e-3).
    pub tolerance: f64,
}

impl Default for OneClassSvmParams {
    fn default() -> Self {
        Self {
            nu: 0.1,
            gamma: Gamma::Scale,
            tolerance: 1e-3,
        }
    }
}

impl OneClassSvmParams {
    /// Sets `ν`.
    #[must_use]
    pub fn with_nu(mut self, nu: f64) -> Self {
        self.nu = nu;
        self
    }

    /// Sets the kernel width.
    #[must_use]
    pub fn with_gamma(mut self, gamma: Gamma) -> Self {
        self.gamma = gamma;
        self
    }

    /// Sets the stopping tolerance.
    #[must_use]
    pub fn with_tolerance(mut self, tolerance: f64) -> Self {
        self.tolerance = tolerance;
        self
    }
}

/// A trained one-class SVM.
#[derive(Debug, Clone, PartialEq)]
pub struct OneClassSvm {
    support_vectors: Vec<Vec<f64>>,
    coefficients: Vec<f64>,
    rho: f64,
    gamma: f64,
    iterations: usize,
}

struct Problem<'a> {
    data: &'a [Vec<f64>],
    gamma: f64,
}

impl Problem<'_> {
    fn kernel(&self, i: usize, j: usize) -> f64 {
        (-self.gamma * squared_distance(&self.data[i], &self.data[j])).exp()
    }

    fn row(&self, i: usize) -> Vec<f64> {
        (0..self.data.len()).map(|j| self.kernel(i, j)).collect()
    }
}

impl OneClassSvm {
    /// Trains the model on `data`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for empty, ragged or non-finite data,
    /// `ν` outside `(0, 1]`, a non-positive `γ` or tolerance, or when the
    /// solver does not converge within the iteration bound.
    pub fn fit(data: &[Vec<f64>], params: OneClassSvmParams) -> AuditResult<Self> {
        let dims = check_matrix(data, "one-class SVM")?;
        let nu = params.nu;
        if !(nu > 0.0 && nu <= 1.0) {
            return Err(AuditError::InvalidRecord(format!(
                "one-class SVM: nu must be in (0, 1], got {nu}"
            )));
        }
        if !(params.tolerance > 0.0 && params.tolerance.is_finite()) {
            return Err(AuditError::InvalidRecord(
                "one-class SVM: the tolerance must be positive".into(),
            ));
        }
        let gamma = match params.gamma {
            Gamma::Value(g) if g > 0.0 && g.is_finite() => g,
            Gamma::Value(g) => {
                return Err(AuditError::InvalidRecord(format!(
                    "one-class SVM: gamma must be positive, got {g}"
                )));
            }
            Gamma::Scale => scale_gamma(data, dims),
        };
        let l = data.len();
        let problem = Problem { data, gamma };

        // LIBSVM solve_one_class: the first floor(ν·l) multipliers are 1.
        let target = nu * l as f64;
        let full = (target.floor() as usize).min(l);
        let mut alpha = vec![0.0; l];
        for a in alpha.iter_mut().take(full) {
            *a = 1.0;
        }
        if full < l {
            alpha[full] = target - full as f64;
        }
        // Gradient G = Qα.
        let mut grad = vec![0.0; l];
        for (i, &a) in alpha.iter().enumerate() {
            if a != 0.0 {
                let row = problem.row(i);
                for (g, q) in grad.iter_mut().zip(&row) {
                    *g += a * q;
                }
            }
        }

        let max_iterations = 10_000_000usize.max(l.saturating_mul(100));
        let mut iterations = 0usize;
        while let Some((i, j, row_i)) =
            select_working_set(&problem, &alpha, &grad, params.tolerance)
        {
            if iterations >= max_iterations {
                return Err(AuditError::InvalidRecord(format!(
                    "one-class SVM: no convergence within {max_iterations} iterations"
                )));
            }
            iterations += 1;
            let row_j = problem.row(j);
            // RBF: Q_ii = 1.
            let mut quad = 2.0 - 2.0 * row_i[j];
            if quad <= 0.0 {
                quad = TAU;
            }
            let (old_i, old_j) = (alpha[i], alpha[j]);
            let delta = (grad[i] - grad[j]) / quad;
            let sum = old_i + old_j;
            let mut ai = old_i - delta;
            let mut aj = old_j + delta;
            if sum > 1.0 {
                if ai > 1.0 {
                    ai = 1.0;
                    aj = sum - 1.0;
                }
            } else if aj < 0.0 {
                aj = 0.0;
                ai = sum;
            }
            if sum > 1.0 {
                if aj > 1.0 {
                    aj = 1.0;
                    ai = sum - 1.0;
                }
            } else if ai < 0.0 {
                ai = 0.0;
                aj = sum;
            }
            alpha[i] = ai;
            alpha[j] = aj;
            let (di, dj) = (ai - old_i, aj - old_j);
            for ((g, qi), qj) in grad.iter_mut().zip(&row_i).zip(&row_j) {
                *g += qi * di + qj * dj;
            }
        }

        let rho = calculate_rho(&alpha, &grad);
        let mut support_vectors = Vec::new();
        let mut coefficients = Vec::new();
        for (point, &a) in data.iter().zip(&alpha) {
            if a > 0.0 {
                support_vectors.push(point.clone());
                coefficients.push(a);
            }
        }
        Ok(Self {
            support_vectors,
            coefficients,
            rho,
            gamma,
            iterations,
        })
    }

    /// The decision value `f(x) = Σ α_i K(x_i, x) - ρ`; negative outside
    /// the estimated support.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a point of the wrong dimension or
    /// with a non-finite value.
    pub fn decision_function(&self, point: &[f64]) -> AuditResult<f64> {
        let dims = self.support_vectors.first().map_or(point.len(), Vec::len);
        check_point(point, dims, "one-class SVM")?;
        let sum: f64 = self
            .support_vectors
            .iter()
            .zip(&self.coefficients)
            .map(|(sv, a)| a * (-self.gamma * squared_distance(sv, point)).exp())
            .sum();
        Ok(sum - self.rho)
    }

    /// The offset `ρ`.
    #[must_use]
    pub fn rho(&self) -> f64 {
        self.rho
    }

    /// The kernel width actually used.
    #[must_use]
    pub fn gamma(&self) -> f64 {
        self.gamma
    }

    /// The multipliers `α_i > 0` of the support vectors (they sum to `ν·l`).
    #[must_use]
    pub fn coefficients(&self) -> &[f64] {
        &self.coefficients
    }

    /// The support vectors.
    #[must_use]
    pub fn support_vectors(&self) -> &[Vec<f64>] {
        &self.support_vectors
    }

    /// The number of SMO iterations the solver took.
    #[must_use]
    pub fn iterations(&self) -> usize {
        self.iterations
    }
}

fn scale_gamma(data: &[Vec<f64>], dims: usize) -> f64 {
    let count = (data.len() * dims) as f64;
    let mean: f64 = data.iter().flatten().sum::<f64>() / count;
    let var: f64 = data
        .iter()
        .flatten()
        .map(|v| (v - mean) * (v - mean))
        .sum::<f64>()
        / count;
    if var > 0.0 {
        1.0 / (dims as f64 * var)
    } else {
        1.0
    }
}

/// LIBSVM's `select_working_set` (WSS 1 of Fan, Chen and Lin) for a problem
/// whose labels are all +1 and whose bounds are `[0, 1]`. Returns `None`
/// when the solution is optimal within `eps`.
fn select_working_set(
    problem: &Problem<'_>,
    alpha: &[f64],
    grad: &[f64],
    eps: f64,
) -> Option<(usize, usize, Vec<f64>)> {
    let mut gmax = f64::NEG_INFINITY;
    let mut i = None;
    for (t, (&a, &g)) in alpha.iter().zip(grad).enumerate() {
        if a < 1.0 && -g >= gmax {
            gmax = -g;
            i = Some(t);
        }
    }
    let i = i?;
    let row_i = problem.row(i);
    let mut gmax2 = f64::NEG_INFINITY;
    let mut j = None;
    let mut best = f64::INFINITY;
    for (t, (&a, &g)) in alpha.iter().zip(grad).enumerate() {
        if a > 0.0 {
            let grad_diff = gmax + g;
            if g >= gmax2 {
                gmax2 = g;
            }
            if grad_diff > 0.0 {
                let quad = 2.0 - 2.0 * row_i[t];
                let obj = if quad > 0.0 {
                    -(grad_diff * grad_diff) / quad
                } else {
                    -(grad_diff * grad_diff) / TAU
                };
                if obj <= best {
                    best = obj;
                    j = Some(t);
                }
            }
        }
    }
    if gmax + gmax2 < eps {
        return None;
    }
    j.map(|j| (i, j, row_i))
}

/// LIBSVM's `calculate_rho` for labels +1 and bounds `[0, 1]`.
fn calculate_rho(alpha: &[f64], grad: &[f64]) -> f64 {
    let mut upper = f64::INFINITY;
    let mut lower = f64::NEG_INFINITY;
    let mut free_sum = 0.0;
    let mut free = 0usize;
    for (&a, &g) in alpha.iter().zip(grad) {
        if a >= 1.0 {
            lower = lower.max(g);
        } else if a <= 0.0 {
            upper = upper.min(g);
        } else {
            free += 1;
            free_sum += g;
        }
    }
    if free > 0 {
        free_sum / free as f64
    } else if upper.is_finite() && lower.is_finite() {
        (upper + lower) / 2.0
    } else if lower.is_finite() {
        // Every multiplier is at its upper bound (ν = 1): LIBSVM would take
        // the midpoint with +∞; the tightest finite bound is used instead.
        lower
    } else {
        upper
    }
}
