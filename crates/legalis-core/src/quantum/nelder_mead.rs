//! Derivative-free minimisation by the Nelder–Mead simplex method, used to
//! train the QAOA and VQE parameters.
//!
//! The algorithm and its standard coefficients (reflection 1, expansion 2,
//! contraction 1/2, shrink 1/2) are those of Lagarias, Reeds, Wright and
//! Wright, "Convergence properties of the Nelder–Mead simplex method in low
//! dimensions", SIAM J. Optim. 9 (1998) 112-147, §2, which makes the
//! original method (Nelder and Mead, Comput. J. 7 (1965) 308-313)
//! precise, including the tie-breaking rules.

/// Settings of a Nelder–Mead run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NelderMead {
    /// The largest number of iterations.
    pub(crate) max_iterations: usize,
    /// Stop when the function values of the simplex differ by less.
    pub(crate) f_tolerance: f64,
    /// Stop when every vertex is this close to the best one (max norm).
    pub(crate) x_tolerance: f64,
    /// Edge length of the initial simplex.
    pub(crate) initial_step: f64,
}

impl Default for NelderMead {
    fn default() -> Self {
        Self {
            max_iterations: 2000,
            f_tolerance: 1e-12,
            x_tolerance: 1e-10,
            initial_step: 0.25,
        }
    }
}

impl NelderMead {
    /// Minimises `f` from `start`. Returns the best point and its value.
    /// A non-finite function value is treated as `+∞`.
    pub(crate) fn minimize(
        &self,
        f: &mut dyn FnMut(&[f64]) -> f64,
        start: &[f64],
    ) -> (Vec<f64>, f64) {
        let n = start.len();
        let mut eval = |x: &[f64]| {
            let v = f(x);
            if v.is_finite() { v } else { f64::INFINITY }
        };
        if n == 0 {
            let v = eval(start);
            return (Vec::new(), v);
        }
        let mut simplex: Vec<(Vec<f64>, f64)> = Vec::with_capacity(n + 1);
        simplex.push((start.to_vec(), eval(start)));
        for i in 0..n {
            let mut x = start.to_vec();
            x[i] += self.initial_step;
            let v = eval(&x);
            simplex.push((x, v));
        }
        for _ in 0..self.max_iterations {
            simplex.sort_by(|a, b| a.1.total_cmp(&b.1));
            let best = simplex[0].1;
            let worst = simplex[n].1;
            let spread = (worst - best).abs();
            let size = simplex[1..]
                .iter()
                .flat_map(|(x, _)| x.iter().zip(&simplex[0].0).map(|(a, b)| (a - b).abs()))
                .fold(0.0, f64::max);
            if spread <= self.f_tolerance && size <= self.x_tolerance {
                break;
            }
            // Centroid of the n best vertices.
            let mut centroid = vec![0.0; n];
            for (x, _) in &simplex[..n] {
                for (c, xi) in centroid.iter_mut().zip(x) {
                    *c += xi / n as f64;
                }
            }
            let along = |t: f64| -> Vec<f64> {
                centroid
                    .iter()
                    .zip(&simplex[n].0)
                    .map(|(c, w)| c + t * (c - w))
                    .collect()
            };
            let xr = along(1.0);
            let fr = eval(&xr);
            let second_worst = simplex[n - 1].1;
            if fr < best {
                let xe = along(2.0);
                let fe = eval(&xe);
                simplex[n] = if fe < fr { (xe, fe) } else { (xr, fr) };
                continue;
            }
            if fr < second_worst {
                simplex[n] = (xr, fr);
                continue;
            }
            // Contraction: outside when the reflection beat the worst.
            let (xc, fc, accept) = if fr < worst {
                let xc = along(0.5);
                let fc = eval(&xc);
                let ok = fc <= fr;
                (xc, fc, ok)
            } else {
                let xc = along(-0.5);
                let fc = eval(&xc);
                let ok = fc < worst;
                (xc, fc, ok)
            };
            if accept {
                simplex[n] = (xc, fc);
                continue;
            }
            // Shrink towards the best vertex.
            let x0 = simplex[0].0.clone();
            for vertex in simplex.iter_mut().skip(1) {
                let x: Vec<f64> = x0
                    .iter()
                    .zip(&vertex.0)
                    .map(|(b, v)| b + 0.5 * (v - b))
                    .collect();
                let v = eval(&x);
                *vertex = (x, v);
            }
        }
        simplex.sort_by(|a, b| a.1.total_cmp(&b.1));
        let (x, v) = simplex.swap_remove(0);
        (x, v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rosenbrock_minimum_is_one_one() {
        let mut f = |x: &[f64]| (1.0 - x[0]).powi(2) + 100.0 * (x[1] - x[0] * x[0]).powi(2);
        let nm = NelderMead {
            max_iterations: 10_000,
            ..NelderMead::default()
        };
        let (x, v) = nm.minimize(&mut f, &[-1.2, 1.0]);
        assert!((x[0] - 1.0).abs() < 1e-4, "{x:?}");
        assert!((x[1] - 1.0).abs() < 1e-4, "{x:?}");
        assert!(v < 1e-8);
    }

    #[test]
    fn quadratic_in_three_dimensions() {
        let mut f =
            |x: &[f64]| (x[0] - 3.0).powi(2) + 2.0 * (x[1] + 1.0).powi(2) + (x[2] - 0.5).powi(2);
        let (x, _) = NelderMead::default().minimize(&mut f, &[0.0, 0.0, 0.0]);
        assert!(
            (x[0] - 3.0).abs() < 1e-5 && (x[1] + 1.0).abs() < 1e-5 && (x[2] - 0.5).abs() < 1e-5
        );
    }
}
