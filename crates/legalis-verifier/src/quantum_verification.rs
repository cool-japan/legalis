//! Quantum Verification Module
//!
//! Quantum algorithms for statute verification, **executed on a classical
//! computer**: circuits run on legalis-core's exact state-vector simulator
//! (at most 20 qubits) and annealing is seeded simulated annealing. Every
//! result is compared with the exact classical decision, and nothing here
//! claims a quantum speed-up.
//!
//! # Features
//!
//! - **Grover search** ([`grover`]): a reversible oracle of the statute's
//!   applicability condition, BBHT search with an unknown number of
//!   solutions, and a classical check of every assignment found.
//! - **Post-quantum signatures** ([`pq_proof`]): ML-DSA (Dilithium) and
//!   SLH-DSA (SPHINCS+) signatures over the statute's canonical digest
//!   through legalis-crypto, verified against a trusted key.
//! - **Annealing** ([`qubo`]): the statute's condition as a penalty QUBO,
//!   solved by legalis-core's simulated annealing; the success probability
//!   is the measured share of runs that reach the best energy.
//! - **Hybrid verification and benchmarks** ([`run`]): the classical and
//!   the simulated path timed with an injected [`timing::Stopwatch`].
//!
//! # Example
//!
//! ```
//! use legalis_verifier::quantum_verification::{QuantumVerifier, QuantumConfig};
//! use legalis_core::Statute;
//!
//! let config = QuantumConfig::default();
//! let verifier = QuantumVerifier::new(config);
//!
//! let statutes: Vec<Statute> = vec![]; // Your statutes here
//! let result = verifier.verify_statutes(&statutes);
//! println!("Quantum verification complete: {} qubits used", result.total_qubits_used);
//! ```
//!
//! With the default configuration proofs are enabled, so a run without a
//! signing key ([`run::QuantumRunOptions::signer`] and
//! [`QuantumVerifier::verify_statutes_with`]) does not pass.

pub mod grover;
pub mod pq_proof;
pub mod qubo;
pub mod run;
#[cfg(test)]
mod tests_real;
pub mod timing;

use crate::error::VerifierError;
use legalis_core::Statute;
use legalis_core::numeric::approx_eq;
use legalis_core::quantum::{AnnealConfig, DEFAULT_ANNEAL_SEED, QuboProblem as CoreQubo, anneal};
use legalis_core::sim_rng::SimRng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Quantum gate types
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum QuantumGate {
    /// Hadamard gate (creates superposition)
    Hadamard { target: usize },
    /// Pauli-X gate (NOT gate)
    PauliX { target: usize },
    /// Pauli-Y gate
    PauliY { target: usize },
    /// Pauli-Z gate (phase flip)
    PauliZ { target: usize },
    /// CNOT gate (controlled-NOT)
    CNOT { control: usize, target: usize },
    /// Phase gate
    Phase { target: usize, angle: f64 },
    /// Rotation gate
    Rotation {
        target: usize,
        axis: RotationAxis,
        angle: f64,
    },
    /// Toffoli gate (CCNOT)
    Toffoli {
        control1: usize,
        control2: usize,
        target: usize,
    },
    /// Measurement
    Measure { target: usize, classical_bit: usize },
}

/// Rotation axis for quantum rotation gates
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RotationAxis {
    X,
    Y,
    Z,
}

/// Quantum circuit representation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantumCircuit {
    /// Number of qubits in the circuit
    pub num_qubits: usize,
    /// Number of classical bits for measurement
    pub num_classical_bits: usize,
    /// Sequence of quantum gates
    pub gates: Vec<QuantumGate>,
    /// Circuit metadata
    pub metadata: CircuitMetadata,
}

/// Metadata for quantum circuits
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CircuitMetadata {
    /// Circuit name/identifier
    pub name: String,
    /// Purpose of the circuit
    pub purpose: String,
    /// Expected computational advantage
    pub advantage_type: QuantumAdvantageType,
}

/// Types of quantum computational advantage
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuantumAdvantageType {
    /// Exponential speedup
    Exponential,
    /// Polynomial speedup
    Polynomial,
    /// Constant factor speedup
    ConstantFactor,
    /// No significant advantage
    None,
}

impl QuantumCircuit {
    /// Create a new quantum circuit
    pub fn new(num_qubits: usize, num_classical_bits: usize, name: String) -> Self {
        Self {
            num_qubits,
            num_classical_bits,
            gates: Vec::new(),
            metadata: CircuitMetadata {
                name,
                purpose: String::new(),
                advantage_type: QuantumAdvantageType::None,
            },
        }
    }

