//! Exact and heuristic minimisation of a [`QuboProblem`], and the
//! Ising ↔ QUBO conversion.
//!
//! * [`anneal`]: simulated annealing with the Metropolis acceptance rule
//!   (Kirkpatrick, Gelatt and Vecchi, "Optimization by simulated
//!   annealing", Science 220 (1983) 671-680; Metropolis et al., J. Chem.
//!   Phys. 21 (1953) 1087): single-variable flips proposed uniformly at
//!   random, an uphill move of `ΔE` accepted with probability
//!   `exp(-ΔE / T)`, geometric cooling from `T0` to `T1`, independent
//!   restarts, and a final zero-temperature descent from the best state
//!   seen. Randomness comes from a seeded [`SimRng`], so a run is
//!   reproducible from its seed.
//! * [`QuboProblem::try_brute_force_minimum`]: exhaustive search, the exact
//!   answer for small problems.
//! * [`IsingModel::to_qubo`]: the substitution `s = 2x - 1` (spin `+1` is
//!   `x = 1`).

use super::QuantumError;
use crate::quantum::{IsingModel, QuboProblem};
use crate::sim_rng::SimRng;
use std::collections::HashMap;

/// The largest problem [`QuboProblem::try_brute_force_minimum`] enumerates.
pub const MAX_BRUTE_FORCE_VARS: usize = 24;

/// The seed the context-free `solve` methods use, so that their result is
/// reproducible.
pub const DEFAULT_ANNEAL_SEED: u64 = 0x5eed_a11e_a1ed_0001;

/// The QUBO in the form the annealer works on: `E(x) = Σ h_i x_i +
/// Σ_{i<j} J_ij x_i x_j`, with `h_i = Q_ii` and `J_ij = Q_ij + Q_ji`.
struct Sparse {
    linear: Vec<f64>,
    neighbours: Vec<Vec<(usize, f64)>>,
}

fn sparse(problem: &QuboProblem, n: usize) -> Result<Sparse, QuantumError> {
    let mut linear = vec![0.0; n];
    let mut pair: HashMap<(usize, usize), f64> = HashMap::new();
    for (&(i, j), &v) in &problem.q_matrix {
        if i >= n || j >= n {
            return Err(QuantumError::InvalidInput(format!(
                "coefficient ({i}, {j}) outside a problem of {n} variables"
            )));
        }
        if !v.is_finite() {
            return Err(QuantumError::InvalidInput(format!(
                "coefficient ({i}, {j}) is not finite"
            )));
        }
        if i == j {
            linear[i] += v;
        } else {
            let key = if i < j { (i, j) } else { (j, i) };
            *pair.entry(key).or_insert(0.0) += v;
        }
    }
    let mut neighbours = vec![Vec::new(); n];
    for ((i, j), v) in pair {
        if v != 0.0 {
            neighbours[i].push((j, v));
            neighbours[j].push((i, v));
        }
    }
    for list in &mut neighbours {
        list.sort_by_key(|(k, _)| *k);
    }
    Ok(Sparse { linear, neighbours })
}

/// The energy of `x`, with validation (one value per variable, every index
/// in range, finite coefficients).
pub(crate) fn energy(problem: &QuboProblem, x: &[bool]) -> Result<f64, QuantumError> {
    if x.len() != problem.num_vars {
        return Err(QuantumError::InvalidInput(format!(
            "assignment of {} values for a problem of {} variables",
            x.len(),
            problem.num_vars
        )));
    }
    let s = sparse(problem, problem.num_vars)?;
    Ok(sparse_energy(&s, x))
}

fn sparse_energy(s: &Sparse, x: &[bool]) -> f64 {
    let mut e = 0.0;
    for (i, &xi) in x.iter().enumerate() {
        if xi {
            e += s.linear[i];
            for &(j, v) in &s.neighbours[i] {
                if j > i && x[j] {
                    e += v;
                }
            }
        }
    }
    e
}

