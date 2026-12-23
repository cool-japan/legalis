//! Compiling a [`Condition`] into a reversible quantum oracle.
//!
//! The oracle `U_f |a>|0…0>|y> = |a>|0…0>|y ⊕ f(a)>` evaluates the Boolean
//! skeleton `f` of the condition (see the atom rules in the private
//! `logic` module, documented on [`CompiledOracle`]) on the atom values
//! `a`, using only X, CNOT and Toffoli gates:
//!
//! * `AND(p, q)` is a Toffoli gate from `p` and `q` into a fresh ancilla;
//! * `OR(p, q)` is `NOT(AND(NOT p, NOT q))` (De Morgan), with X gates
//!   around the Toffoli that restore `p` and `q`;
//! * `NOT p` copies `p` into a fresh ancilla with a CNOT and flips it;
//! * a constant is an ancilla left at `|0>` or flipped once.
//!
//! The result is copied into the output qubit with a CNOT and the
//! computation is then run backwards, which returns every ancilla to `|0>`
//! (Bennett, "Logical reversibility of computation", IBM J. Res. Dev. 17
//! (1973) 525-532). The register layout is: atoms on qubits
//! `0..atoms.len()`, then the ancillas, then the output qubit.

use super::QuantumError;
use super::logic::{BoolExpr, Skeleton};
use crate::Condition;
use crate::quantum::{QuantumCircuit, QuantumGate};

/// A condition compiled into a reversible oracle circuit.
///
/// Atoms are the maximal sub-conditions that are not `And`, `Or`, `Not` or
/// `Probabilistic` (a `Composite` is one atom). Equal atoms share a qubit.
/// The circuit contains no measurement and no superposition: it maps basis
/// states to basis states.
#[derive(Debug, Clone)]
pub struct CompiledOracle {
    circuit: QuantumCircuit,
    atoms: Vec<Condition>,
    ancillas: usize,
    output_qubit: usize,
}

impl CompiledOracle {
    /// Compiles `condition`.
    ///
    /// # Errors
    ///
    /// [`QuantumError::TooDeep`] for a condition nested more than 100
    /// levels deep.
    pub fn compile(condition: &Condition) -> Result<Self, QuantumError> {
        let skeleton = Skeleton::of(condition)?;
        Ok(Self::from_skeleton(skeleton))
    }

    pub(crate) fn from_skeleton(skeleton: Skeleton) -> Self {
        let num_atoms = skeleton.atoms.len();
        let mut builder = Builder {
            next_qubit: num_atoms,
            gates: Vec::new(),
        };
        let root = builder.compile(&skeleton.expr);
        let ancillas = builder.next_qubit - num_atoms;
        let output_qubit = builder.next_qubit;
        let compute = builder.gates;

        let mut circuit = QuantumCircuit::new(output_qubit + 1);
        circuit.add_metadata("source".to_string(), "legal_condition".to_string());
        circuit.add_metadata("atoms".to_string(), num_atoms.to_string());
        for g in &compute {
            circuit.add_gate(g.clone());
        }
        circuit.add_gate(QuantumGate::CNOT(root, output_qubit));
        // Every gate used is its own inverse.
        for g in compute.iter().rev() {
            circuit.add_gate(g.clone());
        }
        Self {
            circuit,
            atoms: skeleton.atoms,
            ancillas,
            output_qubit,
        }
    }

    /// The oracle circuit (no measurements).
    #[must_use]
    pub fn circuit(&self) -> &QuantumCircuit {
        &self.circuit
    }

    /// Consumes the oracle and returns its circuit.
    #[must_use]
    pub fn into_circuit(self) -> QuantumCircuit {
        self.circuit
    }

    /// The atoms; atom `i` is on qubit `i`.
    #[must_use]
    pub fn atoms(&self) -> &[Condition] {
        &self.atoms
    }

    /// The number of ancilla qubits (between the atoms and the output).
    #[must_use]
    pub fn ancillas(&self) -> usize {
        self.ancillas
    }

    /// The qubit that receives the value of the condition.
    #[must_use]
    pub fn output_qubit(&self) -> usize {
        self.output_qubit
    }

    /// The total number of qubits.
    #[must_use]
    pub fn num_qubits(&self) -> usize {
        self.output_qubit + 1
    }
}

