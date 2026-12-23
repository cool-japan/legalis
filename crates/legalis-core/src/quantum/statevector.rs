//! A dense state-vector simulator for [`QuantumCircuit`]s.
//!
//! The state of `n` qubits is the vector of its `2^n` complex amplitudes.
//! Every gate of [`QuantumGate`] is applied exactly (no sampling, no
//! approximation beyond `f64` rounding); [`QuantumGate::Measure`] is a
//! projective measurement whose outcome is drawn from a seeded
//! [`SimRng`], after which the state collapses and is renormalised
//! (Nielsen and Chuang, *Quantum Computation and Quantum Information*,
//! 10th anniversary ed., §2.2.3, postulate 3).
//!
//! # Conventions (the same as Qiskit, which [`QuantumCircuit::to_qiskit`]
//! exports to)
//!
//! * Qubit `q` is bit `q` of the basis-state index (little-endian): the
//!   index `0b01` means qubit 0 is `|1>` and qubit 1 is `|0>`.
//! * `RZ(θ) = diag(e^{-iθ/2}, e^{iθ/2})`, `RY(θ) = [[cos θ/2, -sin θ/2],
//!   [sin θ/2, cos θ/2]]`, `H = [[1, 1], [1, -1]] / √2`,
//!   `Y = [[0, -i], [i, 0]]`.
//!
//! Memory grows as `16 · 2^n` bytes; [`MAX_SIMULATED_QUBITS`] bounds `n`.

use super::QuantumError;
use crate::quantum::{QuantumCircuit, QuantumGate};
use crate::sim_rng::SimRng;

/// The largest register the simulator accepts (2^20 amplitudes, 16 MiB).
pub const MAX_SIMULATED_QUBITS: usize = 20;

/// A complex number (private helper; the simulator needs only these few
/// operations).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct C64 {
    pub(crate) re: f64,
    pub(crate) im: f64,
}

impl C64 {
    pub(crate) const ZERO: C64 = C64 { re: 0.0, im: 0.0 };
    pub(crate) const ONE: C64 = C64 { re: 1.0, im: 0.0 };

    pub(crate) const fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    /// `e^{iθ}`.
    pub(crate) fn cis(theta: f64) -> Self {
        Self::new(theta.cos(), theta.sin())
    }

    pub(crate) fn add(self, o: C64) -> C64 {
        C64::new(self.re + o.re, self.im + o.im)
    }

    pub(crate) fn mul(self, o: C64) -> C64 {
        C64::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }

    pub(crate) fn scale(self, k: f64) -> C64 {
        C64::new(self.re * k, self.im * k)
    }

    pub(crate) fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
}

/// The state of a register of qubits.
#[derive(Debug, Clone, PartialEq)]
pub struct StateVector {
    num_qubits: usize,
    amplitudes: Vec<C64>,
}

impl StateVector {
    /// The register of `num_qubits` qubits in `|0…0>`.
    ///
    /// # Errors
    ///
    /// [`QuantumError::TooManyQubits`] above [`MAX_SIMULATED_QUBITS`].
    pub fn new(num_qubits: usize) -> Result<Self, QuantumError> {
        Self::basis_state(num_qubits, 0)
    }

    /// The register in the computational basis state `index` (qubit `q` is
    /// `|1>` when bit `q` of `index` is set).
    ///
    /// # Errors
    ///
    /// [`QuantumError::TooManyQubits`] above [`MAX_SIMULATED_QUBITS`];
    /// [`QuantumError::InvalidInput`] when `index >= 2^num_qubits`.
    pub fn basis_state(num_qubits: usize, index: usize) -> Result<Self, QuantumError> {
        if num_qubits > MAX_SIMULATED_QUBITS {
            return Err(QuantumError::TooManyQubits {
                requested: num_qubits,
                max: MAX_SIMULATED_QUBITS,
            });
        }
        let dim = 1usize << num_qubits;
        if index >= dim {
            return Err(QuantumError::InvalidInput(format!(
                "basis state {index} outside a register of {num_qubits} qubits"
            )));
        }
        let mut amplitudes = vec![C64::ZERO; dim];
        amplitudes[index] = C64::ONE;
        Ok(Self {
            num_qubits,
            amplitudes,
        })
    }

    /// The number of qubits.
    #[must_use]
    pub fn num_qubits(&self) -> usize {
        self.num_qubits
    }

    /// The amplitude of basis state `index` as `(re, im)`, or `None` when
    /// `index` is outside the register.
    #[must_use]
    pub fn amplitude(&self, index: usize) -> Option<(f64, f64)> {
        self.amplitudes.get(index).map(|a| (a.re, a.im))
    }

    /// The probability of every basis state (`|amplitude|^2`), indexed as
    /// described in the module documentation.
    #[must_use]
    pub fn probabilities(&self) -> Vec<f64> {
        self.amplitudes.iter().map(|a| a.norm_sqr()).collect()
    }

