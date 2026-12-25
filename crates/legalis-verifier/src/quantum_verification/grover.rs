//! Grover search for an applicable case of a statute, executed on the exact
//! state-vector simulator of legalis-core.
//!
//! # The circuit
//!
//! The statute's applicability condition (every precondition, and the
//! negation of every exception) is compiled into a reversible oracle by
//! [`CompiledOracle`]: one qubit per atom (a maximal sub-condition that is
//! not `And`, `Or`, `Not` or `Probabilistic`), clean ancillas and an output
//! qubit. With the output qubit prepared in `|−⟩` the oracle flips the phase
//! of every atom assignment that satisfies the Boolean skeleton. One Grover
//! iteration is that oracle followed by the diffusion operator `H X (MCZ) X
//! H` on the atom qubits (Grover, "A fast quantum mechanical algorithm for
//! database search", STOC 1996; Nielsen and Chuang, "Quantum Computation and
//! Quantum Information", §6.1). The multi-controlled Z is a Toffoli ladder
//! through ancillas (borrowed from the oracle's, which are clean between
//! oracle calls) around a controlled Z (Barenco et al., Phys. Rev. A 52
//! (1995) 3457, lemma 7.2).
//!
//! # The search
//!
//! The number of satisfying assignments is unknown, so the iteration count
//! follows Boyer, Brassard, Høyer and Tapp ("Tight bounds on quantum
//! searching", Fortschr. Phys. 46 (1998) 493, §4): pick `j` uniformly below
//! `m`, run `j` iterations, measure the atom qubits; on failure set `m ←
//! min(λm, √N)` with `λ = 6/5`. A measured assignment is checked classically
//! by running the oracle on it. Oracle calls are counted as a quantum device
//! would spend them; the search gives up after
//! `⌈budget_factor · √N⌉` calls (or `4 · budget + 64` measurements, which
//! bounds trials of zero iterations), so [`SearchVerdict::NoneFound`] is
//! evidence with a small error probability, not a proof.
//!
//! # Atoms are not facts
//!
//! The oracle treats atoms as independent bits, so `age ≥ 21 ∧ age < 18`
//! has a satisfying assignment. Every assignment the search finds is
//! therefore checked against the meaning of the atoms with the exact
//! classical decider ([`crate::checks::logic::can_apply`] on the statute
//! extended by the assignment's literals). An assignment that no context
//! can realise is excluded by conjoining its negation to the condition, and
//! the search starts again (at most `max_refinements` times); this is the
//! lazy approach of DPLL(T) solvers (Nieuwenhuis, Oliveras and Tinelli, J.
//! ACM 53 (2006) 937) with Grover search as the propositional engine.
//!
//! Simulation note: the simulator computes the state after `j` iterations
//! once and samples measurements from its exact probabilities, which gives
//! the same outcome distribution as re-running the circuit for each trial.

use super::{QuantumAdvantageType, QuantumCircuit, QuantumGate};
use crate::checks::logic::{Decision, can_apply};
use crate::error::VerifierError;
use legalis_core::quantum::{
    CompiledOracle, MAX_SIMULATED_QUBITS, QuantumError, QuantumGate as CoreGate, StateVector,
};
use legalis_core::sim_rng::SimRng;
use legalis_core::{Condition, Statute};

/// The default qubit limit of a search (the simulator allows at most
/// [`MAX_SIMULATED_QUBITS`]).
pub const DEFAULT_MAX_SEARCH_QUBITS: usize = 16;

/// The default number of refinements (excluded spurious assignments).
pub const DEFAULT_MAX_REFINEMENTS: usize = 16;

/// The default factor of the oracle-call budget `⌈factor · √N⌉`.
pub const DEFAULT_BUDGET_FACTOR: f64 = 9.0;

/// The growth factor `λ` of the iteration bound (BBHT: any `1 < λ < 4/3`).
pub const BBHT_LAMBDA: f64 = 1.2;

/// A literal of an assignment: an atom and its value.
pub type Literal = (Condition, bool);

