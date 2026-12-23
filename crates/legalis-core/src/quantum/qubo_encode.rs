//! Encoding a [`Condition`] as a QUBO whose ground states are exactly its
//! satisfying atom assignments.
//!
//! Every atom (see [`CompiledOracle`](super::CompiledOracle) for the atom
//! rules) is a binary variable; every `And`, `Or`, `Not` and constant node
//! of the Boolean skeleton gets an auxiliary variable `z` tied to its
//! operands by a quadratic penalty that is `0` exactly when `z` has the
//! right value and at least `1` otherwise:
//!
//! | node | penalty |
//! |---|---|
//! | `z = x AND y` | `xy - 2xz - 2yz + 3z` |
//! | `z = x OR y` | `x + y + z + xy - 2xz - 2yz` |
//! | `z = NOT x` | `1 - x - z + 2xz` |
//! | `z = true` | `1 - z` |
//! | `z = false` | `z` |
//!
//! plus `1 - out` on the root, which forces the condition to be true. The
//! AND gadget is Rosenberg's reduction ("Reduction of bivalent maximization
//! to the quadratic case", Cahiers du CERO 17 (1975) 71-74); the others
//! follow from the same construction (Lucas, "Ising formulations of many NP
//! problems", Front. Phys. 2 (2014) 5, §2). The total energy plus
//! [`ConditionQubo::offset`] is therefore `≥ 0`, and `0` exactly on the
//! assignments that satisfy the skeleton with consistent auxiliaries.
//!
//! Atoms are independent Boolean variables: no arithmetic between atoms
//! is encoded, so `age >= 21` and `age >= 18` are two unrelated variables
//! here. For reasoning that knows such relations use
//! [`VqeEntailmentSolver::try_entails`](super::VqeEntailmentSolver::try_entails).

use super::QuantumError;
use super::logic::{BoolExpr, Skeleton};
use crate::Condition;
use crate::quantum::QuboProblem;
use std::collections::HashMap;

/// A condition encoded as a QUBO (see the module documentation).
#[derive(Debug, Clone)]
pub struct ConditionQubo {
    problem: QuboProblem,
    offset: f64,
    atoms: Vec<Condition>,
    output_var: Option<usize>,
}

impl ConditionQubo {
    /// Encodes `condition`.
    ///
    /// # Errors
    ///
    /// [`QuantumError::TooDeep`] for a condition nested more than 100
    /// levels deep.
    pub fn encode(condition: &Condition) -> Result<Self, QuantumError> {
        let skeleton = Skeleton::of(condition)?;
        let num_atoms = skeleton.atoms.len();
        let mut enc = Encoder {
            next_var: num_atoms,
            terms: HashMap::new(),
            offset: 0.0,
        };
        let out = enc.encode(&skeleton.expr);
        // Root must be true: penalty 1 - out.
        enc.add(out, out, -1.0);
        enc.offset += 1.0;
        let mut problem = QuboProblem::new(enc.next_var);
        for ((i, j), v) in enc.terms {
            if v != 0.0 {
                problem.add_coefficient(i, j, v);
            }
        }
        Ok(Self {
            problem,
            offset: enc.offset,
            atoms: skeleton.atoms,
            output_var: Some(out),
        })
    }

    /// The trivially satisfied encoding of an empty conjunction: no
    /// variables, energy `0`.
    pub(crate) fn empty() -> Self {
        Self {
            problem: QuboProblem::new(0),
            offset: 0.0,
            atoms: Vec::new(),
            output_var: None,
        }
    }

    /// The QUBO. Its minimum is `-offset()` when the condition is
    /// satisfiable.
    #[must_use]
    pub fn problem(&self) -> &QuboProblem {
        &self.problem
    }

    /// Consumes the encoding and returns the QUBO.
    #[must_use]
    pub fn into_problem(self) -> QuboProblem {
        self.problem
    }

    /// The constant that the quadratic form omits: `problem().evaluate(x) +
    /// offset()` is the total penalty of `x`.
    #[must_use]
    pub fn offset(&self) -> f64 {
        self.offset
    }

    /// The atoms; atom `i` is variable `i`.
    #[must_use]
    pub fn atoms(&self) -> &[Condition] {
        &self.atoms
    }

    /// The variable that carries the value of the whole condition (`None`
    /// for the empty encoding).
    #[must_use]
    pub fn output_var(&self) -> Option<usize> {
        self.output_var
    }

    /// The total penalty of a full assignment (`problem().evaluate(x) +
    /// offset()`).
    ///
    /// # Errors
    ///
    /// [`QuantumError::InvalidInput`] when `assignment` does not have one
    /// value per variable.
    pub fn penalty(&self, assignment: &[bool]) -> Result<f64, QuantumError> {
        Ok(super::anneal::energy(&self.problem, assignment)? + self.offset)
    }
}

struct Encoder {
    next_var: usize,
    terms: HashMap<(usize, usize), f64>,
    offset: f64,
}

impl Encoder {
    fn fresh(&mut self) -> usize {
        let v = self.next_var;
        self.next_var += 1;
        v
    }

    fn add(&mut self, i: usize, j: usize, v: f64) {
        let key = if i <= j { (i, j) } else { (j, i) };
        *self.terms.entry(key).or_insert(0.0) += v;
    }

    fn encode(&mut self, expr: &BoolExpr) -> usize {
        match expr {
            BoolExpr::Atom(i) => *i,
            BoolExpr::Const(value) => {
                let z = self.fresh();
                if *value {
                    self.add(z, z, -1.0);
                    self.offset += 1.0;
                } else {
                    self.add(z, z, 1.0);
                }
                z
            }
            BoolExpr::Not(inner) => {
                let x = self.encode(inner);
                let z = self.fresh();
                self.offset += 1.0;
                self.add(x, x, -1.0);
                self.add(z, z, -1.0);
                self.add(x, z, 2.0);
                z
            }
            BoolExpr::And(a, b) => {
                let x = self.encode(a);
                let y = self.encode(b);
                let z = self.fresh();
                self.add(x, y, 1.0);
                self.add(x, z, -2.0);
                self.add(y, z, -2.0);
                self.add(z, z, 3.0);
                z
            }
            BoolExpr::Or(a, b) => {
                let x = self.encode(a);
                let y = self.encode(b);
                let z = self.fresh();
                self.add(x, x, 1.0);
                self.add(y, y, 1.0);
                self.add(z, z, 1.0);
                self.add(x, y, 1.0);
                self.add(x, z, -2.0);
                self.add(y, z, -2.0);
                z
            }
        }
    }
}
