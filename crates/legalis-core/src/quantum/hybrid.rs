//! Hybrid classical-quantum evaluation of a condition.
//!
//! [`DefaultHybridEvaluator::evaluate_with_context`] evaluates every atom of
//! the condition classically in the caller's context, prepares the atom
//! register in the corresponding basis state (an atom that cannot be
//! evaluated in the context is put into the uniform superposition
//! `H|0>`, i.e. both values equally likely), runs the reversible oracle of
//! the condition (see [`CompiledOracle`]) on the state-vector simulator
//! and measures the output qubit `shots` times, each reading flipped with
//! the configured readout-error probability. The confidence is the lower
//! end of the 95 % Wilson score interval (Wilson, "Probable inference, the
//! law of succession, and statistical inference", JASA 22 (1927) 209-212)
//! of the share of shots that agree with the reported answer.
//!
//! The context-free trait pipeline ([`HybridQuantumEvaluator`]) answers a
//! different question, because it has no context: whether *some*
//! assignment of the atoms satisfies the condition. The classical step
//! computes the truth table over the atoms, the quantum step runs the
//! truth-table oracle on the uniform superposition of all assignments and
//! reports whether the output qubit can be measured as `1`.

use super::QuantumError;
use super::logic::Skeleton;
use super::oracle::{CompiledOracle, truth_table_oracle};
use super::statevector::StateVector;
use crate::quantum::{DefaultHybridEvaluator, QuantumGate};
use crate::sim_rng::SimRng;
use crate::{Condition, EvaluationContext};

/// The largest number of atoms the context-free (truth-table) pipeline
/// handles: `2n` qubits must fit the simulator.
pub const MAX_TRUTH_TABLE_ATOMS: usize = super::MAX_SIMULATED_QUBITS / 2;

/// `z` for a two-sided 95 % interval.
const Z_95: f64 = 1.959_963_984_540_054;

/// The 95 % Wilson score interval of `successes` out of `trials`.
///
/// # Errors
///
/// [`QuantumError::InvalidInput`] for zero trials or more successes than
/// trials.
pub fn wilson_interval(successes: u64, trials: u64) -> Result<(f64, f64), QuantumError> {
    if trials == 0 || successes > trials {
        return Err(QuantumError::InvalidInput(format!(
            "{successes} successes out of {trials} trials"
        )));
    }
    let n = trials as f64;
    let p = successes as f64 / n;
    let z2 = Z_95 * Z_95;
    let denom = 1.0 + z2 / n;
    let centre = p + z2 / (2.0 * n);
    let radius = Z_95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt();
    Ok((
        ((centre - radius) / denom).max(0.0),
        ((centre + radius) / denom).min(1.0),
    ))
}

/// The result of [`DefaultHybridEvaluator::evaluate_with_context`].
#[derive(Debug, Clone, PartialEq)]
pub struct ContextHybridResult {
    /// `Condition::evaluate` in the context, `None` when it failed.
    pub classical_result: Option<bool>,
    /// The exact probability that the oracle's output qubit is `1`
    /// (`0` or `1` when every atom is known; with unknown atoms, the share
    /// of their assignments that satisfy the condition).
    pub satisfaction_probability: f64,
    /// The answer of the quantum computation: `Some` when the probability
    /// is `0` or `1` (the condition is decided), `None` when it depends on
    /// atoms the context cannot evaluate.
    pub quantum_result: Option<bool>,
    /// Shots measured.
    pub shots: u64,
    /// Shots that read `1` (after readout errors).
    pub ones: u64,
    /// The 95 % Wilson interval of the probability of reading `1`.
    pub ones_interval: (f64, f64),
    /// Lower Wilson bound of the share of shots agreeing with
    /// `quantum_result` (`0.0` when there is no answer).
    pub confidence: f64,
    /// The atoms the context could not evaluate.
    pub unknown_atoms: Vec<Condition>,
}

impl DefaultHybridEvaluator {
    /// The number of measurement shots per evaluation.
    #[must_use]
    pub fn with_shots(mut self, shots: usize) -> Self {
        self.shots = shots;
        self
    }

    /// The probability that a measurement reads the wrong value (a
    /// symmetric readout-error model; `0.0` by default).
    #[must_use]
    pub fn with_readout_error(mut self, probability: f64) -> Self {
        self.readout_error = probability;
        self
    }