/// What a search established.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SearchVerdict {
    /// A case in which the statute applies: these atom values satisfy the
    /// condition and the classical decider found a context realising them.
    Witness {
        /// The atom values.
        literals: Vec<Literal>,
    },
    /// No realisable satisfying assignment was found within the budget.
    NoneFound,
    /// A found assignment could not be checked (the classical decider is
    /// undecided for its atoms), or the refinement limit was reached.
    Undecided {
        /// Why.
        reason: String,
    },
}

impl SearchVerdict {
    /// Whether this is a witness.
    #[must_use]
    pub fn is_witness(&self) -> bool {
        matches!(self, Self::Witness { .. })
    }
}

/// The outcome of one search.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct GroverRun {
    /// What the search established.
    pub verdict: SearchVerdict,
    /// Oracle calls a quantum device would have made (sum of the Grover
    /// iterations of all trials).
    pub oracle_calls: u64,
    /// Measurements (trials).
    pub measurements: u64,
    /// Spurious assignments excluded.
    pub refinements: usize,
    /// Qubits of the last circuit.
    pub qubits: usize,
    /// The circuit of the last trial (preparation, its iterations and the
    /// measurement of the atom qubits).
    pub circuit: QuantumCircuit,
}

/// Configuration of a Grover search.
#[derive(Debug, Clone, PartialEq)]
pub struct GroverSearch {
    max_qubits: usize,
    max_refinements: usize,
    budget_factor: f64,
}

impl Default for GroverSearch {
    fn default() -> Self {
        Self::new()
    }
}

/// A compiled condition laid out for Grover iterations.
struct Layout {
    atoms: Vec<Condition>,
    oracle: CompiledOracle,
    /// The oracle's gates in this crate's gate type.
    oracle_gates: Vec<QuantumGate>,
    /// Ancillas of the multi-controlled Z (`atoms - 2` of them).
    diffusion_ancillas: Vec<usize>,
    total_qubits: usize,
}

fn quantum_error(err: QuantumError) -> VerifierError {
    match err {
        QuantumError::TooManyQubits { .. } | QuantumError::SearchSpaceTooLarge { .. } => {
            VerifierError::unsupported(err.to_string())
        }
        other => VerifierError::invalid_input(other.to_string()),
    }
}

impl Layout {
    fn new(condition: &Condition, max_qubits: usize) -> Result<Self, VerifierError> {
        let oracle = CompiledOracle::compile(condition).map_err(quantum_error)?;
        let n = oracle.atoms().len();
        let mut oracle_gates = Vec::with_capacity(oracle.circuit().num_gates());
        for gate in oracle.circuit().gates() {
            oracle_gates.push(match gate {
                CoreGate::X(q) => QuantumGate::PauliX { target: *q },
                CoreGate::CNOT(c, t) => QuantumGate::CNOT {
                    control: *c,
                    target: *t,
                },
                CoreGate::Toffoli(a, b, t) => QuantumGate::Toffoli {
                    control1: *a,
                    control2: *b,
                    target: *t,
                },
                other => {
                    return Err(VerifierError::invalid_input(format!(
                        "unexpected oracle gate {other}"
                    )));
                }
            });
        }
        let needed = n.saturating_sub(2);
        let mut diffusion_ancillas: Vec<usize> = (n..n + oracle.ancillas().min(needed)).collect();
        let mut next = oracle.num_qubits();
        while diffusion_ancillas.len() < needed {
            diffusion_ancillas.push(next);
            next += 1;
        }
        let total_qubits = next;
        let limit = max_qubits.min(MAX_SIMULATED_QUBITS);
        if total_qubits > limit {
            return Err(VerifierError::unsupported(format!(
                "the search circuit needs {total_qubits} qubits ({n} atoms); the limit is {limit}"
            )));
        }
        Ok(Self {
            atoms: oracle.atoms().to_vec(),
            oracle,
            oracle_gates,
            diffusion_ancillas,
            total_qubits,
        })
    }

    fn output(&self) -> usize {
        self.oracle.output_qubit()
    }

