//! Statutes as QUBO problems, solved by seeded simulated annealing.
//!
//! The applicability condition of a statute (see
//! [`applicability_condition`]) is encoded by legalis-core's
//! [`ConditionQubo`]: one binary variable per atom, one auxiliary variable
//! per `And` / `Or` / `Not` node tied to its operands by a quadratic penalty
//! (Rosenberg's reduction), and a penalty on the root being false. The
//! energy plus [`StatuteQubo::offset`] is 0 exactly on the assignments that
//! satisfy the Boolean skeleton and at least 1 on all others.
//!
//! As for the Grover search, atoms are independent bits in the encoding, so
//! an assignment of energy 0 is checked against the meaning of its atoms
//! with the exact classical decider ([`crate::checks::logic::can_apply`]);
//! an unrealisable one is excluded by conjoining its negation and the
//! problem is encoded and annealed again. Annealing is a heuristic: an
//! energy above 0 means only that no satisfying assignment was found.

use super::grover::{Literal, SearchVerdict, applicability_condition};
use super::{AnnealingResult, QUBOProblem, QuantumAnnealer};
use crate::checks::logic::{Decision, can_apply};
use crate::error::VerifierError;
use legalis_core::quantum::{ConditionQubo, QuantumError};
use legalis_core::sim_rng::SimRng;
use legalis_core::{Condition, Statute};
use std::collections::HashMap;

/// A statute's applicability condition as a QUBO.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct StatuteQubo {
    /// The problem; variable `i < atoms.len()` is atom `i`.
    pub problem: QUBOProblem,
    /// The constant omitted from the quadratic form: `energy + offset` is the
    /// total penalty (0 exactly for satisfying assignments).
    pub offset: f64,
    /// The atoms.
    pub atoms: Vec<Condition>,
}

/// The outcome of [`anneal_statute`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AnnealingCheck {
    /// What the annealing established (checked classically).
    pub verdict: SearchVerdict,
    /// The annealing result of the last problem solved.
    pub result: AnnealingResult,
    /// Spurious assignments excluded.
    pub refinements: usize,
}

fn quantum_error(err: QuantumError) -> VerifierError {
    VerifierError::invalid_input(err.to_string())
}

/// Encodes `condition` (`None`: always true, no variables).
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] for a condition nested too deeply.
pub fn encode_condition(
    condition: Option<&Condition>,
    name: &str,
) -> Result<StatuteQubo, VerifierError> {
    let Some(condition) = condition else {
        return Ok(StatuteQubo {
            problem: QUBOProblem::new(0, name.to_string()),
            offset: 0.0,
            atoms: Vec::new(),
        });
    };
    let encoded = ConditionQubo::encode(condition).map_err(quantum_error)?;
    let core = encoded.problem();
    let mut sums: HashMap<(usize, usize), f64> = HashMap::new();
    for ((i, j), v) in &core.q_matrix {
        *sums.entry(((*i).min(*j), (*i).max(*j))).or_insert(0.0) += v;
    }
    let mut problem = QUBOProblem::new(core.num_vars, name.to_string());
    problem.metadata.problem_type = "SAT (penalty QUBO)".to_string();
    for ((i, j), v) in sums {
        if v != 0.0 {
            problem.add_coefficient(i, j, v);
        }
    }
    Ok(StatuteQubo {
        problem,
        offset: encoded.offset(),
        atoms: encoded.atoms().to_vec(),
    })
}

/// Encodes the applicability condition of `statute` (see the module
/// documentation).
///
/// # Errors
///
/// As for [`encode_condition`].
pub fn statute_qubo(statute: &Statute) -> Result<StatuteQubo, VerifierError> {
    let mut qubo = encode_condition(
        applicability_condition(statute).as_ref(),
        &format!("statute_{}", statute.id),
    )?;
    qubo.problem.metadata.statute_id = Some(statute.id.clone());
    Ok(qubo)
}

/// Anneals `statute`'s QUBO with `annealer`, checks a zero-penalty
/// assignment classically and refines at most `max_refinements` times (see
/// the module documentation).
///
/// # Errors
///
/// As for [`statute_qubo`] and [`QuantumAnnealer::try_solve_with`].
pub fn anneal_statute(
    statute: &Statute,
    annealer: &QuantumAnnealer,
    max_refinements: usize,
    rng: &mut SimRng,
) -> Result<AnnealingCheck, VerifierError> {
    let mut condition = applicability_condition(statute);
    let mut refinements = 0usize;
    loop {
        let mut qubo = encode_condition(condition.as_ref(), &format!("statute_{}", statute.id))?;
        qubo.problem.metadata.statute_id = Some(statute.id.clone());
        let result = annealer.try_solve_with(&qubo.problem, rng)?;
        let done = |verdict: SearchVerdict, refinements: usize, result: AnnealingResult| {
            Ok(AnnealingCheck {
                verdict,
                result,
                refinements,
            })
        };
        // Penalties are integers: anything below 1/2 is zero.
        if result.energy + qubo.offset >= 0.5 {
            return done(SearchVerdict::NoneFound, refinements, result);
        }
        let literals: Vec<Literal> = qubo
            .atoms
            .iter()
            .enumerate()
            .map(|(i, atom)| {
                (
                    atom.clone(),
                    result.solution.get(i).copied().unwrap_or(false),
                )
            })
            .collect();
        let mut extended = statute.clone();
        extended
            .preconditions
            .extend(literals.iter().map(|(atom, value)| literal(atom, *value)));
        match can_apply(&extended) {
            Decision::Yes { .. } => {
                return done(SearchVerdict::Witness { literals }, refinements, result);
            }
            Decision::Undecided { reason } => {
                return done(
                    SearchVerdict::Undecided {
                        reason: format!("a zero-penalty assignment could not be checked: {reason}"),
                    },
                    refinements,
                    result,
                );
            }
            Decision::No { .. } => {
                if refinements >= max_refinements {
                    return done(
                        SearchVerdict::Undecided {
                            reason: format!(
                                "{refinements} unrealisable assignments excluded; refinement limit reached"
                            ),
                        },
                        refinements,
                        result,
                    );
                }
                refinements += 1;
                let block = literals
                    .iter()
                    .map(|(atom, value)| literal(atom, *value))
                    .reduce(|a, b| Condition::And(Box::new(a), Box::new(b)));
                if let (Some(current), Some(block)) = (condition.take(), block) {
                    condition = Some(Condition::And(
                        Box::new(current),
                        Box::new(Condition::Not(Box::new(block))),
                    ));
                } else {
                    // No atoms: nothing left to exclude.
                    return done(SearchVerdict::NoneFound, refinements, result);
                }
            }
        }
    }
}

fn literal(atom: &Condition, value: bool) -> Condition {
    if value {
        atom.clone()
    } else {
        Condition::Not(Box::new(atom.clone()))
    }
}