    /// Add a gate to the circuit
    pub fn add_gate(&mut self, gate: QuantumGate) {
        self.gates.push(gate);
    }

    /// Calculate circuit depth (critical path length)
    pub fn depth(&self) -> usize {
        if self.gates.is_empty() {
            return 0;
        }

        // Track when each qubit is last used
        let mut qubit_depths = vec![0; self.num_qubits];

        for gate in &self.gates {
            match gate {
                QuantumGate::Hadamard { target }
                | QuantumGate::PauliX { target }
                | QuantumGate::PauliY { target }
                | QuantumGate::PauliZ { target }
                | QuantumGate::Phase { target, .. }
                | QuantumGate::Rotation { target, .. }
                | QuantumGate::Measure { target, .. } => {
                    qubit_depths[*target] += 1;
                }
                QuantumGate::CNOT { control, target } => {
                    let max_depth = qubit_depths[*control].max(qubit_depths[*target]);
                    qubit_depths[*control] = max_depth + 1;
                    qubit_depths[*target] = max_depth + 1;
                }
                QuantumGate::Toffoli {
                    control1,
                    control2,
                    target,
                } => {
                    let max_depth = qubit_depths[*control1]
                        .max(qubit_depths[*control2])
                        .max(qubit_depths[*target]);
                    qubit_depths[*control1] = max_depth + 1;
                    qubit_depths[*control2] = max_depth + 1;
                    qubit_depths[*target] = max_depth + 1;
                }
            }
        }

        *qubit_depths.iter().max().unwrap_or(&0)
    }

    /// Count gates by type
    pub fn gate_counts(&self) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        for gate in &self.gates {
            let gate_type = match gate {
                QuantumGate::Hadamard { .. } => "Hadamard",
                QuantumGate::PauliX { .. } => "PauliX",
                QuantumGate::PauliY { .. } => "PauliY",
                QuantumGate::PauliZ { .. } => "PauliZ",
                QuantumGate::CNOT { .. } => "CNOT",
                QuantumGate::Phase { .. } => "Phase",
                QuantumGate::Rotation { .. } => "Rotation",
                QuantumGate::Toffoli { .. } => "Toffoli",
                QuantumGate::Measure { .. } => "Measure",
            };
            *counts.entry(gate_type.to_string()).or_insert(0) += 1;
        }
        counts
    }
}

/// Quantum-resistant cryptographic algorithm types
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PostQuantumAlgorithm {
    /// Lattice-based cryptography (CRYSTALS-Kyber)
    Kyber,
    /// Lattice-based signatures (CRYSTALS-Dilithium)
    Dilithium,
    /// Hash-based signatures (SPHINCS+)
    SPHINCS,
    /// Code-based cryptography (Classic McEliece)
    McEliece,
    /// Multivariate cryptography (Rainbow)
    Rainbow,
    /// Isogeny-based cryptography (SIKE)
    SIKE,
}

/// Post-quantum cryptographic proof
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantumResistantProof {
    /// Algorithm used
    pub algorithm: PostQuantumAlgorithm,
    /// The signature bytes (legalis-crypto encoding); empty when unsigned
    pub proof_data: Vec<u8>,
    /// The signer's public key bytes (legalis-crypto encoding); empty when unsigned
    pub public_key: Vec<u8>,
    /// Post-quantum security level in bits (NIST category of the key)
    pub security_level: usize,
    /// Proof metadata
    pub metadata: ProofMetadata,
}

/// Metadata for quantum-resistant proofs
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProofMetadata {
    /// Statute ID this proof is for
    pub statute_id: String,
    /// Timestamp of proof generation
    pub timestamp: u64,
    /// Additional properties
    pub properties: Vec<String>,
}

impl QuantumResistantProof {
    /// An **unsigned** proof record: no signature and no key, which never
    /// verifies. 0.1.6 filled both with zero bytes. Signing needs a key and
    /// the statute itself: use [`QuantumResistantProof::try_sign`].
    #[deprecated(
        since = "0.1.7",
        note = "makes no signature; use QuantumResistantProof::try_sign and verify_with_key"
    )]
    pub fn new(algorithm: PostQuantumAlgorithm, statute_id: String, security_level: usize) -> Self {
        Self {
            algorithm,
            proof_data: Vec::new(),
            public_key: Vec::new(),
            security_level,
            metadata: ProofMetadata {
                statute_id,
                timestamp: 0,
                properties: vec!["unsigned".to_string()],
            },
        }
    }

    /// Always `false`: a proof can only be checked against the statute and
    /// a trusted key ([`QuantumResistantProof::verify_with_key`]). 0.1.6
    /// accepted any non-empty bytes.
    #[deprecated(
        since = "0.1.7",
        note = "cannot check anything without the statute and a trusted key; use verify_with_key"
    )]
    pub fn verify(&self) -> bool {
        false
    }

    /// Estimate classical attack complexity
    pub fn classical_attack_complexity(&self) -> f64 {
        2_f64.powi(self.security_level as i32)
    }

    /// Estimate quantum attack complexity (using Grover's algorithm)
    pub fn quantum_attack_complexity(&self) -> f64 {
        2_f64.powi((self.security_level / 2) as i32)
    }
}

