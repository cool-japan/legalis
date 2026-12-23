//! Quantum-Ready Legal Logic (v0.3.3)
//!
//! This module provides quantum computing primitives and quantum-inspired algorithms
//! for legal reasoning. It includes:
//!
//! - Quantum circuit generation for legal decision problems
//! - Quantum-inspired optimization (annealing, QAOA)
//! - Hybrid classical-quantum evaluation pipelines
//! - Post-quantum cryptographic proofs
//! - Quantum constraint satisfaction solvers
//!
//! **Everything here runs classically.** Circuits are executed by the exact
//! state-vector simulator [`StateVector`] (at most
//! [`MAX_SIMULATED_QUBITS`] qubits); nothing talks to quantum hardware. The
//! circuits can be exported with [`QuantumCircuit::to_qiskit`] and the
//! Ising models with [`IsingModel::to_dwave_format`] for execution
//! elsewhere.
//!
//! What each part computes (0.1.7):
//!
//! * [`CompiledOracle`] / [`QuantumCircuit::try_from_condition`]: a reversible
//!   X/CNOT/Toffoli oracle for the Boolean structure of a condition, with
//!   ancillas uncomputed.
//! * [`ConditionQubo`] / [`QuantumAnnealingOptimizer::statute_to_condition_qubo`]:
//!   penalty QUBOs whose ground states are the satisfying atom
//!   assignments; [`anneal`] is Metropolis simulated annealing with a
//!   seeded [`SimRng`](crate::sim_rng::SimRng);
//!   [`QuboProblem::try_brute_force_minimum`] is exact.
//! * [`IsingModel::to_qubo`]: the exact `s = 2x - 1` substitution.
//! * [`QaoaOptimizer::optimize`] and [`VqeEntailmentSolver::minimize`]:
//!   QAOA and VQE trained by Nelder–Mead on the simulator.
//! * [`DefaultHybridEvaluator::evaluate_with_context`]: classical atom
//!   evaluation, oracle simulation and shot statistics.
//! * [`VqeEntailmentSolver::try_entails`]: an exact, classical entailment
//!   decision procedure (see [`entailment`]).
//! * [`QuantumProof::sign_with_key`] / [`QuantumProof::verify_with_key`] and
//!   [`QuantumAuditTrail::record_signed`] /
//!   [`QuantumAuditTrail::verify_with_key`]: ML-DSA (Dilithium) and SLH-DSA
//!   (SPHINCS+) signatures through `legalis_crypto::sign`, checked against
//!   a trusted public key, and a SHA3-256 hash chain (see [`signing`]).
//!   Falcon is unsupported; Kyber is a KEM, not a signature.

use crate::{Condition, Statute};
use std::collections::HashMap;
use std::fmt;

mod anneal;
pub mod entailment;
mod error;
mod hybrid;
mod logic;
mod nelder_mead;
mod oracle;
mod qubo_encode;
pub mod signing;
mod statevector;
mod variational;

#[cfg(test)]
mod tests_algorithms;
#[cfg(test)]
mod tests_logic;
#[cfg(test)]
mod tests_signing;

pub use anneal::{
    AnnealConfig, AnnealResult, DEFAULT_ANNEAL_SEED, IsingQubo, MAX_BRUTE_FORCE_VARS, anneal,
};
pub use entailment::EntailmentCheck;
pub use error::QuantumError;
pub use hybrid::{ContextHybridResult, MAX_TRUTH_TABLE_ATOMS, wilson_interval};
pub use oracle::CompiledOracle;
pub use qubo_encode::ConditionQubo;
pub use signing::{AuditCheckpoint, AuditTrailVerified};
pub use statevector::{MAX_SIMULATED_QUBITS, StateVector};
pub use variational::{VariationalConfig, VariationalResult};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

// ============================================================================
// 1. QUANTUM CIRCUIT GENERATION FOR LEGAL PROBLEMS
// ============================================================================

/// Quantum gate types for legal circuit construction
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum QuantumGate {
    /// Hadamard gate - creates superposition
    H(usize),
    /// Pauli-X gate - NOT operation
    X(usize),
    /// Pauli-Y gate
    Y(usize),
    /// Pauli-Z gate
    Z(usize),
    /// Controlled-NOT gate
    CNOT(usize, usize),
    /// Rotation around Z-axis
    RZ(usize, f64),
    /// Rotation around Y-axis
    RY(usize, f64),
    /// Toffoli gate (CCNOT)
    Toffoli(usize, usize, usize),
    /// Measurement gate
    Measure(usize),
}

impl fmt::Display for QuantumGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QuantumGate::H(q) => write!(f, "H(q{})", q),
            QuantumGate::X(q) => write!(f, "X(q{})", q),
            QuantumGate::Y(q) => write!(f, "Y(q{})", q),
            QuantumGate::Z(q) => write!(f, "Z(q{})", q),
            QuantumGate::CNOT(c, t) => write!(f, "CNOT(q{}, q{})", c, t),
            QuantumGate::RZ(q, theta) => write!(f, "RZ(q{}, {})", q, theta),
            QuantumGate::RY(q, theta) => write!(f, "RY(q{}, {})", q, theta),
            QuantumGate::Toffoli(c1, c2, t) => write!(f, "Toffoli(q{}, q{}, q{})", c1, c2, t),
            QuantumGate::Measure(q) => write!(f, "Measure(q{})", q),
        }
    }
}

/// Quantum circuit for legal decision problems
///
/// # Example
///
/// ```
/// use legalis_core::quantum::{QuantumCircuit, QuantumGate};
///
/// let mut circuit = QuantumCircuit::new(2);
/// circuit.add_gate(QuantumGate::H(0)); // Superposition for uncertainty
/// circuit.add_gate(QuantumGate::CNOT(0, 1)); // Entangle conditions
/// circuit.add_gate(QuantumGate::Measure(0));
///
/// assert_eq!(circuit.num_qubits(), 2);
/// assert_eq!(circuit.num_gates(), 3);
///
/// let qiskit = circuit.to_qiskit();
/// assert!(qiskit.contains("QuantumCircuit(2)"));
/// assert!(qiskit.contains("qc.h(0)"));
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct QuantumCircuit {
    num_qubits: usize,
    gates: Vec<QuantumGate>,
    metadata: HashMap<String, String>,
}