struct Builder {
    next_qubit: usize,
    gates: Vec<QuantumGate>,
}

impl Builder {
    fn fresh(&mut self) -> usize {
        let q = self.next_qubit;
        self.next_qubit += 1;
        q
    }

    /// Emits gates that leave the value of `expr` on the returned qubit.
    fn compile(&mut self, expr: &BoolExpr) -> usize {
        match expr {
            BoolExpr::Atom(i) => *i,
            BoolExpr::Const(value) => {
                let q = self.fresh();
                if *value {
                    self.gates.push(QuantumGate::X(q));
                }
                q
            }
            BoolExpr::Not(inner) => {
                let p = self.compile(inner);
                let q = self.fresh();
                self.gates.push(QuantumGate::CNOT(p, q));
                self.gates.push(QuantumGate::X(q));
                q
            }
            BoolExpr::And(a, b) => {
                let p = self.compile(a);
                let r = self.compile(b);
                let q = self.fresh();
                if p == r {
                    self.gates.push(QuantumGate::CNOT(p, q));
                } else {
                    self.gates.push(QuantumGate::Toffoli(p, r, q));
                }
                q
            }
            BoolExpr::Or(a, b) => {
                let p = self.compile(a);
                let r = self.compile(b);
                let q = self.fresh();
                if p == r {
                    self.gates.push(QuantumGate::CNOT(p, q));
                } else {
                    self.gates.push(QuantumGate::X(p));
                    self.gates.push(QuantumGate::X(r));
                    self.gates.push(QuantumGate::Toffoli(p, r, q));
                    self.gates.push(QuantumGate::X(q));
                    self.gates.push(QuantumGate::X(p));
                    self.gates.push(QuantumGate::X(r));
                }
                q
            }
        }
    }
}

/// A truth-table oracle: `|x>|0…0>|y> -> |x>|0…0>|y ⊕ table[x]>` for a
/// Boolean function of `n` inputs given by its `2^n` values (input `x` has
/// qubit `i` equal to bit `i` of `x`).
///
/// Each `true` row is a multi-controlled X gate onto the output, its
/// zero-bits wrapped in X gates; a control on `n > 2` qubits is a Toffoli
/// ladder through `n - 1` ancillas that is undone afterwards (Barenco et
/// al., "Elementary gates for quantum computation", Phys. Rev. A 52 (1995)
/// 3457, lemma 7.2 with ancillas). Layout: inputs `0..n`, ancillas, output
/// last.
pub(crate) fn truth_table_oracle(table: &[bool]) -> Result<(QuantumCircuit, usize), QuantumError> {
    if table.is_empty() || !table.len().is_power_of_two() {
        return Err(QuantumError::InvalidInput(format!(
            "truth table of length {} (must be a power of two)",
            table.len()
        )));
    }
    let n = table.len().trailing_zeros() as usize;
    let ancillas = n.saturating_sub(1);
    let output = n + ancillas;
    let mut circuit = QuantumCircuit::new(output + 1);
    for (row, value) in table.iter().enumerate() {
        if !value {
            continue;
        }
        let flips: Vec<usize> = (0..n).filter(|i| row & (1 << i) == 0).collect();
        for &q in &flips {
            circuit.add_gate(QuantumGate::X(q));
        }
        match n {
            0 => circuit.add_gate(QuantumGate::X(output)),
            1 => circuit.add_gate(QuantumGate::CNOT(0, output)),
            2 => circuit.add_gate(QuantumGate::Toffoli(0, 1, output)),
            _ => {
                // Ladder: anc0 = x0 & x1, anc_k = anc_{k-1} & x_{k+1}.
                let mut ladder = vec![QuantumGate::Toffoli(0, 1, n)];
                for k in 1..(n - 1) {
                    ladder.push(QuantumGate::Toffoli(n + k - 1, k + 1, n + k));
                }
                for g in &ladder {
                    circuit.add_gate(g.clone());
                }
                circuit.add_gate(QuantumGate::CNOT(n + ancillas - 1, output));
                for g in ladder.iter().rev() {
                    circuit.add_gate(g.clone());
                }
            }
        }
        for &q in &flips {
            circuit.add_gate(QuantumGate::X(q));
        }
    }
    Ok((circuit, output))
}
