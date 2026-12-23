//! Variational algorithms on the state-vector simulator: QAOA and VQE for
//! QUBO cost functions.
//!
//! **QAOA** (Farhi, Goldstone and Gutmann, "A quantum approximate
//! optimization algorithm", arXiv:1411.4028, 2014). For a QUBO with energy
//! `E(x)` the depth-`p` state is
//! `|γ, β> = Π_k e^{-iβ_k B} e^{-iγ_k C} |+>^n`, with the cost operator
//! `C = Σ_x E(x)|x><x|` and the mixer `B = Σ_i X_i`. The cost layer is
//! emitted as gates by writing `x_i = (1 - z_i)/2` (`z_i` the Pauli-Z
//! eigenvalue, `+1` on `|0>`):
//! `E = const + Σ_i a_i z_i + Σ_{i<j} b_ij z_i z_j` with
//! `a_i = -h_i/2 - Σ_j J_ij/4` and `b_ij = J_ij/4`, so that
//! `e^{-iγ a z_i} = RZ(2γa)` and `e^{-iγ b z_i z_j} = CNOT·RZ(2γb)·CNOT`.
//! The mixer `e^{-iβX} = RX(2β)` is emitted as `H·RZ(2β)·H`. The angles
//! are trained by Nelder–Mead on the exact expectation `<γ,β|C|γ,β>`.
//!
//! **VQE** (Peruzzo et al., "A variational eigenvalue solver on a photonic
//! quantum processor", Nat. Commun. 5 (2014) 4213) with a
//! hardware-efficient ansatz of alternating `RY` layers and a CNOT chain
//! (Kandala et al., Nature 549 (2017) 242), minimising the same diagonal
//! cost.
//!
//! Both run classically on [`StateVector`]; they are heuristics whose
//! answers are checked here against exhaustive search in the tests.

use super::QuantumError;
use super::anneal::energy;
use super::nelder_mead::NelderMead;
use super::statevector::StateVector;
use crate::quantum::{
    QaoaOptimizer, QuantumCircuit, QuantumGate, QuboProblem, VqeEntailmentSolver,
};
use crate::sim_rng::SimRng;
use std::collections::HashMap;

/// Parameters of a variational run.
#[derive(Debug, Clone, PartialEq)]
pub struct VariationalConfig {
    /// Nelder–Mead restarts from random initial angles.
    pub restarts: usize,
    /// Iteration limit of each Nelder–Mead run.
    pub max_iterations: usize,
    /// Measurement shots drawn from the trained state to pick
    /// [`VariationalResult::best_sampled`].
    pub shots: usize,
}

impl Default for VariationalConfig {
    fn default() -> Self {
        Self {
            restarts: 4,
            max_iterations: 400,
            shots: 256,
        }
    }
}

/// The outcome of a QAOA or VQE run.
#[derive(Debug, Clone)]
pub struct VariationalResult {
    /// The trained parameters (QAOA: `γ_1..γ_p` then `β_1..β_p`; VQE: one
    /// angle per `RY` gate in circuit order).
    pub parameters: Vec<f64>,
    /// The exact expectation of the cost in the trained state.
    pub expected_energy: f64,
    /// The most probable basis state of the trained state.
    pub most_likely: Vec<bool>,
    /// Its probability.
    pub most_likely_probability: f64,
    /// The lowest-energy assignment among the measured shots.
    pub best_sampled: Vec<bool>,
    /// Its energy.
    pub best_sampled_energy: f64,
    /// The trained circuit, with a measurement of every qubit at the end.
    pub circuit: QuantumCircuit,
}

fn bits(index: usize, n: usize) -> Vec<bool> {
    (0..n).map(|i| index & (1 << i) != 0).collect()
}

/// The energy of every basis state, indexed as in [`StateVector`].
fn energy_table(problem: &QuboProblem) -> Result<Vec<f64>, QuantumError> {
    let n = problem.num_vars;
    if n > super::MAX_SIMULATED_QUBITS {
        return Err(QuantumError::TooManyQubits {
            requested: n,
            max: super::MAX_SIMULATED_QUBITS,
        });
    }
    (0..(1usize << n))
        .map(|x| energy(problem, &bits(x, n)))
        .collect()
}

/// `(a_i, b_ij)` of the Z-basis form of the QUBO (module documentation).
/// The Z-basis coefficients: one per qubit, and one per coupled pair.
type ZForm = (Vec<f64>, Vec<((usize, usize), f64)>);

fn z_form(problem: &QuboProblem) -> ZForm {
    let n = problem.num_vars;
    let mut h = vec![0.0; n];
    let mut j: HashMap<(usize, usize), f64> = HashMap::new();
    for (&(a, b), &v) in &problem.q_matrix {
        if a == b {
            h[a] += v;
        } else {
            let key = if a < b { (a, b) } else { (b, a) };
            *j.entry(key).or_insert(0.0) += v;
        }
    }
    let mut lin: Vec<f64> = h.iter().map(|hi| -hi / 2.0).collect();
    let mut quad: Vec<((usize, usize), f64)> = Vec::new();
    for (&(a, b), &v) in &j {
        lin[a] -= v / 4.0;
        lin[b] -= v / 4.0;
        quad.push(((a, b), v / 4.0));
    }
    quad.sort_by_key(|(k, _)| *k);
    (lin, quad)
}