    /// The probability that measuring `qubit` gives `1`.
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] when `qubit` is outside the register.
    pub fn probability_of_one(&self, qubit: usize) -> Result<f64, QuantumError> {
        self.check_qubit(qubit, "probability_of_one")?;
        let mask = 1usize << qubit;
        Ok(self
            .amplitudes
            .iter()
            .enumerate()
            .filter(|(i, _)| i & mask != 0)
            .map(|(_, a)| a.norm_sqr())
            .sum())
    }

    /// `Σ_x |amplitude_x|^2 · f(x)`: the expectation of an observable that
    /// is diagonal in the computational basis, with eigenvalue `f(x)` on
    /// basis state `x`.
    pub fn expectation_diagonal(&self, f: impl Fn(usize) -> f64) -> f64 {
        self.amplitudes
            .iter()
            .enumerate()
            .map(|(i, a)| a.norm_sqr() * f(i))
            .sum()
    }

    /// The most probable basis state (the lowest index among ties).
    #[must_use]
    pub fn most_probable(&self) -> usize {
        let mut best = 0;
        let mut best_p = -1.0;
        for (i, a) in self.amplitudes.iter().enumerate() {
            let p = a.norm_sqr();
            if p > best_p {
                best = i;
                best_p = p;
            }
        }
        best
    }

    /// Draws `shots` basis states from the measurement distribution of the
    /// whole register without disturbing the state (each shot is an
    /// independent preparation and measurement).
    pub fn sample(&self, shots: usize, rng: &mut SimRng) -> Vec<usize> {
        let probs = self.probabilities();
        let mut cumulative = Vec::with_capacity(probs.len());
        let mut acc = 0.0;
        for p in &probs {
            acc += p;
            cumulative.push(acc);
        }
        let total = acc;
        (0..shots)
            .map(|_| {
                let u = rng.gen_f64() * total;
                let pos = cumulative.partition_point(|&c| c <= u);
                pos.min(probs.len().saturating_sub(1))
            })
            .collect()
    }

    fn check_qubit(&self, qubit: usize, gate: &str) -> Result<(), QuantumError> {
        if qubit >= self.num_qubits {
            return Err(QuantumError::InvalidGate {
                gate: gate.to_string(),
                reason: format!(
                    "qubit {qubit} outside a register of {} qubits",
                    self.num_qubits
                ),
            });
        }
        Ok(())
    }

    fn check_gate(&self, gate: &QuantumGate) -> Result<(), QuantumError> {
        let name = gate.to_string();
        let qubits: Vec<usize> = match gate {
            QuantumGate::H(q)
            | QuantumGate::X(q)
            | QuantumGate::Y(q)
            | QuantumGate::Z(q)
            | QuantumGate::Measure(q) => vec![*q],
            QuantumGate::RZ(q, theta) | QuantumGate::RY(q, theta) => {
                if !theta.is_finite() {
                    return Err(QuantumError::InvalidGate {
                        gate: name,
                        reason: "rotation angle is not finite".to_string(),
                    });
                }
                vec![*q]
            }
            QuantumGate::CNOT(c, t) => vec![*c, *t],
            QuantumGate::Toffoli(a, b, t) => vec![*a, *b, *t],
        };
        for (i, q) in qubits.iter().enumerate() {
            self.check_qubit(*q, &name)?;
            if qubits[..i].contains(q) {
                return Err(QuantumError::InvalidGate {
                    gate: name,
                    reason: format!("qubit {q} used twice"),
                });
            }
        }
        Ok(())
    }

    /// Applies the 2×2 matrix `[[m00, m01], [m10, m11]]` to `qubit`.
    fn apply_single(&mut self, qubit: usize, m: [[C64; 2]; 2]) {
        let mask = 1usize << qubit;
        for i in 0..self.amplitudes.len() {
            if i & mask == 0 {
                let j = i | mask;
                let a0 = self.amplitudes[i];
                let a1 = self.amplitudes[j];
                self.amplitudes[i] = m[0][0].mul(a0).add(m[0][1].mul(a1));
                self.amplitudes[j] = m[1][0].mul(a0).add(m[1][1].mul(a1));
            }
        }
    }

    /// Flips `target` in every basis state whose `controls` are all `1`.
    fn apply_controlled_x(&mut self, controls: &[usize], target: usize) {
        let cmask = controls.iter().fold(0usize, |m, c| m | (1usize << c));
        let tmask = 1usize << target;
        for i in 0..self.amplitudes.len() {
            if i & cmask == cmask && i & tmask == 0 {
                self.amplitudes.swap(i, i | tmask);
            }
        }
    }

    /// Applies a unitary gate.
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidGate`] for a qubit outside the register, a
    /// repeated qubit or a non-finite angle, and for
    /// [`QuantumGate::Measure`], which needs a random source: use
    /// [`StateVector::measure`] or [`StateVector::run`].
    pub fn apply_gate(&mut self, gate: &QuantumGate) -> Result<(), QuantumError> {
        self.check_gate(gate)?;
        let h = std::f64::consts::FRAC_1_SQRT_2;
        match gate {
            QuantumGate::H(q) => self.apply_single(
                *q,
                [
                    [C64::new(h, 0.0), C64::new(h, 0.0)],
                    [C64::new(h, 0.0), C64::new(-h, 0.0)],
                ],
            ),
            QuantumGate::X(q) => self.apply_controlled_x(&[], *q),
            QuantumGate::Y(q) => self.apply_single(
                *q,
                [
                    [C64::ZERO, C64::new(0.0, -1.0)],
                    [C64::new(0.0, 1.0), C64::ZERO],
                ],
            ),
            QuantumGate::Z(q) => self.apply_single(
                *q,
                [[C64::ONE, C64::ZERO], [C64::ZERO, C64::new(-1.0, 0.0)]],
            ),
            QuantumGate::RZ(q, theta) => self.apply_single(
                *q,
                [
                    [C64::cis(-theta / 2.0), C64::ZERO],
                    [C64::ZERO, C64::cis(theta / 2.0)],
                ],
            ),
            QuantumGate::RY(q, theta) => {
                let (s, c) = (theta / 2.0).sin_cos();
                self.apply_single(
                    *q,
                    [
                        [C64::new(c, 0.0), C64::new(-s, 0.0)],
                        [C64::new(s, 0.0), C64::new(c, 0.0)],
                    ],
                )
            }
            QuantumGate::CNOT(c, t) => self.apply_controlled_x(&[*c], *t),
            QuantumGate::Toffoli(a, b, t) => self.apply_controlled_x(&[*a, *b], *t),
            QuantumGate::Measure(_) => {
                return Err(QuantumError::InvalidGate {
                    gate: gate.to_string(),
                    reason: "measurement needs a random source; use measure() or run()".to_string(),
                });
            }
        }
        Ok(())
    }

    /// Multiplies the amplitude of every basis state `x` by `e^{-i·phase(x)}`
    /// (a diagonal unitary, such as the QAOA cost layer `e^{-iγC}`).
    #[cfg(test)]
    pub(crate) fn apply_diagonal_phase(&mut self, phase: impl Fn(usize) -> f64) {
        for (i, a) in self.amplitudes.iter_mut().enumerate() {
            *a = a.mul(C64::cis(-phase(i)));
        }
    }

    /// Measures `qubit` in the computational basis: draws the outcome with
    /// the Born probabilities from `rng`, collapses the state onto it and
    /// renormalises.
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidGate`] when `qubit` is outside the register.
    pub fn measure(&mut self, qubit: usize, rng: &mut SimRng) -> Result<bool, QuantumError> {
        self.check_qubit(qubit, "measure")?;
        let p1 = self.probability_of_one(qubit)?;
        let outcome = rng.gen_f64() < p1;
        let p = if outcome { p1 } else { 1.0 - p1 };
        let mask = 1usize << qubit;
        let norm = if p > 0.0 { 1.0 / p.sqrt() } else { 0.0 };
        for (i, a) in self.amplitudes.iter_mut().enumerate() {
            if (i & mask != 0) == outcome {
                *a = a.scale(norm);
            } else {
                *a = C64::ZERO;
            }
        }
        Ok(outcome)
    }

    /// Runs every gate of `circuit` in order; measurements draw from `rng`.
    /// Returns the measurement outcomes as `(qubit, result)` in circuit
    /// order.
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] when the circuit has more qubits than
    /// this register; otherwise as for [`StateVector::apply_gate`].
    pub fn run(
        &mut self,
        circuit: &QuantumCircuit,
        rng: &mut SimRng,
    ) -> Result<Vec<(usize, bool)>, QuantumError> {
        self.check_circuit_width(circuit)?;
        let mut outcomes = Vec::new();
        for gate in circuit.gates() {
            match gate {
                QuantumGate::Measure(q) => outcomes.push((*q, self.measure(*q, rng)?)),
                other => self.apply_gate(other)?,
            }
        }
        Ok(outcomes)
    }

    /// Applies every unitary gate of `circuit`.
    ///
    /// # Errors
    ///
    /// As for [`StateVector::run`], and [`QuantumError::InvalidGate`] when
    /// the circuit contains a measurement.
    pub fn run_unitary(&mut self, circuit: &QuantumCircuit) -> Result<(), QuantumError> {
        self.check_circuit_width(circuit)?;
        for gate in circuit.gates() {
            self.apply_gate(gate)?;
        }
        Ok(())
    }

    fn check_circuit_width(&self, circuit: &QuantumCircuit) -> Result<(), QuantumError> {
        if circuit.num_qubits() > self.num_qubits {
            return Err(QuantumError::InvalidInput(format!(
                "circuit of {} qubits on a register of {}",
                circuit.num_qubits(),
                self.num_qubits
            )));
        }
        Ok(())
    }
}
