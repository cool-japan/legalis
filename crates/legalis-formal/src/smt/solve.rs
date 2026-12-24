//! The guarded solve: one question to a fresh solver, and what is done
//! with its answer before anything is believed.

use legalis_core::formal::smtlib::{FlatProblem, FlatVar};
use legalis_core::formal::{
    Assignment, CaseContext, FormalError, FormalSpec, Origin, Value, eval, to_context,
};

use super::answer::UnknownReason;
use super::encode::{self, Raw};
use super::engine::SmtEngine;

/// A model that passed every check: the case built from it showed what
/// was asked when the evaluator ran on it.
#[derive(Debug, Clone)]
pub(crate) struct Accepted {
    pub(crate) assignment: Assignment,
    pub(crate) case: CaseContext,
    pub(crate) defaulted: usize,
}

/// The answer of one guarded solve.
#[derive(Debug, Clone)]
pub(crate) enum Solved {
    Sat(Accepted),
    /// The solver said unsat; the positions (in the active list) of the
    /// members it named, when it named any.
    Unsat(Option<Vec<usize>>),
    Unknown(UnknownReason),
}

/// What every solve needs besides the problem.
pub(crate) struct Ground<'a> {
    pub(crate) engine: &'a SmtEngine,
    pub(crate) spec: &'a FormalSpec,
    pub(crate) baseline: &'a Assignment,
}

/// Why a model was not accepted.
enum Rejection {
    /// Another model may do: no case has these facts, or a value is
    /// outside a bound that was left out of the problem.
    Retry(String),
    /// Not believed, and asking again would not help.
    Final(UnknownReason),
}

fn encoding(e: &FormalError) -> Rejection {
    Rejection::Final(UnknownReason::Encoding {
        detail: e.to_string(),
    })
}

/// The checks, in order: the problem's own bounds, axioms and members;
/// the specification's evaluator and domain formulas; a real case; the
/// ordinary evaluator through `replay`.
fn accept(
    ground: &Ground<'_>,
    problem: &FlatProblem,
    active: &[usize],
    values: &[Option<Value>],
    replay: &dyn Fn(&CaseContext) -> Result<(), String>,
) -> Result<Accepted, Rejection> {
    let mut assignment = ground.baseline.clone();
    let defaulted = problem
        .apply(&mut assignment, values)
        .map_err(|e| encoding(&e))?;
    let full = problem.values_of(&assignment).map_err(|e| encoding(&e))?;
    if !problem.admits(&full).map_err(|e| encoding(&e))? {
        return Err(Rejection::Final(UnknownReason::ModelRejected {
            detail: "the model violates a bound or an axiom of the problem".to_string(),
        }));
    }
    let nodes = problem.evaluate(&full).map_err(|e| encoding(&e))?;
    for m in active {
        let member = problem.members().get(*m).ok_or_else(|| {
            Rejection::Final(UnknownReason::Encoding {
                detail: format!("no member {m}"),
            })
        })?;
        if nodes.get(member.node().index()) != Some(&true) {
            return Err(Rejection::Final(UnknownReason::ModelRejected {
                detail: format!("member {:?} is false in the model", member.name()),
            }));
        }
    }
    let evaluation = match eval(ground.spec, &assignment) {
        Ok(e) => e,
        // A value outside the real bound of its fact (a bound beyond 2^63
        // is not given to the solver): another model may do.
        Err(FormalError::BadAssignment { detail }) => return Err(Rejection::Retry(detail)),
        Err(e) => return Err(encoding(&e)),
    };
    if !evaluation.domain_holds() {
        return Err(Rejection::Final(UnknownReason::ModelRejected {
            detail: format!(
                "the model violates domain formulas {:?} of the specification",
                evaluation.violated_domain()
            ),
        }));
    }
    let case = match to_context(ground.spec, &assignment) {
        Ok(c) => c,
        Err(FormalError::Unrealizable { fact, detail }) => {
            return Err(Rejection::Retry(format!("{fact}: {detail}")));
        }
        Err(e) => return Err(encoding(&e)),
    };
    replay(&case).map_err(|detail| Rejection::Final(UnknownReason::ReplayFailed { detail }))?;
    Ok(Accepted {
        assignment,
        case,
        defaulted,
    })
}