fn finish(
    problem: &QuboProblem,
    table: &[f64],
    circuit: QuantumCircuit,
    parameters: Vec<f64>,
    config: &VariationalConfig,
    rng: &mut SimRng,
) -> Result<VariationalResult, QuantumError> {
    let n = problem.num_vars;
    let mut state = StateVector::new(n)?;
    state.run_unitary(&circuit)?;
    let expected_energy = state.expectation_diagonal(|x| table[x]);
    let most = state.most_probable();
    let most_likely_probability = state.probabilities()[most];
    let samples = state.sample(config.shots.max(1), rng);
    let mut best = most;
    for &s in &samples {
        if table[s] < table[best] {
            best = s;
        }
    }
    let mut measured = circuit;
    for q in 0..n {
        measured.add_gate(QuantumGate::Measure(q));
    }
    Ok(VariationalResult {
        parameters,
        expected_energy,
        most_likely: bits(most, n),
        most_likely_probability,
        best_sampled: bits(best, n),
        best_sampled_energy: table[best],
        circuit: measured,
    })
}

fn train(
    n_params: usize,
    config: &VariationalConfig,
    rng: &mut SimRng,
    objective: &mut dyn FnMut(&[f64]) -> f64,
) -> Result<Vec<f64>, QuantumError> {
    if config.restarts == 0 {
        return Err(QuantumError::InvalidInput(
            "at least one restart is needed".to_string(),
        ));
    }
    let nm = NelderMead {
        max_iterations: config.max_iterations,
        ..NelderMead::default()
    };
    let mut best: Option<(Vec<f64>, f64)> = None;
    for _ in 0..config.restarts {
        let start: Vec<f64> = (0..n_params)
            .map(|_| rng.gen_f64() * std::f64::consts::PI)
            .collect();
        let (x, v) = nm.minimize(objective, &start);
        if best.as_ref().is_none_or(|(_, bv)| v < *bv) {
            best = Some((x, v));
        }
    }
    best.map(|(x, _)| x)
        .ok_or_else(|| QuantumError::InvalidInput("no restart ran".to_string()))
}

impl QaoaOptimizer {
    /// The number of qubits.
    #[must_use]
    pub fn num_qubits(&self) -> usize {
        self.num_qubits
    }

    /// The number of QAOA layers `p`.
    #[must_use]
    pub fn num_layers(&self) -> usize {
        self.num_layers
    }

    /// The depth-`p` QAOA circuit for `problem` with the given angles (no
    /// measurement): `H` on every qubit, then for each layer the cost layer
    /// for `γ_k` and the mixer for `β_k` (see the module documentation of
    /// `quantum::variational` for the gate decomposition).
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] when the problem does not have
    /// `num_qubits` variables, an index is out of range, a coefficient or
    /// angle is not finite, or the angle vectors do not have `num_layers`
    /// entries.
    pub fn circuit_for(
        &self,
        problem: &QuboProblem,
        gammas: &[f64],
        betas: &[f64],
    ) -> Result<QuantumCircuit, QuantumError> {
        let n = self.num_qubits;
        if problem.num_vars != n {
            return Err(QuantumError::InvalidInput(format!(
                "problem of {} variables for a {n}-qubit QAOA",
                problem.num_vars
            )));
        }
        if gammas.len() != self.num_layers || betas.len() != self.num_layers {
            return Err(QuantumError::InvalidInput(format!(
                "{} layers need {} gammas and betas ({} and {} given)",
                self.num_layers,
                self.num_layers,
                gammas.len(),
                betas.len()
            )));
        }
        // Validates indices and coefficients.
        energy(problem, &vec![false; n])?;
        let (lin, quad) = z_form(problem);
        let mut circuit = QuantumCircuit::new(n);
        circuit.add_metadata("algorithm".to_string(), "qaoa".to_string());
        for q in 0..n {
            circuit.add_gate(QuantumGate::H(q));
        }
        for (&gamma, &beta) in gammas.iter().zip(betas) {
            if !gamma.is_finite() || !beta.is_finite() {
                return Err(QuantumError::InvalidInput(
                    "angle is not finite".to_string(),
                ));
            }
            for (q, &a) in lin.iter().enumerate() {
                if a != 0.0 {
                    circuit.add_gate(QuantumGate::RZ(q, 2.0 * gamma * a));
                }
            }
            for &((a, b), w) in &quad {
                circuit.add_gate(QuantumGate::CNOT(a, b));
                circuit.add_gate(QuantumGate::RZ(b, 2.0 * gamma * w));
                circuit.add_gate(QuantumGate::CNOT(a, b));
            }
            for q in 0..n {
                circuit.add_gate(QuantumGate::H(q));
                circuit.add_gate(QuantumGate::RZ(q, 2.0 * beta));
                circuit.add_gate(QuantumGate::H(q));
            }
        }
        Ok(circuit)
    }

    /// The exact cost expectation `<γ,β|C|γ,β>` of the QAOA state.
    ///
    /// # Errors
    ///
    /// As for [`QaoaOptimizer::circuit_for`], and
    /// [`QuantumError::TooManyQubits`] above the simulator's limit.
    pub fn expected_energy(
        &self,
        problem: &QuboProblem,
        gammas: &[f64],
        betas: &[f64],
    ) -> Result<f64, QuantumError> {
        let table = energy_table(problem)?;
        let circuit = self.circuit_for(problem, gammas, betas)?;
        let mut state = StateVector::new(self.num_qubits)?;
        state.run_unitary(&circuit)?;
        Ok(state.expectation_diagonal(|x| table[x]))
    }

    /// Trains the QAOA angles for `problem` by Nelder–Mead (random restarts
    /// from `rng`), then samples the trained state.
    ///
    /// # Errors
    ///
    /// As for [`QaoaOptimizer::expected_energy`];
    /// [`QuantumError::InvalidInput`] for zero restarts.
    pub fn optimize(
        &self,
        problem: &QuboProblem,
        config: &VariationalConfig,
        rng: &mut SimRng,
    ) -> Result<VariationalResult, QuantumError> {
        let table = energy_table(problem)?;
        let p = self.num_layers;
        // Validate once before training.
        self.circuit_for(problem, &vec![0.0; p], &vec![0.0; p])?;
        let mut objective = |params: &[f64]| -> f64 {
            let (g, b) = params.split_at(p);
            self.circuit_for(problem, g, b)
                .and_then(|c| {
                    let mut s = StateVector::new(self.num_qubits)?;
                    s.run_unitary(&c)?;
                    Ok(s.expectation_diagonal(|x| table[x]))
                })
                .unwrap_or(f64::INFINITY)
        };
        let params = train(2 * p, config, rng, &mut objective)?;
        let (g, b) = params.split_at(p);
        let circuit = self.circuit_for(problem, g, b)?;
        finish(problem, &table, circuit, params, config, rng)
    }
}