    /// The seed of the measurement sampling.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Evaluates `condition` in `context` through the oracle (see the
    /// module documentation).
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] for zero shots or a readout-error
    /// probability outside `[0, 0.5)`; [`QuantumError::TooDeep`];
    /// [`QuantumError::TooManyQubits`] when the oracle exceeds the
    /// simulator; [`QuantumError::Inconsistent`] if the oracle ever
    /// disagreed with the classical evaluation.
    pub fn evaluate_with_context<C: EvaluationContext>(
        &self,
        condition: &Condition,
        context: &C,
    ) -> Result<ContextHybridResult, QuantumError> {
        if self.shots == 0 {
            return Err(QuantumError::InvalidInput("zero shots".to_string()));
        }
        if !(0.0..0.5).contains(&self.readout_error) {
            return Err(QuantumError::InvalidInput(format!(
                "readout error {} outside [0, 0.5)",
                self.readout_error
            )));
        }
        let classical_result = condition.evaluate(context).ok();
        let oracle = CompiledOracle::compile(condition)?;
        let mut state = StateVector::new(oracle.num_qubits())?;
        let mut unknown_atoms = Vec::new();
        for (q, atom) in oracle.atoms().iter().enumerate() {
            match atom.evaluate(context) {
                Ok(true) => state.apply_gate(&QuantumGate::X(q))?,
                Ok(false) => {}
                Err(_) => {
                    state.apply_gate(&QuantumGate::H(q))?;
                    unknown_atoms.push(atom.clone());
                }
            }
        }
        state.run_unitary(oracle.circuit())?;
        let p1 = state.probability_of_one(oracle.output_qubit())?;
        let decided = if p1 < 1e-12 {
            Some(false)
        } else if p1 > 1.0 - 1e-12 {
            Some(true)
        } else {
            None
        };
        if let Some(c) = classical_result
            && decided != Some(c)
        {
            return Err(QuantumError::Inconsistent(format!(
                "oracle gives P(1) = {p1}, classical evaluation gives {c}"
            )));
        }
        let mut rng = SimRng::seed_from_u64(self.seed);
        let shots = self.shots as u64;
        let mut ones = 0u64;
        for _ in 0..shots {
            let mut bit = rng.gen_f64() < p1;
            if rng.gen_f64() < self.readout_error {
                bit = !bit;
            }
            if bit {
                ones += 1;
            }
        }
        let ones_interval = wilson_interval(ones, shots)?;
        let confidence = match decided {
            Some(true) => wilson_interval(ones, shots)?.0,
            Some(false) => wilson_interval(shots - ones, shots)?.0,
            None => 0.0,
        };
        Ok(ContextHybridResult {
            classical_result,
            satisfaction_probability: p1,
            quantum_result: decided,
            shots,
            ones,
            ones_interval,
            confidence,
            unknown_atoms,
        })
    }

    /// The truth table of the condition's skeleton over its atoms (row `r`
    /// gives atom `i` the value of bit `i` of `r`).
    ///
    /// # Errors
    ///
    /// [`QuantumError::SearchSpaceTooLarge`] above
    /// [`MAX_TRUTH_TABLE_ATOMS`] atoms; [`QuantumError::TooDeep`].
    pub fn truth_table(&self, condition: &Condition) -> Result<Vec<bool>, QuantumError> {
        let skeleton = Skeleton::of(condition)?;
        let k = skeleton.atoms.len();
        if k > MAX_TRUTH_TABLE_ATOMS {
            return Err(QuantumError::SearchSpaceTooLarge {
                what: "truth-table rows".to_string(),
                needed: 1u128 << k.min(127),
                limit: 1u128 << MAX_TRUTH_TABLE_ATOMS,
            });
        }
        Ok((0..(1usize << k))
            .map(|row| {
                let values: Vec<bool> = (0..k).map(|i| row & (1 << i) != 0).collect();
                skeleton.expr.eval(&values)
            })
            .collect())
    }

    /// Whether some assignment of the condition's atoms satisfies its
    /// Boolean structure, decided by the truth-table oracle on the uniform
    /// superposition and cross-checked against the truth table.
    ///
    /// # Errors
    ///
    /// As for [`DefaultHybridEvaluator::truth_table`];
    /// [`QuantumError::Inconsistent`] if the simulation and the table
    /// disagreed.
    pub fn try_is_satisfiable(&self, condition: &Condition) -> Result<bool, QuantumError> {
        let table = self.truth_table(condition)?;
        let p = Self::satisfying_probability(&table)?;
        let quantum = p > 1e-12;
        let classical = table.iter().any(|&row| row);
        if quantum != classical {
            return Err(QuantumError::Inconsistent(format!(
                "truth-table oracle gives P(1) = {p}, the table says {classical}"
            )));
        }
        Ok(quantum)
    }

    /// The probability that the truth-table oracle outputs `1` on the
    /// uniform superposition of all rows: the share of satisfying rows.
    pub(crate) fn satisfying_probability(table: &[bool]) -> Result<f64, QuantumError> {
        let (circuit, output) = truth_table_oracle(table)?;
        let n = table.len().trailing_zeros() as usize;
        let mut state = StateVector::new(circuit.num_qubits())?;
        for q in 0..n {
            state.apply_gate(&QuantumGate::H(q))?;
        }
        state.run_unitary(&circuit)?;
        state.probability_of_one(output)
    }
}