/// The constants a blocking clause names: those read from the text of an
/// attribute (where realizing a case can fail), or all of them.
fn blocked_values(
    spec: &FormalSpec,
    problem: &FlatProblem,
    values: &[Option<Value>],
) -> Vec<(FlatVar, Value)> {
    let textual = |i: usize| {
        problem
            .declarations()
            .get(i)
            .and_then(|d| spec.schema().get(d.fact()))
            .is_some_and(|f| {
                matches!(
                    f.origin(),
                    Origin::AttributePresent { .. }
                        | Origin::AttributeSymbol { .. }
                        | Origin::AttributeMatches { .. }
                        | Origin::NumberKnown { .. }
                        | Origin::NumberCell { .. }
                        | Origin::NumberInteger { .. }
                )
            })
    };
    let all: Vec<(FlatVar, Value)> = values
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let index = u32::try_from(i).ok()?;
            v.map(|v| (FlatVar::new(index), v))
        })
        .collect();
    let some: Vec<(FlatVar, Value)> = all
        .iter()
        .filter(|(v, _)| textual(v.index()))
        .copied()
        .collect();
    if some.is_empty() { all } else { some }
}

/// Asks a fresh solver whether the `active` members of `problem` have a
/// solution, and checks a model before calling it one. Returns the answer
/// and the number of solver calls.
pub(crate) fn solve(
    ground: &Ground<'_>,
    problem: &FlatProblem,
    active: &[usize],
    replay: &dyn Fn(&CaseContext) -> Result<(), String>,
) -> (Solved, usize) {
    let limits = ground.engine.limits();
    let slice = problem.slice();
    if slice.nodes() > limits.max_nodes() {
        return (
            Solved::Unknown(UnknownReason::TooLarge {
                nodes: slice.nodes(),
                limit: limits.max_nodes(),
            }),
            0,
        );
    }
    if slice.height() > limits.max_height() {
        return (
            Solved::Unknown(UnknownReason::TooTall {
                height: slice.height(),
                limit: limits.max_height(),
            }),
            0,
        );
    }
    let mut current = problem.clone();
    let mut blocked: Option<String> = None;
    let mut solves = 0;
    loop {
        let (p, act, l) = (current.clone(), active.to_vec(), limits.clone());
        let raw = ground.engine.guarded(move || encode::solve(&p, &act, &l));
        solves += 1;
        let values = match raw {
            Err(reason) => return (Solved::Unknown(reason), solves),
            Ok(Raw::Unknown) => return (Solved::Unknown(UnknownReason::Solver), solves),
            Ok(Raw::NoModel) => return (Solved::Unknown(UnknownReason::NoModel), solves),
            Ok(Raw::Broken(detail)) => {
                return (Solved::Unknown(UnknownReason::Encoding { detail }), solves);
            }
            Ok(Raw::Sat(Err(detail))) => {
                return (
                    Solved::Unknown(UnknownReason::ModelUnreadable { detail }),
                    solves,
                );
            }
            Ok(Raw::Unsat(core)) => {
                // After a model was excluded, "unsat" says nothing about the
                // question: the excluded models may have been the only ones.
                return match blocked {
                    Some(detail) => (
                        Solved::Unknown(UnknownReason::Unrealizable { detail }),
                        solves,
                    ),
                    None => (Solved::Unsat(core), solves),
                };
            }
            Ok(Raw::Sat(Ok(values))) => values,
        };
        match accept(ground, &current, active, &values, replay) {
            Ok(accepted) => return (Solved::Sat(accepted), solves),
            Err(Rejection::Final(reason)) => return (Solved::Unknown(reason), solves),
            Err(Rejection::Retry(detail)) => {
                if solves > limits.max_retries() {
                    return (
                        Solved::Unknown(UnknownReason::Unrealizable { detail }),
                        solves,
                    );
                }
                let block = blocked_values(ground.spec, &current, &values);
                match current.blocking(&block) {
                    Ok(next) if !block.is_empty() => current = next,
                    _ => {
                        return (
                            Solved::Unknown(UnknownReason::Unrealizable { detail }),
                            solves,
                        );
                    }
                }
                blocked = Some(detail);
            }
        }
    }
}