/// Quantum annealing problem representation (QUBO format)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QUBOProblem {
    /// Number of binary variables
    pub num_variables: usize,
    /// Quadratic coefficients (i, j) -> coefficient
    pub coefficients: HashMap<(usize, usize), f64>,
    /// Problem metadata
    pub metadata: QUBOMetadata,
}

/// Metadata for QUBO problems
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QUBOMetadata {
    /// Problem name
    pub name: String,
    /// Original problem type (SAT, Max-Cut, etc.)
    pub problem_type: String,
    /// Statute ID this problem corresponds to
    pub statute_id: Option<String>,
}

impl QUBOProblem {
    /// Create a new QUBO problem
    pub fn new(num_variables: usize, name: String) -> Self {
        Self {
            num_variables,
            coefficients: HashMap::new(),
            metadata: QUBOMetadata {
                name,
                problem_type: "QUBO".to_string(),
                statute_id: None,
            },
        }
    }

    /// Add a coefficient
    pub fn add_coefficient(&mut self, i: usize, j: usize, value: f64) {
        self.coefficients.insert((i.min(j), i.max(j)), value);
    }

    /// Evaluate the objective function for a given assignment
    pub fn evaluate(&self, assignment: &[bool]) -> f64 {
        let mut energy = 0.0;
        for ((i, j), &coeff) in &self.coefficients {
            let xi = if assignment[*i] { 1.0 } else { 0.0 };
            let xj = if assignment[*j] { 1.0 } else { 0.0 };
            energy += coeff * xi * xj;
        }
        energy
    }
}

/// Quantum annealing result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnealingResult {
    /// Best solution found
    pub solution: Vec<bool>,
    /// Energy of the solution
    pub energy: f64,
    /// Number of annealing steps
    pub num_steps: usize,
    /// Share of the annealing runs that reached the best energy found
    pub success_probability: f64,
    /// Metadata
    pub metadata: AnnealingMetadata,
}

/// Metadata for annealing results
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnealingMetadata {
    /// Annealing schedule used
    pub schedule: String,
    /// Temperature parameters
    pub initial_temperature: f64,
    pub final_temperature: f64,
}

/// Quantum annealer for SAT solving: seeded simulated annealing
/// (legalis-core's [`anneal`]) repeated `num_repetitions` times.
#[derive(Debug, Clone)]
pub struct QuantumAnnealer {
    /// Configuration
    config: AnnealingConfig,
    seed: u64,
}

/// Configuration for quantum annealing
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnealingConfig {
    /// Number of annealing steps
    pub num_steps: usize,
    /// Initial temperature
    pub initial_temperature: f64,
    /// Final temperature
    pub final_temperature: f64,
    /// Number of repetitions
    pub num_repetitions: usize,
}

impl Default for AnnealingConfig {
    fn default() -> Self {
        Self {
            num_steps: 1000,
            initial_temperature: 10.0,
            final_temperature: 0.01,
            num_repetitions: 10,
        }
    }
}

impl QuantumAnnealer {
    /// Create a new quantum annealer (seeded with legalis-core's
    /// [`DEFAULT_ANNEAL_SEED`]).
    pub fn new(config: AnnealingConfig) -> Self {
        Self {
            config,
            seed: DEFAULT_ANNEAL_SEED,
        }
    }

