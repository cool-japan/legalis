//! The disapplication problem as OxiZ terms, and one solver call.
//!
//! One 0/1 integer per rule that applies ("kept"), `kept_a + kept_b <= 1`
//! for every two rules with opposite effects, and lower bounds on the
//! number of kept rules of a stratum. Nothing here is trusted: every model
//! is checked again in Rust by [`ZeroOne::admits`] before it is used.

use oxiz_core::ast::{TermId, TermKind, TermManager};
use oxiz_solver::{Solver, SolverResult};

use crate::smt::SmtLimits;

/// A problem over `rules` 0/1 variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ZeroOne {
    /// The number of variables.
    pub(crate) rules: usize,
    /// Pairs that may not both be kept.
    pub(crate) edges: Vec<(usize, usize)>,
    /// At least `.1` of the variables in `.0` are kept.
    pub(crate) at_least: Vec<(Vec<usize>, usize)>,
    /// Variables with a fixed value.
    pub(crate) fixed: Vec<(usize, bool)>,
}

/// What one call answered, before anything is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Raw {
    /// `sat`, with a value per variable (`None` where the solver left it
    /// open).
    Sat(Vec<Option<bool>>),
    /// `unsat`.
    Unsat,
    /// `unknown`.
    Unknown,
    /// The problem could not be given to the solver, or the model could
    /// not be read.
    Broken(String),
}

impl ZeroOne {
    /// Whether `kept` meets every constraint.
    pub(crate) fn admits(&self, kept: &[bool]) -> bool {
        if kept.len() != self.rules {
            return false;
        }
        let get = |i: usize| kept.get(i).copied().unwrap_or(false);
        self.edges.iter().all(|(a, b)| !(get(*a) && get(*b)))
            && self
                .at_least
                .iter()
                .all(|(vars, k)| vars.iter().filter(|v| get(**v)).count() >= *k)
            && self.fixed.iter().all(|(v, value)| get(*v) == *value)
    }

    fn check_indices(&self) -> Result<(), String> {
        let inside = |v: &usize| *v < self.rules;
        let ok = self.edges.iter().all(|(a, b)| inside(a) && inside(b))
            && self
                .at_least
                .iter()
                .all(|(vars, _)| vars.iter().all(inside))
            && self.fixed.iter().all(|(v, _)| inside(v));
        if ok {
            Ok(())
        } else {
            Err("a constraint names a rule outside the problem".to_string())
        }
    }
}

fn int(tm: &mut TermManager, n: usize) -> Result<TermId, String> {
    let n = i128::try_from(n).map_err(|_| "a count beyond i128".to_string())?;
    Ok(tm.mk_int(n))
}

/// One fresh solver with logic `ALL` and the limits of the engine, one
/// check.
pub(crate) fn solve(problem: &ZeroOne, limits: &SmtLimits) -> Raw {
    match run(problem, limits) {
        Ok(raw) => raw,
        Err(detail) => Raw::Broken(detail),
    }
}

fn run(problem: &ZeroOne, limits: &SmtLimits) -> Result<Raw, String> {
    problem.check_indices()?;
    let mut tm = TermManager::new();
    let int_sort = tm.sorts.int_sort;
    let vars: Vec<TermId> = (0..problem.rules)
        .map(|i| tm.mk_var(&format!("k{i}"), int_sort))
        .collect();
    let var = |i: usize| {
        vars.get(i)
            .copied()
            .ok_or_else(|| "a rule out of range".to_string())
    };
    let mut solver = Solver::new();
    solver.set_logic("ALL");
    solver.set_timeout(limits.timeout());
    if limits.conflicts() > 0 {
        solver.set_conflict_limit(limits.conflicts());
    }
    if limits.decisions() > 0 {
        solver.set_decision_limit(limits.decisions());
    }
    let (zero, one) = (int(&mut tm, 0)?, int(&mut tm, 1)?);
    for x in &vars {
        let lo = tm.mk_ge(*x, zero);
        solver.assert(lo, &mut tm);
        let hi = tm.mk_le(*x, one);
        solver.assert(hi, &mut tm);
    }
    for (a, b) in &problem.edges {
        let sum = tm.mk_add([var(*a)?, var(*b)?]);
        let t = tm.mk_le(sum, one);
        solver.assert(t, &mut tm);
    }
    for (members, k) in &problem.at_least {
        if *k == 0 {
            continue;
        }
        let parts = members
            .iter()
            .map(|m| var(*m))
            .collect::<Result<Vec<_>, _>>()?;
        let sum = match parts.as_slice() {
            [one_var] => *one_var,
            _ => tm.mk_add(parts),
        };
        let bound = int(&mut tm, *k)?;
        let t = tm.mk_ge(sum, bound);
        solver.assert(t, &mut tm);
    }
    for (v, value) in &problem.fixed {
        let x = var(*v)?;
        let t = tm.mk_eq(x, if *value { one } else { zero });
        solver.assert(t, &mut tm);
    }
    match solver.check(&mut tm) {
        SolverResult::Unsat => Ok(Raw::Unsat),
        SolverResult::Unknown => Ok(Raw::Unknown),
        SolverResult::Sat => {
            let Some(model) = solver.model().cloned() else {
                // Nothing needed deciding: every value is open.
                return Ok(Raw::Sat(vec![None; problem.rules]));
            };
            let mut values = Vec::with_capacity(vars.len());
            for x in &vars {
                let v = model.eval(*x, &mut tm);
                let value = match tm.get(v).map(|t| &t.kind) {
                    Some(TermKind::IntConst(n)) => match i128::try_from(n) {
                        Ok(0) => Some(false),
                        Ok(1) => Some(true),
                        _ => return Err(format!("a kept value outside 0..=1: {n}")),
                    },
                    Some(TermKind::Var(_)) => None,
                    other => return Err(format!("a value that is not a constant: {other:?}")),
                };
                values.push(value);
            }
            Ok(Raw::Sat(values))
        }
    }
}