    fn preparation(&self) -> Vec<QuantumGate> {
        let mut gates: Vec<QuantumGate> = (0..self.atoms.len())
            .map(|target| QuantumGate::Hadamard { target })
            .collect();
        gates.push(QuantumGate::PauliX {
            target: self.output(),
        });
        gates.push(QuantumGate::Hadamard {
            target: self.output(),
        });
        gates
    }

    /// Oracle (phase kickback) and diffusion.
    fn iteration(&self) -> Vec<QuantumGate> {
        let n = self.atoms.len();
        let mut gates = self.oracle_gates.clone();
        for target in 0..n {
            gates.push(QuantumGate::Hadamard { target });
        }
        for target in 0..n {
            gates.push(QuantumGate::PauliX { target });
        }
        gates.extend(multi_controlled_z(n, &self.diffusion_ancillas));
        for target in 0..n {
            gates.push(QuantumGate::PauliX { target });
        }
        for target in 0..n {
            gates.push(QuantumGate::Hadamard { target });
        }
        gates
    }

    fn circuit(&self, iterations: usize, name: &str) -> QuantumCircuit {
        let n = self.atoms.len();
        let mut circuit = QuantumCircuit::new(self.total_qubits, n, name.to_string());
        for g in self.preparation() {
            circuit.add_gate(g);
        }
        let iteration = self.iteration();
        for _ in 0..iterations {
            for g in &iteration {
                circuit.add_gate(g.clone());
            }
        }
        for target in 0..n {
            circuit.add_gate(QuantumGate::Measure {
                target,
                classical_bit: target,
            });
        }
        circuit.metadata.purpose =
            format!("Grover search ({iterations} iterations) for an applicable case of {name}");
        circuit.metadata.advantage_type = QuantumAdvantageType::None;
        circuit
    }

    /// Whether the assignment `index` (bit `i` = atom `i`) satisfies the
    /// skeleton: the oracle run on the basis state.
    fn satisfies(&self, index: usize) -> Result<bool, VerifierError> {
        let mut state =
            StateVector::basis_state(self.total_qubits, index).map_err(quantum_error)?;
        state
            .run_unitary(self.oracle.circuit())
            .map_err(quantum_error)?;
        Ok(state
            .probability_of_one(self.output())
            .map_err(quantum_error)?
            > 0.5)
    }

    fn literals(&self, index: usize) -> Vec<Literal> {
        self.atoms
            .iter()
            .enumerate()
            .map(|(i, atom)| (atom.clone(), index & (1 << i) != 0))
            .collect()
    }
}

/// `Z` on `qubits` controlled by all of them: phase −1 on `|1…1⟩`.
fn multi_controlled_z(n: usize, ancillas: &[usize]) -> Vec<QuantumGate> {
    let mut gates = Vec::new();
    match n {
        0 => {}
        1 => gates.push(QuantumGate::PauliZ { target: 0 }),
        2 => {
            gates.push(QuantumGate::Hadamard { target: 1 });
            gates.push(QuantumGate::CNOT {
                control: 0,
                target: 1,
            });
            gates.push(QuantumGate::Hadamard { target: 1 });
        }
        _ => {
            // AND of qubits 0..n-1 (all but the last) into the last ancilla.
            let mut ladder = vec![QuantumGate::Toffoli {
                control1: 0,
                control2: 1,
                target: ancillas[0],
            }];
            for k in 2..n - 1 {
                ladder.push(QuantumGate::Toffoli {
                    control1: k,
                    control2: ancillas[k - 2],
                    target: ancillas[k - 1],
                });
            }
            let top = ancillas[n - 3];
            gates.extend(ladder.iter().cloned());
            gates.push(QuantumGate::Hadamard { target: n - 1 });
            gates.push(QuantumGate::CNOT {
                control: top,
                target: n - 1,
            });
            gates.push(QuantumGate::Hadamard { target: n - 1 });
            gates.extend(ladder.into_iter().rev());
        }
    }
    gates
}