    /// The same annealer with another seed.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Solve a QUBO problem by simulated annealing.
    ///
    /// The result of [`QuantumAnnealer::try_solve`]; on an error (invalid
    /// problem or configuration) the solution is empty, the energy infinite
    /// and the success probability 0.
    #[deprecated(
        since = "0.1.7",
        note = "hides invalid problems and configurations; use QuantumAnnealer::try_solve"
    )]
    pub fn solve(&self, problem: &QUBOProblem) -> AnnealingResult {
        self.try_solve(problem).unwrap_or(AnnealingResult {
            solution: Vec::new(),
            energy: f64::INFINITY,
            num_steps: 0,
            success_probability: 0.0,
            metadata: AnnealingMetadata {
                schedule: "not run".to_string(),
                initial_temperature: self.config.initial_temperature,
                final_temperature: self.config.final_temperature,
            },
        })
    }

    /// [`QuantumAnnealer::try_solve_with`] with a generator seeded from the
    /// annealer's seed.
    ///
    /// # Errors
    ///
    /// As for [`QuantumAnnealer::try_solve_with`].
    pub fn try_solve(&self, problem: &QUBOProblem) -> Result<AnnealingResult, VerifierError> {
        self.try_solve_with(problem, &mut SimRng::seed_from_u64(self.seed))
    }

    /// Solves `problem` with `num_repetitions` independent annealing runs
    /// (one restart each, on generators forked from `rng`), each of
    /// `⌈num_steps / n⌉` sweeps of `n` proposed flips with a geometric
    /// schedule from `initial_temperature` to `final_temperature`, followed
    /// by a zero-temperature descent (legalis-core's [`anneal`]).
    ///
    /// * `solution` / `energy`: the best run (the first among equals);
    /// * `num_steps`: the flips proposed per run (`sweeps · n`);
    /// * `success_probability`: the share of runs that reached the best
    ///   energy found (an empirical hit rate; it is a probability of
    ///   reaching the ground state only when the best is the ground state).
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for zero repetitions or steps,
    /// invalid temperatures (`0 < final <= initial`, finite), coefficients
    /// naming a variable outside the problem or not finite.
    pub fn try_solve_with(
        &self,
        problem: &QUBOProblem,
        rng: &mut SimRng,
    ) -> Result<AnnealingResult, VerifierError> {
        let n = problem.num_variables;
        let repetitions = self.config.num_repetitions;
        if repetitions == 0 || self.config.num_steps == 0 {
            return Err(VerifierError::invalid_input(
                "num_repetitions and num_steps must be at least 1",
            ));
        }
        let metadata = AnnealingMetadata {
            schedule: "geometric".to_string(),
            initial_temperature: self.config.initial_temperature,
            final_temperature: self.config.final_temperature,
        };
        let mut core = CoreQubo::new(n);
        for ((i, j), v) in &problem.coefficients {
            core.add_coefficient(*i, *j, *v);
        }
        let sweeps = if n == 0 {
            1
        } else {
            self.config.num_steps.div_ceil(n)
        };
        let anneal_config = AnnealConfig {
            sweeps,
            restarts: 1,
            initial_temperature: Some(self.config.initial_temperature),
            final_temperature: Some(self.config.final_temperature),
        };
        let mut runs = Vec::with_capacity(repetitions);
        for _ in 0..repetitions {
            let mut fork = rng.fork();
            let run = anneal(&core, &anneal_config, &mut fork)
                .map_err(|e| VerifierError::invalid_input(e.to_string()))?;
            runs.push(run);
        }
        let mut best = 0;
        for (i, run) in runs.iter().enumerate() {
            if run.energy < runs[best].energy {
                best = i;
            }
        }
        let best_energy = runs[best].energy;
        let hits = runs
            .iter()
            .filter(|r| approx_eq(r.energy, best_energy))
            .count();
        Ok(AnnealingResult {
            solution: runs[best].solution.clone(),
            energy: best_energy,
            num_steps: sweeps * n,
            success_probability: hits as f64 / repetitions as f64,
            metadata,
        })
    }
}

/// Hybrid verification strategy, as requested by the caller. It is
/// recorded in [`HybridVerificationResult::strategy`]; the hybrid run always
/// executes and compares both the classical and the simulated path, whatever
/// the strategy (see [`run`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HybridStrategy {
    /// Use quantum for hard subproblems, classical for easy ones
    Adaptive,
    /// Quantum preprocessing, classical solving
    QuantumPreprocessing,
    /// Classical preprocessing, quantum solving
    ClassicalPreprocessing,
    /// Run both and compare results
    Redundant,
}

/// Hybrid verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HybridVerificationResult {
    /// Classical verification result
    pub classical_result: ClassicalResult,
    /// Quantum verification result
    pub quantum_result: QuantumResult,
    /// Strategy used
    pub strategy: HybridStrategy,
    /// Performance comparison
    pub performance: PerformanceComparison,
}

/// Classical path of a hybrid comparison: the exact decision whether the
/// statute can apply
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassicalResult {
    /// Whether the decision found a case in which the statute applies
    pub passed: bool,
    /// Measured time in whole milliseconds
    pub time_ms: u64,
    /// Size of the decided condition (number of condition nodes)
    pub num_operations: usize,
}