impl QuantumCircuit {
    /// Create a new quantum circuit with specified number of qubits
    pub fn new(num_qubits: usize) -> Self {
        Self {
            num_qubits,
            gates: Vec::new(),
            metadata: HashMap::new(),
        }
    }

    /// Add a quantum gate to the circuit
    pub fn add_gate(&mut self, gate: QuantumGate) {
        self.gates.push(gate);
    }

    /// Get the number of qubits in the circuit
    pub fn num_qubits(&self) -> usize {
        self.num_qubits
    }

    /// Get the number of gates in the circuit
    pub fn num_gates(&self) -> usize {
        self.gates.len()
    }

    /// Add metadata to the circuit
    pub fn add_metadata(&mut self, key: String, value: String) {
        self.metadata.insert(key, value);
    }

    /// The gates, in order.
    #[must_use]
    pub fn gates(&self) -> &[QuantumGate] {
        &self.gates
    }

    /// The metadata value stored under `key`.
    #[must_use]
    pub fn metadata(&self, key: &str) -> Option<&str> {
        self.metadata.get(key).map(String::as_str)
    }

    /// The circuit that measures whether a uniformly random assignment of
    /// the condition's atoms satisfies it: `H` on every atom qubit (each
    /// atom equally likely true or false), the reversible oracle of
    /// [`CompiledOracle::compile`], and a measurement of the output qubit.
    /// The probability of measuring `1` is the share of satisfying atom
    /// assignments. Use [`CompiledOracle::compile`] for the bare oracle.
    ///
    /// A condition nested more than 100 levels deep (which
    /// [`Condition::evaluate`] refuses too) cannot be compiled; this
    /// function then returns a one-qubit circuit that only measures `|0>`
    /// and carries the metadata entry `error`, a circuit that does not
    /// stand for the condition. [`QuantumCircuit::try_from_condition`]
    /// returns the error instead.
    #[deprecated(
        since = "0.1.7",
        note = "a condition that cannot be compiled gives a placeholder circuit; use QuantumCircuit::try_from_condition"
    )]
    pub fn from_condition(condition: &Condition) -> Self {
        match Self::try_from_condition(condition) {
            Ok(circuit) => circuit,
            Err(err) => {
                let mut circuit = Self::new(1);
                circuit.add_metadata("error".to_string(), err.to_string());
                circuit.add_gate(QuantumGate::Measure(0));
                circuit
            }
        }
    }

    /// The circuit that measures whether a uniformly random assignment of
    /// the condition's atoms satisfies it: `H` on every atom qubit (each
    /// atom equally likely true or false), the reversible oracle of
    /// [`CompiledOracle::compile`], and a measurement of the output qubit.
    /// The probability of measuring `1` is the share of satisfying atom
    /// assignments.
    ///
    /// # Errors
    ///
    /// [`QuantumError::TooDeep`] beyond 100 levels of nesting.
    pub fn try_from_condition(condition: &Condition) -> Result<Self, QuantumError> {
        let oracle = CompiledOracle::compile(condition)?;
        let atoms = oracle.atoms().len();
        let output = oracle.output_qubit();
        let mut circuit = Self::new(oracle.num_qubits());
        circuit.metadata = oracle.circuit().metadata.clone();
        for q in 0..atoms {
            circuit.add_gate(QuantumGate::H(q));
        }
        for g in oracle.circuit().gates() {
            circuit.add_gate(g.clone());
        }
        circuit.add_gate(QuantumGate::Measure(output));
        Ok(circuit)
    }

    /// Export to Qiskit-compatible Python code
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::quantum::{QuantumCircuit, QuantumGate};
    ///
    /// let mut circuit = QuantumCircuit::new(3);
    /// circuit.add_gate(QuantumGate::H(0));
    /// circuit.add_gate(QuantumGate::CNOT(0, 1));
    /// circuit.add_gate(QuantumGate::X(2));
    ///
    /// let qiskit_code = circuit.to_qiskit();
    /// assert!(qiskit_code.contains("from qiskit import QuantumCircuit"));
    /// assert!(qiskit_code.contains("qc = QuantumCircuit(3)"));
    /// assert!(qiskit_code.contains("qc.h(0)"));
    /// assert!(qiskit_code.contains("qc.cx(0, 1)"));
    /// assert!(qiskit_code.contains("qc.x(2)"));
    /// ```
    pub fn to_qiskit(&self) -> String {
        let mut code = String::from("from qiskit import QuantumCircuit\n\n");
        code.push_str(&format!("qc = QuantumCircuit({})\n", self.num_qubits));

        for gate in &self.gates {
            match gate {
                QuantumGate::H(q) => code.push_str(&format!("qc.h({})\n", q)),
                QuantumGate::X(q) => code.push_str(&format!("qc.x({})\n", q)),
                QuantumGate::Y(q) => code.push_str(&format!("qc.y({})\n", q)),
                QuantumGate::Z(q) => code.push_str(&format!("qc.z({})\n", q)),
                QuantumGate::CNOT(c, t) => code.push_str(&format!("qc.cx({}, {})\n", c, t)),
                QuantumGate::RZ(q, theta) => code.push_str(&format!("qc.rz({}, {})\n", theta, q)),
                QuantumGate::RY(q, theta) => code.push_str(&format!("qc.ry({}, {})\n", theta, q)),
                QuantumGate::Toffoli(c1, c2, t) => {
                    code.push_str(&format!("qc.ccx({}, {}, {})\n", c1, c2, t))
                }
                QuantumGate::Measure(q) => code.push_str(&format!("qc.measure({}, {})\n", q, q)),
            }
        }

        code
    }
}

// ============================================================================
// 2. QUANTUM-INSPIRED OPTIMIZATION ALGORITHMS
// ============================================================================