impl VqeEntailmentSolver {
    /// The number of qubits.
    #[must_use]
    pub fn num_qubits(&self) -> usize {
        self.num_qubits
    }

    /// The hardware-efficient ansatz with the given angles: for each of
    /// `layers` layers an `RY` on every qubit followed by a CNOT chain
    /// `(0,1), (1,2), ...`, then a final `RY` layer. It needs
    /// `(layers + 1) · num_qubits` angles.
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] for a wrong number of angles or a
    /// non-finite angle.
    pub fn ansatz(&self, layers: usize, angles: &[f64]) -> Result<QuantumCircuit, QuantumError> {
        let n = self.num_qubits;
        let needed = (layers + 1) * n;
        if angles.len() != needed {
            return Err(QuantumError::InvalidInput(format!(
                "the ansatz needs {needed} angles, {} given",
                angles.len()
            )));
        }
        if angles.iter().any(|a| !a.is_finite()) {
            return Err(QuantumError::InvalidInput(
                "angle is not finite".to_string(),
            ));
        }
        let mut circuit = QuantumCircuit::new(n);
        circuit.add_metadata("algorithm".to_string(), "vqe".to_string());
        let mut k = 0;
        for layer in 0..=layers {
            for q in 0..n {
                circuit.add_gate(QuantumGate::RY(q, angles[k]));
                k += 1;
            }
            if layer < layers {
                for q in 0..n.saturating_sub(1) {
                    circuit.add_gate(QuantumGate::CNOT(q, q + 1));
                }
            }
        }
        Ok(circuit)
    }

    /// Runs VQE on the diagonal cost of `problem` with a `layers`-deep
    /// hardware-efficient ansatz; at most `num_iterations` Nelder–Mead
    /// iterations per restart (the solver's `num_iterations` overrides
    /// `config.max_iterations`).
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] when the problem does not have
    /// `num_qubits` variables or is malformed;
    /// [`QuantumError::TooManyQubits`] above the simulator's limit.
    pub fn minimize(
        &self,
        problem: &QuboProblem,
        layers: usize,
        config: &VariationalConfig,
        rng: &mut SimRng,
    ) -> Result<VariationalResult, QuantumError> {
        if problem.num_vars != self.num_qubits {
            return Err(QuantumError::InvalidInput(format!(
                "problem of {} variables for a {}-qubit VQE",
                problem.num_vars, self.num_qubits
            )));
        }
        let table = energy_table(problem)?;
        let n_params = (layers + 1) * self.num_qubits;
        let mut objective = |params: &[f64]| -> f64 {
            self.ansatz(layers, params)
                .and_then(|c| {
                    let mut s = StateVector::new(self.num_qubits)?;
                    s.run_unitary(&c)?;
                    Ok(s.expectation_diagonal(|x| table[x]))
                })
                .unwrap_or(f64::INFINITY)
        };
        let config = VariationalConfig {
            max_iterations: self.num_iterations,
            ..config.clone()
        };
        let params = train(n_params, &config, rng, &mut objective)?;
        let circuit = self.ansatz(layers, &params)?;
        finish(problem, &table, circuit, params, &config, rng)
    }
}