/// Simulated quantum path of a hybrid comparison: the Grover search
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantumResult {
    /// Whether the search found a (classically checked) applicable case
    pub passed: bool,
    /// Measured time of the simulation in whole milliseconds
    pub time_ms: u64,
    /// Number of qubits used
    pub num_qubits: usize,
    /// Circuit depth
    pub circuit_depth: usize,
}

/// Performance comparison between classical and quantum
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceComparison {
    /// Measured classical time divided by measured simulation time (1 for
    /// two zero durations, infinite for a zero simulation time only)
    pub speedup_factor: f64,
    /// Qubits of the search circuit per condition node (0 for no nodes)
    pub resource_efficiency: f64,
    /// Whether both paths reached the same verdict
    pub accuracy_match: bool,
    /// Recommendation
    pub recommendation: String,
}

/// Quantum supremacy benchmark
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantumSupremacyBenchmark {
    /// Problem size
    pub problem_size: usize,
    /// Mean measured time of the classical decisions, in whole milliseconds
    pub classical_time_estimate_ms: u64,
    /// Mean measured time of the simulated Grover searches (on this
    /// classical computer), in whole milliseconds
    pub quantum_time_ms: u64,
    /// Advantage achieved: always `None` for simulated runs
    pub advantage_type: QuantumAdvantageType,
    /// Share of repetitions in which the same path was faster as on average
    pub confidence: f64,
}

impl QuantumSupremacyBenchmark {
    /// A benchmark of `problem_size` with **nothing measured**: zero times,
    /// no advantage, confidence 0. 0.1.6 filled in the formulas `2^(n/2)`
    /// and `n^3` and a fixed confidence of 0.95. Measure with
    /// [`QuantumSupremacyBenchmark::measure`].
    #[deprecated(
        since = "0.1.7",
        note = "measures nothing; use QuantumSupremacyBenchmark::measure"
    )]
    pub fn new(problem_size: usize) -> Self {
        Self {
            problem_size,
            classical_time_estimate_ms: 0,
            quantum_time_ms: 0,
            advantage_type: QuantumAdvantageType::None,
            confidence: 0.0,
        }
    }

    /// Calculate speedup factor (`classical / quantum` of the millisecond
    /// fields; NaN or infinite when they are zero - the precise ratio is
    /// [`run::MeasuredBenchmark::speedup`]).
    pub fn speedup_factor(&self) -> f64 {
        self.classical_time_estimate_ms as f64 / self.quantum_time_ms as f64
    }
}

/// Main quantum verifier configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantumConfig {
    /// Enable quantum circuit verification
    pub enable_circuit_verification: bool,
    /// Enable quantum-resistant proofs
    pub enable_quantum_resistant_proofs: bool,
    /// Enable quantum annealing
    pub enable_quantum_annealing: bool,
    /// Enable hybrid verification
    pub enable_hybrid_verification: bool,
    /// Post-quantum algorithm to use
    pub pq_algorithm: PostQuantumAlgorithm,
    /// Annealing configuration
    pub annealing_config: AnnealingConfig,
    /// Hybrid strategy
    pub hybrid_strategy: HybridStrategy,
}

impl Default for QuantumConfig {
    fn default() -> Self {
        Self {
            enable_circuit_verification: true,
            enable_quantum_resistant_proofs: true,
            enable_quantum_annealing: false,
            enable_hybrid_verification: false,
            pq_algorithm: PostQuantumAlgorithm::Dilithium,
            annealing_config: AnnealingConfig::default(),
            hybrid_strategy: HybridStrategy::Adaptive,
        }
    }
}

/// Main quantum verifier
#[derive(Debug, Clone)]
pub struct QuantumVerifier {
    config: QuantumConfig,
}

/// Quantum verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantumVerificationResult {
    /// Whether verification passed
    pub passed: bool,
    /// Total qubits used
    pub total_qubits_used: usize,
    /// Quantum circuits generated
    pub circuits: Vec<QuantumCircuit>,
    /// Quantum-resistant proofs
    pub proofs: Vec<QuantumResistantProof>,
    /// Annealing results
    pub annealing_results: Vec<AnnealingResult>,
    /// Hybrid results
    pub hybrid_results: Vec<HybridVerificationResult>,
    /// Benchmarks
    pub benchmarks: Vec<QuantumSupremacyBenchmark>,
    /// Recommendations
    pub recommendations: Vec<String>,
}

impl QuantumVerifier {
    /// Create a new quantum verifier
    pub fn new(config: QuantumConfig) -> Self {
        Self { config }
    }

    /// Verify statutes using quantum methods: [`QuantumVerifier::verify_statutes_with`]
    /// with the system clock, a monotonic stopwatch, the default seed and
    /// **no signing key** (so enabled proofs are reported as not checked
    /// and the result does not pass).
    pub fn verify_statutes(&self, statutes: &[Statute]) -> QuantumVerificationResult {
        run::legacy_run(&self.config, statutes).result
    }