/// QUBO (Quadratic Unconstrained Binary Optimization) problem representation
///
/// Used to convert legal constraint satisfaction problems to quantum annealing format.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct QuboProblem {
    /// Quadratic coefficients matrix
    pub q_matrix: HashMap<(usize, usize), f64>,
    /// Number of variables
    pub num_vars: usize,
}

impl QuboProblem {
    /// Create a new QUBO problem
    pub fn new(num_vars: usize) -> Self {
        Self {
            q_matrix: HashMap::new(),
            num_vars,
        }
    }

    /// Add a quadratic coefficient
    pub fn add_coefficient(&mut self, i: usize, j: usize, value: f64) {
        self.q_matrix.insert((i, j), value);
    }

    /// Evaluate the QUBO energy for a given binary solution
    pub fn evaluate(&self, solution: &[bool]) -> f64 {
        let mut energy = 0.0;

        for ((i, j), coeff) in &self.q_matrix {
            let x_i = if solution[*i] { 1.0 } else { 0.0 };
            let x_j = if solution[*j] { 1.0 } else { 0.0 };
            energy += coeff * x_i * x_j;
        }

        energy
    }
}

/// Quantum-inspired annealing optimizer for constraint satisfaction
///
/// # Example
///
/// ```
/// use legalis_core::quantum::QuantumAnnealingOptimizer;
///
/// let optimizer = QuantumAnnealingOptimizer::new(10, 100);
/// assert_eq!(optimizer.num_vars(), 10);
/// assert_eq!(optimizer.max_iterations(), 100);
///
/// // Minimize x0 AND x1 (both should be 0)
/// let mut problem = optimizer.create_problem();
/// problem.add_coefficient(0, 0, -1.0); // Prefer x0 = 1
/// problem.add_coefficient(1, 1, -1.0); // Prefer x1 = 1
/// problem.add_coefficient(0, 1, 2.0);  // Penalty for both = 1
///
/// let mut rng = legalis_core::sim_rng::SimRng::seed_from_u64(7);
/// let result = optimizer.try_solve(&problem, &mut rng).unwrap();
/// assert_eq!(result.solution.len(), 10);
/// // Exactly one of x0, x1 is set in the optimum (energy -1).
/// assert_eq!(result.energy, -1.0);
/// ```
#[derive(Debug, Clone)]
pub struct QuantumAnnealingOptimizer {
    num_vars: usize,
    max_iterations: usize,
    temperatures: Option<(f64, f64)>,
    restarts: usize,
}

impl QuantumAnnealingOptimizer {
    /// Create a new quantum annealing optimizer
    pub fn new(num_vars: usize, max_iterations: usize) -> Self {
        Self {
            num_vars,
            max_iterations,
            temperatures: None,
            restarts: AnnealConfig::default().restarts,
        }
    }

    /// Create a QUBO problem compatible with this optimizer
    pub fn create_problem(&self) -> QuboProblem {
        QuboProblem::new(self.num_vars)
    }

    /// Get number of variables
    pub fn num_vars(&self) -> usize {
        self.num_vars
    }

    /// Get maximum iterations
    pub fn max_iterations(&self) -> usize {
        self.max_iterations
    }

    /// Sets the start and end temperatures of the geometric cooling
    /// schedule. By default both are scaled to each problem (see
    /// [`AnnealConfig`]).
    #[must_use]
    pub fn with_temperatures(mut self, initial: f64, final_temperature: f64) -> Self {
        self.temperatures = Some((initial, final_temperature));
        self
    }

    /// Sets the number of independent restarts (default 8).
    #[must_use]
    pub fn with_restarts(mut self, restarts: usize) -> Self {
        self.restarts = restarts;
        self
    }

    /// The annealing parameters: `max_iterations` sweeps per restart.
    #[must_use]
    pub fn config(&self) -> AnnealConfig {
        AnnealConfig {
            sweeps: self.max_iterations,
            restarts: self.restarts,
            initial_temperature: self.temperatures.map(|t| t.0),
            final_temperature: self.temperatures.map(|t| t.1),
        }
    }

    /// Minimises `problem` by simulated annealing (see [`anneal`]) with the
    /// randomness of `rng`. The solution has `problem.num_vars` entries.
    ///
    /// # Errors
    ///
    /// As for [`anneal`].
    pub fn try_solve(
        &self,
        problem: &QuboProblem,
        rng: &mut crate::sim_rng::SimRng,
    ) -> Result<AnnealResult, QuantumError> {
        anneal(problem, &self.config(), rng)
    }

