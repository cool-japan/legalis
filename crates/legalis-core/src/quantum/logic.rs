//! The Boolean skeleton of a [`Condition`]: the shared front end of the
//! oracle compiler, the QUBO encoder and the hybrid evaluator.
//!
//! An *atom* is a maximal sub-condition that is not `And`, `Or`, `Not` or
//! `Probabilistic`: `Age`, `Income`, `Custom`, ... and also `Composite`,
//! whose weighted threshold is kept whole (its truth value is that of the
//! whole composite). Equal atoms (by `PartialEq`) share one variable.
//!
//! `Probabilistic { condition, probability, threshold }` evaluates, in
//! [`Condition::evaluate`], to `(if c { probability } else { 0.0 }) >=
//! threshold` (compared with `numeric::approx_ge`); the skeleton
//! reproduces that exactly as one of `true`, `false`, `c` or `NOT c`. A
//! `Composite` or `Probabilistic` whose parameters evaluation refuses
//! (see the variants) is [`QuantumError::InvalidInput`], never an atom
//! that could be true or false.

use super::QuantumError;
use crate::Condition;

/// The deepest nesting the compilers accept (the same bound as
/// [`Condition::evaluate`]).
pub(crate) const MAX_SKELETON_DEPTH: usize = crate::MAX_CONDITION_DEPTH;

/// A Boolean formula over numbered atoms.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BoolExpr {
    Atom(usize),
    Const(bool),
    And(Box<BoolExpr>, Box<BoolExpr>),
    Or(Box<BoolExpr>, Box<BoolExpr>),
    Not(Box<BoolExpr>),
}

impl BoolExpr {
    /// The value of the formula when atom `i` has value `atoms[i]`
    /// (missing atoms count as `false`).
    pub(crate) fn eval(&self, atoms: &[bool]) -> bool {
        match self {
            BoolExpr::Atom(i) => atoms.get(*i).copied().unwrap_or(false),
            BoolExpr::Const(b) => *b,
            BoolExpr::And(a, b) => a.eval(atoms) && b.eval(atoms),
            BoolExpr::Or(a, b) => a.eval(atoms) || b.eval(atoms),
            BoolExpr::Not(a) => !a.eval(atoms),
        }
    }
}

/// A condition split into its atoms and its Boolean skeleton.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Skeleton {
    pub(crate) atoms: Vec<Condition>,
    pub(crate) expr: BoolExpr,
}

impl Skeleton {
    /// Splits `condition`.
    ///
    /// # Errors
    ///
    /// [`QuantumError::TooDeep`] beyond [`MAX_SKELETON_DEPTH`] levels.
    pub(crate) fn of(condition: &Condition) -> Result<Self, QuantumError> {
        let mut atoms = Vec::new();
        let expr = build(condition, &mut atoms, 0)?;
        Ok(Self { atoms, expr })
    }
}

fn atom_index(atoms: &mut Vec<Condition>, c: &Condition) -> usize {
    if let Some(i) = atoms.iter().position(|a| a == c) {
        i
    } else {
        atoms.push(c.clone());
        atoms.len() - 1
    }
}

fn build(
    c: &Condition,
    atoms: &mut Vec<Condition>,
    depth: usize,
) -> Result<BoolExpr, QuantumError> {
    if depth > MAX_SKELETON_DEPTH {
        return Err(QuantumError::TooDeep {
            max_depth: MAX_SKELETON_DEPTH,
        });
    }
    Ok(match c {
        Condition::And(a, b) => BoolExpr::And(
            Box::new(build(a, atoms, depth + 1)?),
            Box::new(build(b, atoms, depth + 1)?),
        ),
        Condition::Or(a, b) => BoolExpr::Or(
            Box::new(build(a, atoms, depth + 1)?),
            Box::new(build(b, atoms, depth + 1)?),
        ),
        Condition::Not(a) => BoolExpr::Not(Box::new(build(a, atoms, depth + 1)?)),
        Condition::Probabilistic {
            condition,
            probability,
            threshold,
        } => {
            crate::simple_eval::validate_probabilistic(*probability, *threshold)
                .map_err(QuantumError::InvalidInput)?;
            // The operand counts against the limit even where the
            // parameters decide the value, as it does for
            // `Condition::evaluate`, which evaluates it.
            if c.exceeds_nesting(MAX_SKELETON_DEPTH - depth) {
                return Err(QuantumError::TooDeep {
                    max_depth: MAX_SKELETON_DEPTH,
                });
            }
            let when_true = crate::simple_eval::probabilistic_holds(true, *probability, *threshold);
            let when_false =
                crate::simple_eval::probabilistic_holds(false, *probability, *threshold);
            match (when_true, when_false) {
                (true, true) => BoolExpr::Const(true),
                (false, false) => BoolExpr::Const(false),
                (true, false) => build(condition, atoms, depth + 1)?,
                (false, true) => BoolExpr::Not(Box::new(build(condition, atoms, depth + 1)?)),
            }
        }
        Condition::Composite {
            conditions,
            threshold,
        } => {
            crate::simple_eval::validate_composite(conditions, *threshold)
                .map_err(QuantumError::InvalidInput)?;
            // The atom is evaluated whole: it must fit in the limit counted
            // from the root.
            if c.exceeds_nesting(MAX_SKELETON_DEPTH - depth) {
                return Err(QuantumError::TooDeep {
                    max_depth: MAX_SKELETON_DEPTH,
                });
            }
            BoolExpr::Atom(atom_index(atoms, c))
        }
        other => BoolExpr::Atom(atom_index(atoms, other)),
    })
}