    /// Runs every enabled path for every statute and compares it with the
    /// exact classical decision (see [`run`]). `passed` is true only when
    /// every enabled check ran and agreed for every statute.
    pub fn verify_statutes_with(
        &self,
        statutes: &[Statute],
        options: &run::QuantumRunOptions<'_>,
    ) -> run::QuantumVerificationReport {
        run::run(&self.config, statutes, options)
    }

    /// Times the classical decision and the simulated Grover search for
    /// `statute` and compares them (see [`run`]). The configured
    /// `hybrid_strategy` is recorded in the result; both paths always run.
    pub fn hybrid_verify_with(
        &self,
        statute: &Statute,
        options: &run::QuantumRunOptions<'_>,
        rng: &mut SimRng,
    ) -> (HybridVerificationResult, run::HybridMeasurement) {
        let measurement = run::measure_hybrid(
            statute,
            &options.search_config(),
            options.stopwatch_ref(),
            rng,
        );
        (
            run::hybrid_result(statute, &self.config, &measurement),
            measurement,
        )
    }

    /// Generate a comprehensive quantum verification report
    pub fn generate_report(&self, result: &QuantumVerificationResult) -> String {
        let mut report = String::new();
        report.push_str("# Quantum Verification Report\n\n");

        report.push_str(&format!(
            "**Status**: {}\n\n",
            if result.passed {
                "✓ Passed"
            } else {
                "✗ Failed"
            }
        ));

        report.push_str(&format!(
            "**Total Qubits Used**: {}\n\n",
            result.total_qubits_used
        ));

        if !result.circuits.is_empty() {
            report.push_str(&format!(
                "## Quantum Circuits ({})\n\n",
                result.circuits.len()
            ));
            for circuit in &result.circuits {
                report.push_str(&format!(
                    "- **{}**: {} qubits, depth {}, {} gates\n",
                    circuit.metadata.name,
                    circuit.num_qubits,
                    circuit.depth(),
                    circuit.gates.len()
                ));
            }
            report.push('\n');
        }

        if !result.proofs.is_empty() {
            report.push_str(&format!(
                "## Quantum-Resistant Proofs ({})\n\n",
                result.proofs.len()
            ));
            for proof in &result.proofs {
                report.push_str(&format!(
                    "- Algorithm: {:?}, Security: {} bits\n",
                    proof.algorithm, proof.security_level
                ));
            }
            report.push('\n');
        }

        if !result.benchmarks.is_empty() {
            report.push_str("## Benchmarks (state-vector simulation)\n\n");
            for benchmark in &result.benchmarks {
                report.push_str(&format!(
                    "- Statutes: {}, classical mean: {} ms, simulated mean: {} ms, consistency of the ordering: {:.2}\n",
                    benchmark.problem_size,
                    benchmark.classical_time_estimate_ms,
                    benchmark.quantum_time_ms,
                    benchmark.confidence
                ));
            }
            report.push('\n');
        }

        if !result.recommendations.is_empty() {
            report.push_str("## Recommendations\n\n");
            for rec in &result.recommendations {
                report.push_str(&format!("- {}\n", rec));
            }
        }

        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, TemporalValidity};

    // Helper function to create a test statute
    fn create_test_statute(id: &str, title: &str, preconditions: Vec<Condition>) -> Statute {
        Statute {
            id: id.to_string(),
            title: title.to_string(),
            preconditions,
            effect: Effect::new(EffectType::Grant, "Grant permission"),
            discretion_logic: None,
            temporal_validity: TemporalValidity::default(),
            version: 1,
            jurisdiction: None,
            derives_from: vec![],
            applies_to: vec![],
            exceptions: vec![],
        }
    }

    #[test]
    fn test_quantum_circuit_creation() {
        let circuit = QuantumCircuit::new(3, 3, "test_circuit".to_string());
        assert_eq!(circuit.num_qubits, 3);
        assert_eq!(circuit.num_classical_bits, 3);
        assert_eq!(circuit.gates.len(), 0);
    }

    #[test]
    fn test_quantum_circuit_depth() {
        let mut circuit = QuantumCircuit::new(3, 3, "test".to_string());
        circuit.add_gate(QuantumGate::Hadamard { target: 0 });
        circuit.add_gate(QuantumGate::Hadamard { target: 1 });
        circuit.add_gate(QuantumGate::CNOT {
            control: 0,
            target: 1,
        });
        circuit.add_gate(QuantumGate::Hadamard { target: 2 });

        assert!(circuit.depth() > 0);
    }