    /// Solve the QUBO problem using simulated annealing, seeded with
    /// [`DEFAULT_ANNEAL_SEED`]. Returns an empty vector when the problem is
    /// invalid (a coefficient outside `num_vars` or not finite) or the
    /// optimizer is misconfigured.
    #[deprecated(
        since = "0.1.7",
        note = "use try_solve, which takes a seeded SimRng and reports invalid problems"
    )]
    pub fn solve(&self, problem: &QuboProblem) -> Vec<bool> {
        let mut rng = crate::sim_rng::SimRng::seed_from_u64(DEFAULT_ANNEAL_SEED);
        self.try_solve(problem, &mut rng)
            .map(|r| r.solution)
            .unwrap_or_default()
    }

    /// Convert statute constraints to QUBO problem
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    /// use legalis_core::quantum::QuantumAnnealingOptimizer;
    ///
    /// let statute = Statute::new(
    ///     "tax-credit",
    ///     "Tax Credit",
    ///     Effect::new(EffectType::Grant, "Tax benefit")
    /// )
    /// .with_precondition(Condition::Income {
    ///     operator: ComparisonOp::LessThan,
    ///     value: 50000
    /// });
    ///
    /// let optimizer = QuantumAnnealingOptimizer::new(5, 50);
    /// let qubo = optimizer.statute_to_condition_qubo(&statute)?;
    /// // One variable (the income atom); its ground state sets it to 1.
    /// assert_eq!(qubo.problem().num_vars, 1);
    /// # Ok::<(), legalis_core::quantum::QuantumError>(())
    /// ```
    ///
    /// The QUBO encodes the conjunction of the statute's preconditions as
    /// described in [`ConditionQubo`]: its ground states are exactly the
    /// atom assignments that satisfy the preconditions (atoms are treated
    /// as independent Boolean variables), with minimum energy
    /// `-offset`. The number of variables follows from the preconditions,
    /// not from this optimizer's `num_vars`. A statute without
    /// preconditions gives a problem with no variables.
    ///
    /// The returned problem has lost the offset, so its minimum energy does
    /// not say whether the preconditions can hold, and a precondition
    /// nested more than 100 levels deep (which cannot be encoded) gives the
    /// same empty problem as a statute without preconditions.
    /// [`QuantumAnnealingOptimizer::statute_to_condition_qubo`] keeps the
    /// offset and returns the error.
    #[deprecated(
        since = "0.1.7",
        note = "drops the offset and turns an encoding failure into an empty problem; use QuantumAnnealingOptimizer::statute_to_condition_qubo"
    )]
    pub fn statute_to_qubo(&self, statute: &Statute) -> QuboProblem {
        self.statute_to_condition_qubo(statute)
            .map(ConditionQubo::into_problem)
            .unwrap_or_else(|_| QuboProblem::new(0))
    }

    /// The QUBO encoding of the conjunction of the statute's preconditions
    /// (see [`ConditionQubo`]).
    ///
    /// # Errors
    ///
    /// [`QuantumError::TooDeep`] beyond 100 levels of nesting.
    pub fn statute_to_condition_qubo(
        &self,
        statute: &Statute,
    ) -> Result<ConditionQubo, QuantumError> {
        let mut iter = statute.preconditions.iter();
        let Some(first) = iter.next() else {
            return Ok(ConditionQubo::empty());
        };
        let conjunction = iter.fold(first.clone(), |acc, c| acc.and(c.clone()));
        ConditionQubo::encode(&conjunction)
    }
}

/// QAOA (Quantum Approximate Optimization Algorithm) framework
#[derive(Debug, Clone)]
pub struct QaoaOptimizer {
    num_qubits: usize,
    num_layers: usize,
}

impl QaoaOptimizer {
    /// Create a new QAOA optimizer
    pub fn new(num_qubits: usize, num_layers: usize) -> Self {
        Self {
            num_qubits,
            num_layers,
        }
    }

    /// The problem-independent part of a QAOA circuit: the initial `H`
    /// layer and a measurement of every qubit. It carries no cost or mixer
    /// layer, because this optimizer has no problem; build the real circuit
    /// with [`QaoaOptimizer::circuit_for`] or train it with
    /// [`QaoaOptimizer::optimize`].
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::quantum::{QaoaOptimizer, QuboProblem};
    ///
    /// let qaoa = QaoaOptimizer::new(2, 1);
    /// let mut problem = QuboProblem::new(2);
    /// problem.add_coefficient(0, 1, 1.0);
    /// let circuit = qaoa.circuit_for(&problem, &[0.4], &[0.3]).unwrap();
    /// assert_eq!(circuit.num_qubits(), 2);
    /// assert!(circuit.to_qiskit().contains("qc.rz("));
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "carries no cost layer; use circuit_for(problem, gammas, betas) or optimize"
    )]
    pub fn generate_circuit(&self) -> QuantumCircuit {
        let mut circuit = QuantumCircuit::new(self.num_qubits);
        for i in 0..self.num_qubits {
            circuit.add_gate(QuantumGate::H(i));
        }
        for i in 0..self.num_qubits {
            circuit.add_gate(QuantumGate::Measure(i));
        }
        circuit
    }
}

// ============================================================================
// 3. HYBRID CLASSICAL-QUANTUM EVALUATION
// ============================================================================

/// Result from hybrid quantum-classical evaluation
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct HybridEvaluationResult {
    /// The classical answer.
    pub classical_result: bool,
    /// The answer of the quantum step (`None` when it could not run).
    pub quantum_result: Option<bool>,
    /// See [`HybridQuantumEvaluator::result_confidence`].
    pub confidence: f64,
    /// Wall-clock duration of the pipeline.
    pub processing_time_ms: u64,
}

/// Trait for hybrid quantum-classical evaluation
///
/// Enables preprocessing with classical logic, quantum evaluation,
/// and classical post-processing. For [`DefaultHybridEvaluator`] the
/// context-free pipeline answers whether some assignment of the
/// condition's atoms satisfies it (see `quantum::hybrid`); evaluation in a
/// context is [`DefaultHybridEvaluator::evaluate_with_context`].
pub trait HybridQuantumEvaluator {
    /// Classical preprocessing step
    fn classical_preprocess(&self, input: &Condition) -> Vec<bool>;

    /// Quantum evaluation step (simulated)
    fn quantum_evaluate(&self, preprocessed: &[bool]) -> Option<bool>;

    /// Classical post-processing step
    fn classical_postprocess(&self, quantum_result: Option<bool>) -> bool;

    /// The confidence reported with a result. The default pipeline is
    /// deterministic, so the default is `1.0` when the quantum step
    /// produced an answer and `0.0` when it did not; an implementation
    /// with a sampling back end overrides this with its shot statistics.
    fn result_confidence(&self, _condition: &Condition, quantum_result: Option<bool>) -> f64 {
        if quantum_result.is_some() { 1.0 } else { 0.0 }
    }