/// Applies one gate of this crate's gate set to a legalis-core state vector
/// (measurements are skipped: the search samples from probabilities).
pub(crate) fn apply_gate(state: &mut StateVector, gate: &QuantumGate) -> Result<(), VerifierError> {
    let core = |g: CoreGate, state: &mut StateVector| state.apply_gate(&g).map_err(quantum_error);
    match gate {
        QuantumGate::Hadamard { target } => core(CoreGate::H(*target), state),
        QuantumGate::PauliX { target } => core(CoreGate::X(*target), state),
        QuantumGate::PauliY { target } => core(CoreGate::Y(*target), state),
        QuantumGate::PauliZ { target } => core(CoreGate::Z(*target), state),
        QuantumGate::CNOT { control, target } => core(CoreGate::CNOT(*control, *target), state),
        QuantumGate::Toffoli {
            control1,
            control2,
            target,
        } => core(CoreGate::Toffoli(*control1, *control2, *target), state),
        // diag(1, e^{iθ}) = e^{iθ/2} RZ(θ): equal up to a global phase.
        QuantumGate::Phase { target, angle } => core(CoreGate::RZ(*target, *angle), state),
        QuantumGate::Rotation {
            target,
            axis,
            angle,
        } => match axis {
            super::RotationAxis::Z => core(CoreGate::RZ(*target, *angle), state),
            super::RotationAxis::Y => core(CoreGate::RY(*target, *angle), state),
            // RX(θ) = H RZ(θ) H.
            super::RotationAxis::X => {
                core(CoreGate::H(*target), state)?;
                core(CoreGate::RZ(*target, *angle), state)?;
                core(CoreGate::H(*target), state)
            }
        },
        QuantumGate::Measure { .. } => Ok(()),
    }
}

/// The marginal distribution of the atom qubits (index bit `i` = atom `i`).
fn atom_marginal(state: &StateVector, atoms: usize) -> Vec<f64> {
    let mask = (1usize << atoms) - 1;
    let mut marginal = vec![0.0; 1 << atoms];
    for (index, p) in state.probabilities().iter().enumerate() {
        marginal[index & mask] += p;
    }
    marginal
}

fn sample(distribution: &[f64], rng: &mut SimRng) -> usize {
    let total: f64 = distribution.iter().sum();
    let mut target = rng.gen_f64() * total;
    for (i, p) in distribution.iter().enumerate() {
        if target < *p {
            return i;
        }
        target -= p;
    }
    distribution.iter().rposition(|p| *p > 0.0).unwrap_or(0)
}

/// The circuit of `iterations` Grover iterations for `condition` (see the
/// module documentation), with the measurement of the atom qubits.
///
/// # Errors
///
/// [`VerifierError::Unsupported`] when the circuit needs more than
/// [`MAX_SIMULATED_QUBITS`] qubits; [`VerifierError::InvalidInput`] for a
/// condition nested too deeply.
pub fn grover_circuit(
    condition: &Condition,
    iterations: usize,
) -> Result<QuantumCircuit, VerifierError> {
    Ok(Layout::new(condition, MAX_SIMULATED_QUBITS)?.circuit(iterations, "condition"))
}

/// The probability of measuring each atom assignment after `iterations`
/// Grover iterations for `condition` (index bit `i` = atom `i`, in the order
/// of [`CompiledOracle::atoms`]).
///
/// # Errors
///
/// As for [`grover_circuit`].
pub fn atom_probabilities(
    condition: &Condition,
    iterations: usize,
) -> Result<Vec<f64>, VerifierError> {
    let layout = Layout::new(condition, MAX_SIMULATED_QUBITS)?;
    let mut state = StateVector::new(layout.total_qubits).map_err(quantum_error)?;
    for g in layout.preparation() {
        apply_gate(&mut state, &g)?;
    }
    let iteration = layout.iteration();
    for _ in 0..iterations {
        for g in &iteration {
            apply_gate(&mut state, g)?;
        }
    }
    Ok(atom_marginal(&state, layout.atoms.len()))
}

/// The condition under which `statute` applies, apart from its period of
/// validity: every precondition and the negation of every exception, as a
/// balanced conjunction. `None` for a statute without either.
#[must_use]
pub fn applicability_condition(statute: &Statute) -> Option<Condition> {
    let parts: Vec<Condition> = statute
        .preconditions
        .iter()
        .cloned()
        .chain(
            statute
                .exceptions
                .iter()
                .map(|e| Condition::Not(Box::new(e.condition.clone()))),
        )
        .collect();
    balanced_and(parts)
}