    #[test]
    fn test_quantum_circuit_gate_counts() {
        let mut circuit = QuantumCircuit::new(2, 2, "test".to_string());
        circuit.add_gate(QuantumGate::Hadamard { target: 0 });
        circuit.add_gate(QuantumGate::Hadamard { target: 1 });
        circuit.add_gate(QuantumGate::CNOT {
            control: 0,
            target: 1,
        });

        let counts = circuit.gate_counts();
        assert_eq!(counts.get("Hadamard"), Some(&2));
        assert_eq!(counts.get("CNOT"), Some(&1));
    }

    // 0.1.6 asserted that `new` filled in key and proof bytes and that
    // `verify` accepted them; both were placeholders.
    #[test]
    #[allow(deprecated)]
    fn test_quantum_resistant_proof_creation_is_unsigned() {
        let proof =
            QuantumResistantProof::new(PostQuantumAlgorithm::Kyber, "statute_1".to_string(), 128);

        assert_eq!(proof.algorithm, PostQuantumAlgorithm::Kyber);
        assert_eq!(proof.security_level, 128);
        assert!(proof.proof_data.is_empty());
        assert!(proof.public_key.is_empty());
        assert!(!proof.verify());
    }

    #[test]
    #[allow(deprecated)]
    fn test_quantum_attack_complexity() {
        let proof =
            QuantumResistantProof::new(PostQuantumAlgorithm::Kyber, "statute_3".to_string(), 128);

        let classical_complexity = proof.classical_attack_complexity();
        let quantum_complexity = proof.quantum_attack_complexity();

        // Quantum attacks should be faster than classical (square root speedup)
        assert!(quantum_complexity < classical_complexity);
    }

    #[test]
    fn test_qubo_problem_creation() {
        let mut problem = QUBOProblem::new(3, "test_qubo".to_string());
        problem.add_coefficient(0, 0, -1.0);
        problem.add_coefficient(0, 1, 0.5);
        problem.add_coefficient(1, 2, 0.5);

        assert_eq!(problem.num_variables, 3);
        assert_eq!(problem.coefficients.len(), 3);
    }

    #[test]
    fn test_qubo_evaluation() {
        let mut problem = QUBOProblem::new(2, "test".to_string());
        problem.add_coefficient(0, 0, -1.0);
        problem.add_coefficient(1, 1, -1.0);
        problem.add_coefficient(0, 1, 2.0);

        let assignment = vec![true, true];
        let energy = problem.evaluate(&assignment);

        // Energy = -1*1*1 + -1*1*1 + 2*1*1 = -1 - 1 + 2 = 0
        assert_eq!(energy, 0.0);
    }

    #[test]
    fn test_quantum_annealing() {
        let mut problem = QUBOProblem::new(3, "test".to_string());
        problem.add_coefficient(0, 0, -1.0);
        problem.add_coefficient(1, 1, -1.0);
        problem.add_coefficient(2, 2, -1.0);

        let config = AnnealingConfig {
            num_steps: 100,
            initial_temperature: 10.0,
            final_temperature: 0.01,
            num_repetitions: 3,
        };

        let annealer = QuantumAnnealer::new(config);
        let result = annealer.try_solve(&problem).unwrap();

        assert_eq!(result.solution, vec![true, true, true]);
        assert_eq!(result.energy, -3.0);
        assert!(result.num_steps > 0);
        assert_eq!(result.success_probability, 1.0);
    }

    // 0.1.6 filled the benchmark with formulas; nothing is measured now.
    #[test]
    #[allow(deprecated)]
    fn test_quantum_supremacy_benchmark_measures_nothing() {
        let benchmark = QuantumSupremacyBenchmark::new(20);

        assert_eq!(benchmark.problem_size, 20);
        assert_eq!(benchmark.quantum_time_ms, 0);
        assert_eq!(benchmark.confidence, 0.0);
        assert_eq!(benchmark.advantage_type, QuantumAdvantageType::None);
    }

    #[test]
    fn test_quantum_verifier_basic() {
        let config = QuantumConfig::default();
        let verifier = QuantumVerifier::new(config);

        let statute = create_test_statute(
            "test_statute",
            "Test Statute",
            vec![Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            }],
        );