    /// Full hybrid evaluation pipeline
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::quantum::{HybridQuantumEvaluator, DefaultHybridEvaluator};
    /// use legalis_core::Condition;
    ///
    /// let evaluator = DefaultHybridEvaluator::new();
    /// let condition = Condition::custom("test_condition".to_string());
    ///
    /// // A single atom can be true, so the condition is satisfiable.
    /// let result = evaluator.evaluate_hybrid(&condition);
    /// assert_eq!(result.quantum_result, Some(true));
    /// assert!(result.classical_result);
    /// assert!(result.confidence >= 0.0 && result.confidence <= 1.0);
    /// ```
    fn evaluate_hybrid(&self, condition: &Condition) -> HybridEvaluationResult {
        let start = std::time::Instant::now();

        let preprocessed = self.classical_preprocess(condition);
        let quantum_result = self.quantum_evaluate(&preprocessed);
        let classical_result = self.classical_postprocess(quantum_result);

        let confidence = self.result_confidence(condition, quantum_result);

        HybridEvaluationResult {
            classical_result,
            quantum_result,
            confidence,
            processing_time_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    }
}

/// Default implementation of hybrid evaluator
///
/// In a context: [`DefaultHybridEvaluator::evaluate_with_context`]. Without
/// one (the [`HybridQuantumEvaluator`] methods): satisfiability of the
/// condition's Boolean structure — `classical_preprocess` returns the truth
/// table over the atoms (empty above [`MAX_TRUTH_TABLE_ATOMS`] atoms),
/// `quantum_evaluate` simulates the truth-table oracle on the uniform
/// superposition and answers whether the output can be `1`, and
/// `classical_postprocess` passes that answer on (`false` when there is
/// none). `evaluate_hybrid` reports the classical satisfiability answer,
/// the quantum one, and confidence `1.0` when both agree (`0.0`
/// otherwise). `quantum_result: None` with confidence `0.0` means the
/// question was not decided (more than [`MAX_TRUTH_TABLE_ATOMS`] atoms, or
/// nesting deeper than 100 levels) and `classical_result` is then
/// meaningless; [`DefaultHybridEvaluator::try_is_satisfiable`] reports the
/// reason instead.
#[derive(Debug, Clone)]
pub struct DefaultHybridEvaluator {
    use_quantum_fallback: bool,
    shots: usize,
    readout_error: f64,
    seed: u64,
}

impl DefaultHybridEvaluator {
    /// Create a new default hybrid evaluator (1024 shots, no readout
    /// error, seed 0).
    pub fn new() -> Self {
        Self {
            use_quantum_fallback: true,
            shots: 1024,
            readout_error: 0.0,
            seed: 0,
        }
    }
}

impl Default for DefaultHybridEvaluator {
    fn default() -> Self {
        Self::new()
    }
}

impl HybridQuantumEvaluator for DefaultHybridEvaluator {
    fn classical_preprocess(&self, condition: &Condition) -> Vec<bool> {
        self.truth_table(condition).unwrap_or_default()
    }

    fn quantum_evaluate(&self, preprocessed: &[bool]) -> Option<bool> {
        if !self.use_quantum_fallback {
            return None;
        }
        Self::satisfying_probability(preprocessed)
            .ok()
            .map(|p| p > 1e-12)
    }

    fn classical_postprocess(&self, quantum_result: Option<bool>) -> bool {
        quantum_result.unwrap_or(false)
    }

    fn evaluate_hybrid(&self, condition: &Condition) -> HybridEvaluationResult {
        let start = std::time::Instant::now();
        let table = self.classical_preprocess(condition);
        let quantum_result = self.quantum_evaluate(&table);
        let classical_result = table.iter().any(|&row| row);
        let confidence = match quantum_result {
            Some(q) if q == classical_result && !table.is_empty() => 1.0,
            _ => 0.0,
        };
        HybridEvaluationResult {
            classical_result,
            quantum_result,
            confidence,
            processing_time_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    }
}

/// VQE (Variational Quantum Eigensolver) for legal entailment
#[derive(Debug, Clone)]
pub struct VqeEntailmentSolver {
    num_qubits: usize,
    num_iterations: usize,
}

impl VqeEntailmentSolver {
    /// Create a new VQE entailment solver
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::quantum::VqeEntailmentSolver;
    ///
    /// let vqe = VqeEntailmentSolver::new(3, 100);
    /// let circuit = vqe.variational_circuit();
    /// assert_eq!(circuit.num_qubits(), 3);
    /// ```
    pub fn new(num_qubits: usize, num_iterations: usize) -> Self {
        Self {
            num_qubits,
            num_iterations,
        }
    }

    /// Generate variational quantum circuit
    pub fn variational_circuit(&self) -> QuantumCircuit {
        let mut circuit = QuantumCircuit::new(self.num_qubits);

        // Variational ansatz
        for i in 0..self.num_qubits {
            circuit.add_gate(QuantumGate::RY(i, 0.5));
        }

        for i in 0..self.num_qubits.saturating_sub(1) {
            circuit.add_gate(QuantumGate::CNOT(i, i + 1));
        }

        circuit
    }

    /// Whether `premise` entails `hypothesis`: `true` only when
    /// [`VqeEntailmentSolver::try_entails`] proves it, `false` when it is
    /// refuted *or cannot be decided* (an unsupported kind of condition, a
    /// search space over the limit). Use `try_entails` to tell these apart.
    ///
    /// ```
    /// use legalis_core::quantum::VqeEntailmentSolver;
    /// use legalis_core::{Condition, ComparisonOp};
    ///
    /// let solver = VqeEntailmentSolver::new(3, 100);
    /// let adult21 = Condition::age(ComparisonOp::GreaterOrEqual, 21);
    /// let adult18 = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    /// assert!(solver.entails(&adult21, &adult18));
    /// assert!(!solver.entails(&adult18, &adult21));
    /// ```
    pub fn entails(&self, premise: &Condition, hypothesis: &Condition) -> bool {
        self.try_entails(premise, hypothesis)
            .is_ok_and(|check| check.entailed)
    }

    /// Decides whether `premise` entails `hypothesis` with the exact
    /// classical procedure of [`entailment`] (the decision does not use
    /// the variational circuit; [`VqeEntailmentSolver::minimize`] is the
    /// VQE).
    ///
    /// # Errors
    ///
    /// As for [`entailment::decide`].
    pub fn try_entails(
        &self,
        premise: &Condition,
        hypothesis: &Condition,
    ) -> Result<EntailmentCheck, QuantumError> {
        entailment::decide(premise, hypothesis)
    }