fn balanced_and(mut parts: Vec<Condition>) -> Option<Condition> {
    while parts.len() > 1 {
        let mut next = Vec::with_capacity(parts.len().div_ceil(2));
        let mut iter = parts.into_iter();
        while let Some(a) = iter.next() {
            match iter.next() {
                Some(b) => next.push(Condition::And(Box::new(a), Box::new(b))),
                None => next.push(a),
            }
        }
        parts = next;
    }
    parts.pop()
}

fn literal_condition((atom, value): &Literal) -> Condition {
    if *value {
        atom.clone()
    } else {
        Condition::Not(Box::new(atom.clone()))
    }
}

/// `statute` with the literals added to its preconditions.
fn with_literals(statute: &Statute, literals: &[Literal]) -> Statute {
    let mut extended = statute.clone();
    extended
        .preconditions
        .extend(literals.iter().map(literal_condition));
    extended
}

impl GroverSearch {
    /// The default configuration ([`DEFAULT_MAX_SEARCH_QUBITS`],
    /// [`DEFAULT_MAX_REFINEMENTS`], [`DEFAULT_BUDGET_FACTOR`]).
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_qubits: DEFAULT_MAX_SEARCH_QUBITS,
            max_refinements: DEFAULT_MAX_REFINEMENTS,
            budget_factor: DEFAULT_BUDGET_FACTOR,
        }
    }

    /// The qubit limit (capped at [`MAX_SIMULATED_QUBITS`]).
    #[must_use]
    pub fn with_max_qubits(mut self, qubits: usize) -> Self {
        self.max_qubits = qubits.min(MAX_SIMULATED_QUBITS);
        self
    }

    /// The largest number of spurious assignments excluded before the
    /// search reports [`SearchVerdict::Undecided`].
    #[must_use]
    pub fn with_max_refinements(mut self, refinements: usize) -> Self {
        self.max_refinements = refinements;
        self
    }

    /// The factor of the oracle-call budget per round (`⌈factor · √N⌉`;
    /// 0 allows only measurements of the uniform superposition). Negative
    /// or non-finite values count as 0.
    #[must_use]
    pub fn with_budget_factor(mut self, factor: f64) -> Self {
        self.budget_factor = if factor.is_finite() && factor > 0.0 {
            factor
        } else {
            0.0
        };
        self
    }

    /// The largest number of refinements.
    #[must_use]
    pub fn max_refinements(&self) -> usize {
        self.max_refinements
    }

    /// Searches for a case in which `statute` applies (see the module
    /// documentation).
    ///
    /// # Errors
    ///
    /// [`VerifierError::Unsupported`] when a circuit exceeds the qubit
    /// limit; [`VerifierError::InvalidInput`] for a condition the oracle
    /// compiler refuses.
    pub fn search_statute(
        &self,
        statute: &Statute,
        rng: &mut SimRng,
    ) -> Result<GroverRun, VerifierError> {
        let theory = |literals: &[Literal]| can_apply(&with_literals(statute, literals));
        self.search(
            applicability_condition(statute).as_ref(),
            &statute.id,
            &theory,
            rng,
        )
    }

    /// Searches for an assignment of the atoms of `condition` that
    /// satisfies it and that `theory` accepts (`Decision::Yes`). `None`
    /// stands for the always-true condition.
    ///
    /// # Errors
    ///
    /// As for [`GroverSearch::search_statute`].
    pub fn search(
        &self,
        condition: Option<&Condition>,
        name: &str,
        theory: &dyn Fn(&[Literal]) -> Decision,
        rng: &mut SimRng,
    ) -> Result<GroverRun, VerifierError> {
        let Some(original) = condition else {
            let verdict = match theory(&[]) {
                Decision::Yes { .. } => SearchVerdict::Witness {
                    literals: Vec::new(),
                },
                Decision::No { .. } => SearchVerdict::NoneFound,
                Decision::Undecided { reason } => SearchVerdict::Undecided { reason },
            };
            return Ok(GroverRun {
                verdict,
                oracle_calls: 0,
                measurements: 0,
                refinements: 0,
                qubits: 0,
                circuit: QuantumCircuit::new(0, 0, name.to_string()),
            });
        };
        let mut current = original.clone();
        let mut oracle_calls = 0u64;
        let mut measurements = 0u64;
        let mut refinements = 0usize;
        loop {
            let layout = Layout::new(&current, self.max_qubits)?;
            let round = self.round(&layout, rng)?;
            oracle_calls += round.oracle_calls;
            measurements += round.measurements;
            let circuit = layout.circuit(round.last_iterations, name);
            let finish = |verdict: SearchVerdict, refinements: usize| GroverRun {
                verdict,
                oracle_calls,
                measurements,
                refinements,
                qubits: layout.total_qubits,
                circuit: circuit.clone(),
            };
            let Some(index) = round.found else {
                return Ok(finish(SearchVerdict::NoneFound, refinements));
            };
            let literals = layout.literals(index);
            match theory(&literals) {
                Decision::Yes { .. } => {
                    return Ok(finish(SearchVerdict::Witness { literals }, refinements));
                }
                Decision::Undecided { reason } => {
                    return Ok(finish(
                        SearchVerdict::Undecided {
                            reason: format!(
                                "a satisfying assignment could not be checked: {reason}"
                            ),
                        },
                        refinements,
                    ));
                }
                Decision::No { .. } => {
                    if refinements >= self.max_refinements {
                        return Ok(finish(
                            SearchVerdict::Undecided {
                                reason: format!(
                                    "{refinements} unrealisable assignments excluded; refinement limit reached"
                                ),
                            },
                            refinements,
                        ));
                    }
                    refinements += 1;
                    let blocking = balanced_and(literals.iter().map(literal_condition).collect());
                    if let Some(block) = blocking {
                        current = Condition::And(
                            Box::new(current),
                            Box::new(Condition::Not(Box::new(block))),
                        );
                    }
                }
            }
        }
    }

    /// One BBHT search on a fixed condition.
    fn round(&self, layout: &Layout, rng: &mut SimRng) -> Result<Round, VerifierError> {
        let n = layout.atoms.len();
        let space = (1usize << n) as f64;
        let sqrt_n = space.sqrt();
        let budget = (self.budget_factor * sqrt_n).ceil() as u64;
        // Trials with zero iterations cost no oracle call; bound them too.
        let max_measurements = 4 * budget + 64;
        let mut state = StateVector::new(layout.total_qubits).map_err(quantum_error)?;
        for g in layout.preparation() {
            apply_gate(&mut state, &g)?;
        }
        let iteration = layout.iteration();
        // marginals[j] = distribution after j iterations.
        let mut marginals = vec![atom_marginal(&state, n)];
        let mut m: f64 = 1.0;
        let mut spent = 0u64;
        let mut measurements = 0u64;
        let mut last_iterations = 0usize;
        loop {
            let choices = (m.ceil() as usize).max(1);
            let j = rng.gen_index(choices).unwrap_or(0);
            if spent + j as u64 > budget {
                return Ok(Round {
                    found: None,
                    oracle_calls: spent,
                    measurements,
                    last_iterations,
                });
            }
            while marginals.len() <= j {
                for g in &iteration {
                    apply_gate(&mut state, g)?;
                }
                marginals.push(atom_marginal(&state, n));
            }
            spent += j as u64;
            measurements += 1;
            last_iterations = j;
            let index = sample(&marginals[j], rng);
            if layout.satisfies(index)? {
                return Ok(Round {
                    found: Some(index),
                    oracle_calls: spent,
                    measurements,
                    last_iterations,
                });
            }
            if spent >= budget || measurements >= max_measurements {
                return Ok(Round {
                    found: None,
                    oracle_calls: spent,
                    measurements,
                    last_iterations,
                });
            }
            m = (BBHT_LAMBDA * m).min(sqrt_n.max(1.0));
        }
    }
}

struct Round {
    found: Option<usize>,
    oracle_calls: u64,
    measurements: u64,
    last_iterations: usize,
}