        // Proofs are enabled by default and no signing key was given.
        let result = verifier.verify_statutes(&[statute]);
        assert!(!result.passed);
        assert!(result.total_qubits_used > 0);
    }

    #[test]
    fn test_quantum_verifier_with_circuits() {
        let config = QuantumConfig {
            enable_circuit_verification: true,
            enable_quantum_resistant_proofs: false,
            enable_quantum_annealing: false,
            enable_hybrid_verification: false,
            ..Default::default()
        };

        let verifier = QuantumVerifier::new(config);

        let statute = create_test_statute(
            "circuit_test",
            "Circuit Test",
            vec![
                Condition::Age {
                    operator: ComparisonOp::GreaterOrEqual,
                    value: 18,
                },
                Condition::Income {
                    operator: ComparisonOp::GreaterOrEqual,
                    value: 30000,
                },
            ],
        );

        let result = verifier.verify_statutes(&[statute]);
        assert!(!result.circuits.is_empty());
        assert_eq!(result.circuits.len(), 1);
    }

    #[test]
    fn test_quantum_verifier_with_proofs() {
        let config = QuantumConfig {
            enable_circuit_verification: false,
            enable_quantum_resistant_proofs: true,
            pq_algorithm: PostQuantumAlgorithm::Dilithium,
            ..Default::default()
        };

        let verifier = QuantumVerifier::new(config);

        let statute = create_test_statute("proof_test", "Proof Test", vec![]);
        let key = legalis_crypto::sign::SigningKey::generate_with(
            legalis_crypto::sign::SignatureAlgorithm::Ed25519MlDsa65,
            &mut legalis_crypto::rand::DeterministicRng::from_seed([8; 32]),
        )
        .unwrap();
        let clock = legalis_core::clock::FixedClock::from_unix_seconds(1_780_272_000).unwrap();
        let stopwatch = timing::MonotonicStopwatch::new();
        let options = run::QuantumRunOptions::new(&clock, &stopwatch).signer(&key);

        let result = verifier
            .verify_statutes_with(std::slice::from_ref(&statute), &options)
            .result;
        assert!(result.passed);
        assert_eq!(result.proofs[0].algorithm, PostQuantumAlgorithm::Dilithium);
        assert!(
            result.proofs[0]
                .verify_with_key(&statute, key.public_key())
                .is_ok()
        );
    }

    #[test]
    fn test_quantum_verifier_report() {
        let config = QuantumConfig {
            enable_quantum_resistant_proofs: false,
            ..QuantumConfig::default()
        };
        let verifier = QuantumVerifier::new(config);

        let statute = create_test_statute("report_test", "Report Test", vec![]);

        let result = verifier.verify_statutes(&[statute]);
        let report = verifier.generate_report(&result);

        assert!(report.contains("Quantum Verification Report"));
        assert!(report.contains("Passed"));
    }

    #[test]
    fn test_hybrid_verification() {
        let config = QuantumConfig {
            enable_hybrid_verification: true,
            enable_quantum_resistant_proofs: false,
            hybrid_strategy: HybridStrategy::Adaptive,
            ..Default::default()
        };

        let verifier = QuantumVerifier::new(config);

        let statute = create_test_statute(
            "hybrid_test",
            "Hybrid Test",
            vec![Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 21,
            }],
        );

        let result = verifier.verify_statutes(&[statute]);
        assert!(!result.hybrid_results.is_empty());
        assert!(result.hybrid_results[0].performance.accuracy_match);
        assert!(result.passed);
    }

    #[test]
    fn test_rotation_axis_serialization() {
        let axis = RotationAxis::X;
        let serialized = serde_json::to_string(&axis).unwrap();
        let deserialized: RotationAxis = serde_json::from_str(&serialized).unwrap();
        assert_eq!(axis, deserialized);
    }

    #[test]
    fn test_quantum_advantage_types() {
        assert_ne!(
            QuantumAdvantageType::Exponential,
            QuantumAdvantageType::None
        );
        assert_ne!(
            QuantumAdvantageType::Polynomial,
            QuantumAdvantageType::ConstantFactor
        );
    }

    // 0.1.6 "verified" all six algorithms, including the broken Rainbow
    // and SIKE and the key-encapsulation schemes; see
    // tests_real::non_signature_schemes_are_refused for the real behaviour.
    #[test]
    #[allow(deprecated)]
    fn test_post_quantum_algorithms_never_verify_unsigned() {
        let algorithms = vec![
            PostQuantumAlgorithm::Kyber,
            PostQuantumAlgorithm::Dilithium,
            PostQuantumAlgorithm::SPHINCS,
            PostQuantumAlgorithm::McEliece,
            PostQuantumAlgorithm::Rainbow,
            PostQuantumAlgorithm::SIKE,
        ];

        for algo in algorithms {
            let proof = QuantumResistantProof::new(algo, "test".to_string(), 128);
            assert_eq!(proof.algorithm, algo);
            assert!(!proof.verify());
        }
    }
}