    /// Get the number of iterations configured
    pub fn num_iterations(&self) -> usize {
        self.num_iterations
    }
}

// ============================================================================
// 4. QUANTUM-SAFE CRYPTOGRAPHIC PROOFS
// ============================================================================

/// Post-quantum signature schemes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum PostQuantumScheme {
    /// NIST Dilithium (lattice-based)
    Dilithium,
    /// NIST Falcon (lattice-based)
    Falcon,
    /// NIST SPHINCS+ (hash-based)
    SphincsPlus,
    /// Kyber (lattice-based encryption)
    Kyber,
}

impl fmt::Display for PostQuantumScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PostQuantumScheme::Dilithium => write!(f, "Dilithium"),
            PostQuantumScheme::Falcon => write!(f, "Falcon"),
            PostQuantumScheme::SphincsPlus => write!(f, "SPHINCS+"),
            PostQuantumScheme::Kyber => write!(f, "Kyber"),
        }
    }
}

/// Quantum-resistant cryptographic proof: a post-quantum signature over
/// data, made through `legalis_crypto::sign` (see [`signing`]).
///
/// # Example
///
/// ```
/// use legalis_core::quantum::{QuantumProof, PostQuantumScheme};
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
///
/// let key = SigningKey::generate(SignatureAlgorithm::MlDsa65)?;
/// let data = b"legal statute v1.0";
/// let proof = QuantumProof::sign_with_key(data, &key)?;
///
/// assert_eq!(proof.scheme(), PostQuantumScheme::Dilithium);
/// assert!(proof.verify_with_key(data, key.public_key()).is_ok());
/// assert!(proof.verify_with_key(b"tampered data", key.public_key()).is_err());
///
/// let stranger = SigningKey::generate(SignatureAlgorithm::MlDsa65)?;
/// assert!(proof.verify_with_key(data, stranger.public_key()).is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct QuantumProof {
    scheme: PostQuantumScheme,
    signature: Vec<u8>,
    public_key: Vec<u8>,
    /// 1: a 0.1.6 keyless digest (the default when reading 0.1.6 data);
    /// 2: a `legalis_crypto` signature and public key.
    #[cfg_attr(feature = "serde", serde(default = "signing::legacy_proof_format"))]
    format_version: u8,
}

impl QuantumProof {
    /// Signs `data` with a key generated for this one proof and carries
    /// its public key. Such a proof cannot show who signed (anyone can
    /// generate a key); it is kept for 0.1.6 callers. Dilithium uses
    /// ML-DSA-65, SPHINCS+ uses SLH-DSA-SHAKE-128f. Falcon and Kyber, and a
    /// failure to generate a key, give a proof that never verifies.
    #[deprecated(
        since = "0.1.7",
        note = "keyless; use sign_with_key with a key whose public half the verifier trusts"
    )]
    pub fn sign(data: &[u8], scheme: PostQuantumScheme) -> Self {
        Self::sign_ephemeral(data, scheme)
    }

    /// Always `false`. Without a public key that the verifier already
    /// trusts no signature shows who signed: checking against the key
    /// carried in the proof would accept any forger, who simply carries
    /// their own key (0.1.6 accepted its keyless digests here). Use
    /// [`QuantumProof::verify_with_key`]; to trust the carried key
    /// deliberately, parse it with `legalis_crypto::sign::PublicKey::from_bytes`
    /// and pass it there.
    #[deprecated(
        since = "0.1.7",
        note = "always false: no trusted key; use verify_with_key with a trusted public key"
    )]
    pub fn verify(&self, _data: &[u8]) -> bool {
        false
    }

    /// Get the cryptographic scheme used
    pub fn scheme(&self) -> PostQuantumScheme {
        self.scheme
    }

    /// Get signature bytes (the `legalis_crypto` signature encoding; for a
    /// 0.1.6 proof, the digest)
    pub fn signature(&self) -> &[u8] {
        &self.signature
    }

    /// Get public key bytes (the `legalis_crypto` public-key encoding;
    /// for a 0.1.6 proof, the constant placeholder of that version)
    pub fn public_key(&self) -> &[u8] {
        &self.public_key
    }
}

/// Quantum-resistant audit trail: entries chained with SHA3-256 and signed
/// with a post-quantum key (see [`signing`] for the format).
///
/// # Example
///
/// ```
/// use legalis_core::clock::FixedClock;
/// use legalis_core::quantum::{QuantumAuditTrail, PostQuantumScheme};
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
///
/// let key = SigningKey::generate(SignatureAlgorithm::MlDsa65)?;
/// let clock = FixedClock::from_unix_seconds(1_700_000_000).ok_or("clock")?;
/// let mut trail = QuantumAuditTrail::new(PostQuantumScheme::Dilithium);
/// trail.record_signed("statute_created", b"statute-001", &key, &clock)?;
/// trail.record_signed("statute_modified", b"statute-001-v2", &key, &clock)?;
///
/// assert_eq!(trail.len(), 2);
/// assert_eq!(trail.verify_with_key(key.public_key())?.entries, 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct QuantumAuditTrail {
    entries: Vec<AuditEntry>,
    scheme: PostQuantumScheme,
    /// 1: a 0.1.6 trail (the default when reading 0.1.6 data, entries
    /// unchained); 2: chained, signed entries.
    #[cfg_attr(feature = "serde", serde(default = "signing::legacy_trail_format"))]
    format_version: u8,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub(crate) struct AuditEntry {
    pub(crate) timestamp: u64,
    pub(crate) action: String,
    pub(crate) data: Vec<u8>,
    pub(crate) proof: QuantumProof,
    /// The chain digest of this entry (absent in 0.1.6 trails).
    #[cfg_attr(feature = "serde", serde(default))]
    pub(crate) chain_digest: Option<String>,
}

impl QuantumAuditTrail {
    /// Create a new quantum-resistant audit trail
    pub fn new(scheme: PostQuantumScheme) -> Self {
        Self {
            entries: Vec::new(),
            scheme,
            format_version: signing::TRAIL_FORMAT_CHAINED,
        }
    }