/// `E(x with x_i flipped) - E(x)`.
fn flip_delta(s: &Sparse, x: &[bool], i: usize) -> f64 {
    let field = s.linear[i]
        + s.neighbours[i]
            .iter()
            .filter(|(j, _)| x[*j])
            .map(|(_, v)| v)
            .sum::<f64>();
    if x[i] { -field } else { field }
}

impl QuboProblem {
    /// The energy of `solution`, or an error instead of the panic of
    /// [`QuboProblem::evaluate`] when the solution is too short or a
    /// coefficient index is out of range.
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] when `solution.len() != num_vars`, a
    /// coefficient names a variable `>= num_vars`, or a coefficient is not
    /// finite.
    pub fn try_evaluate(&self, solution: &[bool]) -> Result<f64, QuantumError> {
        energy(self, solution)
    }

    /// The exact minimum by enumerating all `2^num_vars` assignments
    /// (lowest assignment index among ties, bit `i` of the index being
    /// variable `i`).
    ///
    /// # Errors
    ///
    /// [`QuantumError::SearchSpaceTooLarge`] above
    /// [`MAX_BRUTE_FORCE_VARS`] variables; otherwise as for
    /// [`QuboProblem::try_evaluate`].
    pub fn try_brute_force_minimum(&self) -> Result<(Vec<bool>, f64), QuantumError> {
        let n = self.num_vars;
        if n > MAX_BRUTE_FORCE_VARS {
            return Err(QuantumError::SearchSpaceTooLarge {
                what: "QUBO assignments".to_string(),
                needed: 1u128 << n.min(127),
                limit: 1u128 << MAX_BRUTE_FORCE_VARS,
            });
        }
        let s = sparse(self, n)?;
        let mut best = vec![false; n];
        let mut best_e = sparse_energy(&s, &best);
        let mut x = vec![false; n];
        for index in 1u64..(1u64 << n) {
            for (i, xi) in x.iter_mut().enumerate() {
                *xi = index & (1 << i) != 0;
            }
            let e = sparse_energy(&s, &x);
            if e < best_e {
                best_e = e;
                best.clone_from(&x);
            }
        }
        Ok((best, best_e))
    }
}

/// Parameters of a simulated-annealing run.
#[derive(Debug, Clone, PartialEq)]
pub struct AnnealConfig {
    /// Sweeps per restart; a sweep proposes `num_vars` random flips.
    pub sweeps: usize,
    /// Independent restarts from random states.
    pub restarts: usize,
    /// Starting temperature `T0` (finite, `> 0`). `None`: the largest
    /// energy change a single flip can cause, `max_i (|h_i| + Σ_j |J_ij|)`,
    /// so that early on every move is accepted with probability at least
    /// `e^-1`.
    pub initial_temperature: Option<f64>,
    /// Final temperature `T1` (finite, `0 < T1 <= T0`). `None`: the
    /// smallest non-zero coefficient magnitude divided by 20, so that at the
    /// end the smallest uphill move is accepted with probability at most
    /// `e^-20`.
    pub final_temperature: Option<f64>,
}

impl Default for AnnealConfig {
    fn default() -> Self {
        Self {
            sweeps: 1000,
            restarts: 8,
            initial_temperature: None,
            final_temperature: None,
        }
    }
}

/// The temperatures that `None` stands for (see [`AnnealConfig`]).
fn scaled_temperatures(s: &Sparse) -> (f64, f64) {
    let mut t0: f64 = 0.0;
    let mut smallest = f64::INFINITY;
    for (i, h) in s.linear.iter().enumerate() {
        let local = h.abs() + s.neighbours[i].iter().map(|(_, v)| v.abs()).sum::<f64>();
        t0 = t0.max(local);
        if *h != 0.0 {
            smallest = smallest.min(h.abs());
        }
        for (_, v) in &s.neighbours[i] {
            smallest = smallest.min(v.abs());
        }
    }
    if t0 == 0.0 || !smallest.is_finite() {
        return (1.0, 1.0);
    }
    (t0, (smallest / 20.0).min(t0))
}