    /// Records an action as a chained but **unsigned** entry, time-stamped
    /// with the system clock. Without a key nothing shows who wrote it.
    #[deprecated(
        since = "0.1.7",
        note = "unsigned; use record_signed with a signing key and a Clock"
    )]
    pub fn record(&mut self, action: &str, data: &[u8]) {
        use crate::clock::Clock;
        let now = crate::clock::SystemClock.unix_seconds();
        self.record_unsigned(action, data, u64::try_from(now).unwrap_or(0));
    }

    /// Whether the hash chain over all entries is intact. This shows
    /// integrity, not authenticity: anyone can rebuild a chain over
    /// rewritten entries. `false` when any entry is an unchained 0.1.6
    /// entry. Use `verify_with_key` with a trusted public key.
    #[deprecated(
        since = "0.1.7",
        note = "integrity only; use verify_with_key with a trusted public key"
    )]
    pub fn verify_all(&self) -> bool {
        self.chain_intact()
    }

    /// Get number of audit entries
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Check if audit trail is empty
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// ============================================================================
// 5. QUANTUM ANNEALING FOR CONSTRAINT SATISFACTION
// ============================================================================

/// Constraint satisfaction solver using quantum annealing
///
/// # Example
///
/// ```
/// use legalis_core::quantum::ConstraintSatSolver;
///
/// let mut solver = ConstraintSatSolver::new(5);
/// solver.add_constraint(0, 1, 1.0); // Variables 0 and 1 should differ
/// solver.add_constraint(1, 2, -1.0); // Variables 1 and 2 should match
///
/// let solution = solver.solve();
/// assert_eq!(solution.len(), 5);
/// ```
#[derive(Debug, Clone)]
pub struct ConstraintSatSolver {
    num_vars: usize,
    constraints: Vec<(usize, usize, f64)>,
}

impl ConstraintSatSolver {
    /// Create a new constraint satisfaction solver
    pub fn new(num_vars: usize) -> Self {
        Self {
            num_vars,
            constraints: Vec::new(),
        }
    }

    /// Add a constraint between two variables
    pub fn add_constraint(&mut self, var1: usize, var2: usize, weight: f64) {
        self.constraints.push((var1, var2, weight));
    }

    /// Convert to Ising model for quantum annealing
    pub fn to_ising_model(&self) -> IsingModel {
        let mut model = IsingModel::new(self.num_vars);

        for &(i, j, weight) in &self.constraints {
            model.add_coupling(i, j, weight);
        }

        model
    }

    /// Solve using simulated annealing on the QUBO form of the Ising model
    /// (spin `+1` is `true`), seeded with [`DEFAULT_ANNEAL_SEED`]. Returns an
    /// empty vector when a constraint names a variable outside the solver
    /// or has a non-finite weight; [`ConstraintSatSolver::try_solve`]
    /// reports that.
    pub fn solve(&self) -> Vec<bool> {
        let mut rng = crate::sim_rng::SimRng::seed_from_u64(DEFAULT_ANNEAL_SEED);
        self.try_solve(&mut rng).unwrap_or_default()
    }

    /// Minimises the Ising energy of the constraints (see [`IsingModel`]):
    /// a positive weight rewards opposite values, a negative weight equal
    /// values.
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] for a constraint outside the solver
    /// or a non-finite weight.
    pub fn try_solve(&self, rng: &mut crate::sim_rng::SimRng) -> Result<Vec<bool>, QuantumError> {
        let ising = self.to_ising_model();
        let qubo = self.ising_to_qubo(&ising)?;
        let optimizer = QuantumAnnealingOptimizer::new(self.num_vars, 200);
        Ok(optimizer.try_solve(&qubo.problem, rng)?.solution)
    }

    fn ising_to_qubo(&self, ising: &IsingModel) -> Result<IsingQubo, QuantumError> {
        ising.to_qubo()
    }
}

/// Ising model for quantum annealing
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct IsingModel {
    num_spins: usize,
    fields: Vec<f64>,
    couplings: HashMap<(usize, usize), f64>,
}

impl IsingModel {
    /// Create a new Ising model
    pub fn new(num_spins: usize) -> Self {
        Self {
            num_spins,
            fields: vec![0.0; num_spins],
            couplings: HashMap::new(),
        }
    }

    /// Add external field to a spin
    pub fn add_field(&mut self, spin: usize, field: f64) {
        if spin < self.num_spins {
            self.fields[spin] = field;
        }
    }

    /// Add coupling between two spins (replacing an earlier coupling of the
    /// same ordered pair)
    pub fn add_coupling(&mut self, spin1: usize, spin2: usize, coupling: f64) {
        self.couplings.insert((spin1, spin2), coupling);
    }

    /// Export to D-Wave compatible format
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::quantum::IsingModel;
    ///
    /// let mut model = IsingModel::new(3);
    /// model.add_field(0, 1.0);
    /// model.add_coupling(0, 1, -1.0);
    ///
    /// let dwave_format = model.to_dwave_format();
    /// assert!(dwave_format.contains("h = {"));
    /// assert!(dwave_format.contains("J = {"));
    /// ```
    pub fn to_dwave_format(&self) -> String {
        let mut output = String::from("# D-Wave Ising Model\n");

        // Fields (h)
        output.push_str("h = {\n");
        for (i, &field) in self.fields.iter().enumerate() {
            if field != 0.0 {
                output.push_str(&format!("    {}: {:.4},\n", i, field));
            }
        }
        output.push_str("}\n\n");

        // Couplings (J)
        output.push_str("J = {\n");
        for ((i, j), &coupling) in &self.couplings {
            output.push_str(&format!("    ({}, {}): {:.4},\n", i, j, coupling));
        }
        output.push_str("}\n");

        output
    }
}