/// The outcome of [`anneal`].
#[derive(Debug, Clone, PartialEq)]
pub struct AnnealResult {
    /// The lowest-energy assignment found.
    pub solution: Vec<bool>,
    /// Its energy.
    pub energy: f64,
    /// Proposals accepted over the whole run.
    pub accepted_moves: u64,
    /// Proposals made over the whole run.
    pub proposed_moves: u64,
}

/// Minimises `problem` by simulated annealing (see the module
/// documentation). Heuristic: the result is the best state found, which is
/// the optimum with high probability for small problems but not
/// guaranteed; use [`QuboProblem::try_brute_force_minimum`] for a proof.
///
/// # Errors
///
/// [`QuantumError::InvalidInput`] for an out-of-range or non-finite
/// coefficient, zero sweeps or restarts, or invalid temperatures.
pub fn anneal(
    problem: &QuboProblem,
    config: &AnnealConfig,
    rng: &mut SimRng,
) -> Result<AnnealResult, QuantumError> {
    let n = problem.num_vars;
    let s = sparse(problem, n)?;
    let (auto0, auto1) = scaled_temperatures(&s);
    let t0 = config.initial_temperature.unwrap_or(auto0);
    let t1 = config.final_temperature.unwrap_or(auto1.min(t0));
    if !(t0.is_finite() && t1.is_finite() && t1 > 0.0 && t1 <= t0) {
        return Err(QuantumError::InvalidInput(format!(
            "temperatures must satisfy 0 < T1 <= T0 (T0 = {t0}, T1 = {t1})"
        )));
    }
    if config.sweeps == 0 || config.restarts == 0 {
        return Err(QuantumError::InvalidInput(
            "sweeps and restarts must be at least 1".to_string(),
        ));
    }
    if n == 0 {
        return Ok(AnnealResult {
            solution: Vec::new(),
            energy: 0.0,
            accepted_moves: 0,
            proposed_moves: 0,
        });
    }
    let ratio = t1 / t0;
    let mut best: Vec<bool> = Vec::new();
    let mut best_e = f64::INFINITY;
    let (mut accepted, mut proposed) = (0u64, 0u64);
    for _ in 0..config.restarts {
        let mut x: Vec<bool> = (0..n).map(|_| rng.next_u64() & 1 == 1).collect();
        let mut e = sparse_energy(&s, &x);
        if e < best_e {
            best_e = e;
            best.clone_from(&x);
        }
        for sweep in 0..config.sweeps {
            let progress = if config.sweeps > 1 {
                sweep as f64 / (config.sweeps - 1) as f64
            } else {
                1.0
            };
            let t = t0 * ratio.powf(progress);
            for _ in 0..n {
                let i = rng.gen_index(n).unwrap_or(0);
                let delta = flip_delta(&s, &x, i);
                proposed += 1;
                if delta <= 0.0 || rng.gen_f64() < (-delta / t).exp() {
                    x[i] = !x[i];
                    e += delta;
                    accepted += 1;
                    if e < best_e {
                        best_e = e;
                        best.clone_from(&x);
                    }
                }
            }
        }
    }
    // Zero-temperature descent: flip while some flip lowers the energy.
    // Terminates because the energy strictly decreases over a finite set.
    loop {
        let mut improved = false;
        for i in 0..n {
            if flip_delta(&s, &best, i) < 0.0 {
                best[i] = !best[i];
                improved = true;
            }
        }
        if !improved {
            break;
        }
    }
    let energy = sparse_energy(&s, &best);
    Ok(AnnealResult {
        solution: best,
        energy,
        accepted_moves: accepted,
        proposed_moves: proposed,
    })
}

/// An Ising model rewritten as a QUBO: `E_ising(s) = problem.evaluate(x) +
/// offset` with `x_i = (s_i + 1) / 2`.
#[derive(Debug, Clone)]
pub struct IsingQubo {
    /// The QUBO.
    pub problem: QuboProblem,
    /// The constant term of the substitution.
    pub offset: f64,
}

impl IsingModel {
    /// The number of spins.
    #[must_use]
    pub fn num_spins(&self) -> usize {
        self.num_spins
    }

    /// The Ising energy `Σ h_i s_i + Σ_(i,j) J_ij s_i s_j` of a spin
    /// configuration, where `spins[i] == true` is `s_i = +1` and `false` is
    /// `s_i = -1`. Each stored coupling `(i, j)` counts once.
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] when `spins.len() != num_spins` or a
    /// coupling names a spin outside the model.
    pub fn energy(&self, spins: &[bool]) -> Result<f64, QuantumError> {
        if spins.len() != self.num_spins {
            return Err(QuantumError::InvalidInput(format!(
                "{} spins given for a model of {}",
                spins.len(),
                self.num_spins
            )));
        }
        let s = |i: usize| if spins[i] { 1.0 } else { -1.0 };
        let mut e: f64 = self.fields.iter().enumerate().map(|(i, h)| h * s(i)).sum();
        for (&(i, j), &v) in &self.couplings {
            if i >= self.num_spins || j >= self.num_spins {
                return Err(QuantumError::InvalidInput(format!(
                    "coupling ({i}, {j}) outside a model of {} spins",
                    self.num_spins
                )));
            }
            e += v * s(i) * s(j);
        }
        Ok(e)
    }

    /// Rewrites the model as a QUBO by substituting `s_i = 2x_i - 1`:
    ///
    /// * `J_ij s_i s_j = 4J_ij x_i x_j - 2J_ij x_i - 2J_ij x_j + J_ij`
    ///   (for `i != j`);
    /// * `J_ii s_i s_i = J_ii` (a constant, since `s_i^2 = 1`);
    /// * `h_i s_i = 2h_i x_i - h_i`.
    ///
    /// So `Q_ij = 4J_ij`, `Q_ii = 2h_i - 2 Σ_j (J_ij + J_ji)` and
    /// `offset = Σ J_ij - Σ h_i` (Lucas, Front. Phys. 2 (2014) 5, §2.1).
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] when a coupling names a spin outside
    /// the model or a coefficient is not finite.
    pub fn to_qubo(&self) -> Result<IsingQubo, QuantumError> {
        let n = self.num_spins;
        let mut terms: HashMap<(usize, usize), f64> = HashMap::new();
        let mut add = |i: usize, j: usize, v: f64| {
            let key = if i <= j { (i, j) } else { (j, i) };
            *terms.entry(key).or_insert(0.0) += v;
        };
        let mut offset = 0.0;
        for (i, &h) in self.fields.iter().enumerate() {
            if !h.is_finite() {
                return Err(QuantumError::InvalidInput(format!(
                    "field of spin {i} is not finite"
                )));
            }
            add(i, i, 2.0 * h);
            offset -= h;
        }
        for (&(i, j), &v) in &self.couplings {
            if i >= n || j >= n {
                return Err(QuantumError::InvalidInput(format!(
                    "coupling ({i}, {j}) outside a model of {n} spins"
                )));
            }
            if !v.is_finite() {
                return Err(QuantumError::InvalidInput(format!(
                    "coupling ({i}, {j}) is not finite"
                )));
            }
            offset += v;
            if i != j {
                add(i, j, 4.0 * v);
                add(i, i, -2.0 * v);
                add(j, j, -2.0 * v);
            }
        }
        let mut problem = QuboProblem::new(n);
        for ((i, j), v) in terms {
            if v != 0.0 {
                problem.add_coefficient(i, j, v);
            }
        }
        Ok(IsingQubo { problem, offset })
    }
}