// ============================================================================
// TESTS
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ComparisonOp, Effect, EffectType};

    #[test]
    fn test_quantum_circuit_creation() {
        let mut circuit = QuantumCircuit::new(3);
        assert_eq!(circuit.num_qubits(), 3);
        assert_eq!(circuit.num_gates(), 0);

        circuit.add_gate(QuantumGate::H(0));
        circuit.add_gate(QuantumGate::CNOT(0, 1));
        assert_eq!(circuit.num_gates(), 2);
    }

    #[test]
    fn test_quantum_gate_display() {
        assert_eq!(format!("{}", QuantumGate::H(0)), "H(q0)");
        assert_eq!(format!("{}", QuantumGate::CNOT(0, 1)), "CNOT(q0, q1)");
        assert_eq!(
            format!("{}", QuantumGate::RZ(2, std::f64::consts::FRAC_PI_2)),
            "RZ(q2, 1.5707963267948966)"
        );
    }

    #[test]
    #[allow(deprecated)]
    fn test_circuit_from_condition() {
        let condition = Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        };
        let circuit = QuantumCircuit::from_condition(&condition);
        assert!(circuit.num_gates() > 0);
    }

    #[test]
    fn test_circuit_to_qiskit() {
        let mut circuit = QuantumCircuit::new(2);
        circuit.add_gate(QuantumGate::H(0));
        circuit.add_gate(QuantumGate::X(1));

        let qiskit = circuit.to_qiskit();
        assert!(qiskit.contains("QuantumCircuit(2)"));
        assert!(qiskit.contains("qc.h(0)"));
        assert!(qiskit.contains("qc.x(1)"));
    }

    #[test]
    fn test_qubo_problem() {
        let mut qubo = QuboProblem::new(3);
        qubo.add_coefficient(0, 0, 1.0);
        qubo.add_coefficient(0, 1, -2.0);

        let solution = vec![true, false, true];
        let energy = qubo.evaluate(&solution);
        assert_eq!(energy, 1.0);
    }

    #[test]
    fn test_quantum_annealing_optimizer() {
        let optimizer = QuantumAnnealingOptimizer::new(5, 100);
        assert_eq!(optimizer.num_vars(), 5);
        assert_eq!(optimizer.max_iterations(), 100);

        let problem = optimizer.create_problem();
        assert_eq!(problem.num_vars, 5);
    }

    #[test]
    #[allow(deprecated)]
    fn test_annealing_solve() {
        let optimizer = QuantumAnnealingOptimizer::new(4, 50);
        let mut problem = optimizer.create_problem();

        // Simple problem: minimize sum
        for i in 0..4 {
            problem.add_coefficient(i, i, 1.0);
        }

        let solution = optimizer.solve(&problem);
        // Minimising a sum of positive linear terms: every variable is 0.
        assert_eq!(solution, vec![false; 4]);
    }

    #[test]
    #[allow(deprecated)]
    fn test_statute_to_qubo() {
        let statute = Statute::new(
            "test-statute",
            "Test",
            Effect::new(EffectType::Grant, "Grant"),
        );

        let optimizer = QuantumAnnealingOptimizer::new(3, 10);
        let qubo = optimizer.statute_to_qubo(&statute);
        // No preconditions: nothing to encode.
        assert_eq!(qubo.num_vars, 0);
    }

    #[test]
    #[allow(deprecated)]
    fn test_qaoa_optimizer() {
        let qaoa = QaoaOptimizer::new(3, 2);
        let circuit = qaoa.generate_circuit();
        assert_eq!(circuit.num_qubits(), 3);
        assert!(circuit.num_gates() > 0);
    }

    #[test]
    fn test_hybrid_evaluator() {
        let evaluator = DefaultHybridEvaluator::new();
        let condition = Condition::custom("test".to_string());

        let result = evaluator.evaluate_hybrid(&condition);
        assert_eq!(result.quantum_result, Some(true));
        assert_eq!(result.confidence, 1.0);
    }

    #[test]
    fn test_vqe_entailment_solver() {
        let vqe = VqeEntailmentSolver::new(3, 100);
        let circuit = vqe.variational_circuit();
        assert_eq!(circuit.num_qubits(), 3);
    }

    #[test]
    #[allow(deprecated)]
    fn test_post_quantum_proof() {
        let data = b"legal document";
        let proof = QuantumProof::sign(data, PostQuantumScheme::Dilithium);

        assert_eq!(proof.scheme(), PostQuantumScheme::Dilithium);
        // No trusted key, no verification.
        assert!(!proof.verify(data));
        // The carried key, trusted deliberately, verifies the real signature.
        let carried =
            legalis_crypto::sign::PublicKey::from_bytes(proof.public_key()).expect("public key");
        assert!(proof.verify_with_key(data, &carried).is_ok());
        assert!(proof.verify_with_key(b"tampered", &carried).is_err());
    }

    #[test]
    #[allow(deprecated)]
    fn test_quantum_audit_trail() {
        let mut trail = QuantumAuditTrail::new(PostQuantumScheme::Falcon);
        trail.record("create", b"data1");
        trail.record("update", b"data2");

        assert_eq!(trail.len(), 2);
        assert!(!trail.is_empty());
        // Unsigned entries: the chain is intact, but nothing is authenticated.
        assert!(trail.verify_all());
    }

    #[test]
    fn test_constraint_sat_solver() {
        let mut solver = ConstraintSatSolver::new(4);
        solver.add_constraint(0, 1, 1.0);
        solver.add_constraint(1, 2, -1.0);

        let solution = solver.solve();
        assert_eq!(solution.len(), 4);
    }

    #[test]
    fn test_ising_model() {
        let mut model = IsingModel::new(3);
        model.add_field(0, 1.0);
        model.add_coupling(0, 1, -0.5);

        let dwave = model.to_dwave_format();
        assert!(dwave.contains("h = {"));
        assert!(dwave.contains("J = {"));
    }

    #[test]
    fn test_post_quantum_scheme_display() {
        assert_eq!(format!("{}", PostQuantumScheme::Dilithium), "Dilithium");
        assert_eq!(format!("{}", PostQuantumScheme::Falcon), "Falcon");
        assert_eq!(format!("{}", PostQuantumScheme::SphincsPlus), "SPHINCS+");
        assert_eq!(format!("{}", PostQuantumScheme::Kyber), "Kyber");
    }
}
