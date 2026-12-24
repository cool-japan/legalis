//! The flat table as OxiZ terms, and one solver call. Runs on the worker
//! thread; nothing here is trusted beyond "the solver said so".

use std::collections::HashMap;

use legalis_core::formal::smtlib::{FlatProblem, FlatRel, FlatTerm, SmtSort};
use legalis_core::formal::{Int, Value};
use oxiz_core::ast::{TermId, TermKind, TermManager};
use oxiz_solver::{Solver, SolverResult};

use super::limits::SmtLimits;

/// What one solver call answered, before anything is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Raw {
    /// `sat`, with one value per declared constant (`None` where the
    /// solver left it open), or the reason the model could not be read.
    Sat(Result<Vec<Option<Value>>, String>),
    /// `unsat`, with the positions (in `active`) of the members the solver
    /// named in its core, when it gave one.
    Unsat(Option<Vec<usize>>),
    /// `unknown`.
    Unknown,
    /// No model after `sat`.
    NoModel,
    /// The problem could not be given to the solver.
    Broken(String),
}

/// Half of the bits of a constant written in two parts.
const HALF: i128 = 1 << 32;

/// A declared integer whose range does not fit in 64-bit constants
/// (income up to `u64::MAX`, a timestamp from `i64::MIN`), written as
/// `x = base + hi * 2^32 + lo` with `0 <= hi, lo < 2^32` and
/// `hi * 2^32 + lo <= span`. OxiZ 0.3.4 answers `unknown` to any problem
/// with an integer of magnitude `2^63` or more; in this form every
/// constant it sees is below `2^32`, and the range is asserted exactly.
#[derive(Clone, Copy)]
struct Wide {
    base: i128,
    span: i128,
    hi: TermId,
    lo: TermId,
}

#[derive(Clone, Copy)]
enum Var {
    Plain(TermId),
    Wide(Wide),
}

/// `hi * 2^32 + lo <= d` for `0 <= d < 2^64`.
fn lex_le(tm: &mut TermManager, w: &Wide, d: i128) -> TermId {
    let (dh, dl) = (tm.mk_int(d >> 32), tm.mk_int(d & (HALF - 1)));
    let same = tm.mk_eq(w.hi, dh);
    let low = tm.mk_le(w.lo, dl);
    let tie = tm.mk_and([same, low]);
    if d >> 32 == 0 {
        return tie;
    }
    let below = tm.mk_int((d >> 32) - 1);
    let less = tm.mk_le(w.hi, below);
    tm.mk_or([less, tie])
}

/// `hi * 2^32 + lo >= d` for `0 <= d < 2^64`.
fn lex_ge(tm: &mut TermManager, w: &Wide, d: i128) -> TermId {
    let (dh, dl) = (tm.mk_int(d >> 32), tm.mk_int(d & (HALF - 1)));
    let same = tm.mk_eq(w.hi, dh);
    let high = tm.mk_ge(w.lo, dl);
    let tie = tm.mk_and([same, high]);
    let above = tm.mk_int((d >> 32) + 1);
    let more = tm.mk_ge(w.hi, above);
    tm.mk_or([more, tie])
}

/// `a * x rel b` for a wide `x`, exactly, with constants below `2^32`.
fn wide_atom(tm: &mut TermManager, w: &Wide, a: i128, rel: FlatRel, b: i128) -> TermId {
    if a == 0 {
        return if (rel == FlatRel::Le && 0 <= b) || (rel == FlatRel::Eq && b == 0) {
            tm.mk_true()
        } else {
            tm.mk_false()
        };
    }
    match rel {
        FlatRel::Le if a > 0 => {
            // x <= floor(b / a), that is y <= floor(b / a) - base.
            let d = b.div_euclid(a) - w.base;
            if d < 0 {
                tm.mk_false()
            } else if d >= w.span {
                tm.mk_true()
            } else {
                lex_le(tm, w, d)
            }
        }
        FlatRel::Le => {
            // a < 0: x >= ceil(b / a) = -floor(b / -a).
            let d = -b.div_euclid(-a) - w.base;
            if d <= 0 {
                tm.mk_true()
            } else if d > w.span {
                tm.mk_false()
            } else {
                lex_ge(tm, w, d)
            }
        }
        _ => {
            if b.rem_euclid(a) != 0 {
                return tm.mk_false();
            }
            let d = b / a - w.base;
            if d < 0 || d > w.span {
                return tm.mk_false();
            }
            let (dh, dl) = (tm.mk_int(d >> 32), tm.mk_int(d & (HALF - 1)));
            let high = tm.mk_eq(w.hi, dh);
            let low = tm.mk_eq(w.lo, dl);
            tm.mk_and([high, low])
        }
    }
}

/// The declarations written in two halves: integers whose range has a
/// bound beyond 64-bit constants and that occur only alone in linear
/// atoms (an atom over several facts keeps the plain form).
fn wide_declarations(problem: &FlatProblem) -> Vec<Option<(i128, i128)>> {
    let mut wide: Vec<Option<(i128, i128)>> = problem
        .declarations()
        .iter()
        .map(|d| match (d.sort(), d.range()) {
            (SmtSort::Int, Some((lo, hi)))
                if d.omits_bounds() && hi.get() - lo.get() < HALF * HALF =>
            {
                Some((lo.get(), hi.get() - lo.get()))
            }
            _ => None,
        })
        .collect();
    for term in problem.terms() {
        let shared: Vec<usize> = match term {
            FlatTerm::Linear { terms, .. } if terms.len() > 1 => {
                terms.iter().map(|(v, _)| v.index()).collect()
            }
            FlatTerm::Var(v) | FlatTerm::Code { var: v, .. } => vec![v.index()],
            _ => Vec::new(),
        };
        for v in shared {
            if let Some(slot) = wide.get_mut(v) {
                *slot = None;
            }
        }
    }
    wide
}

/// The terms of every declaration and node of `problem`, built in table
/// order (nothing recurses).
fn terms(problem: &FlatProblem, tm: &mut TermManager) -> Result<(Vec<Var>, Vec<TermId>), String> {
    let (int, boolean) = (tm.sorts.int_sort, tm.sorts.bool_sort);
    let wide = wide_declarations(problem);
    let vars: Vec<Var> = problem
        .declarations()
        .iter()
        .enumerate()
        .map(|(i, d)| match wide.get(i).copied().flatten() {
            Some((base, span)) => Var::Wide(Wide {
                base,
                span,
                hi: tm.mk_var(&format!("x{i}h"), int),
                lo: tm.mk_var(&format!("x{i}l"), int),
            }),
            None => {
                let sort = match d.sort() {
                    SmtSort::Bool => boolean,
                    _ => int,
                };
                Var::Plain(tm.mk_var(&format!("x{i}"), sort))
            }
        })
        .collect();
    let mut nodes: Vec<TermId> = Vec::with_capacity(problem.terms().len());
    let var = |v: usize| match vars.get(v) {
        Some(Var::Plain(x)) => Ok(*x),
        Some(Var::Wide(_)) => Err("a constant written in halves used whole".to_string()),
        None => Err("a constant out of range".to_string()),
    };
    for term in problem.terms() {
        let node = |n: usize| nodes.get(n).copied().ok_or("a node out of range");
        let t = match term {
            FlatTerm::True => tm.mk_true(),
            FlatTerm::False => tm.mk_false(),
            FlatTerm::Var(v) => var(v.index())?,
            FlatTerm::Code { var: v, code } => {
                let c = tm.mk_int(i128::from(*code));
                let x = var(v.index())?;
                tm.mk_eq(x, c)
            }
            FlatTerm::Linear { terms, rel, bound } => {
                if let [(v, c)] = terms.as_slice()
                    && let Some(Var::Wide(w)) = vars.get(v.index())
                {
                    nodes.push(wide_atom(tm, w, c.get(), *rel, bound.get()));
                    continue;
                }
                let mut parts = Vec::with_capacity(terms.len());
                for (v, c) in terms {
                    let x = var(v.index())?;
                    if c.get() == 1 {
                        parts.push(x);
                    } else {
                        let k = tm.mk_int(c.get());
                        parts.push(tm.mk_mul([k, x]));
                    }
                }
                let sum = match parts.as_slice() {
                    [one] => *one,
                    _ => tm.mk_add(parts),
                };
                let b = tm.mk_int(bound.get());
                match rel {
                    FlatRel::Le => tm.mk_le(sum, b),
                    _ => tm.mk_eq(sum, b),
                }
            }
            FlatTerm::Not(a) => {
                let a = node(a.index())?;
                tm.mk_not(a)
            }
            FlatTerm::And(items) | FlatTerm::Or(items) => {
                let args = items
                    .iter()
                    .map(|i| node(i.index()))
                    .collect::<Result<Vec<_>, _>>()?;
                if matches!(term, FlatTerm::And(_)) {
                    tm.mk_and(args)
                } else {
                    tm.mk_or(args)
                }
            }
            _ => return Err("a node this back end does not know".to_string()),
        };
        nodes.push(t);
    }
    Ok((vars, nodes))
}

/// The range of each declared constant, as axioms.
fn bounds(problem: &FlatProblem, vars: &[Var], tm: &mut TermManager) -> Vec<TermId> {
    let mut out = Vec::new();
    for (d, x) in problem.declarations().iter().zip(vars) {
        match x {
            Var::Plain(x) => {
                if let Some(lo) = d.lower() {
                    let k = tm.mk_int(lo.get());
                    out.push(tm.mk_ge(*x, k));
                }
                if let Some(hi) = d.upper() {
                    let k = tm.mk_int(hi.get());
                    out.push(tm.mk_le(*x, k));
                }
            }
            Var::Wide(w) => {
                let (zero, top) = (tm.mk_int(0), tm.mk_int(HALF - 1));
                for half in [w.hi, w.lo] {
                    out.push(tm.mk_ge(half, zero));
                    out.push(tm.mk_le(half, top));
                }
                if w.span < HALF * HALF - 1 {
                    out.push(lex_le(tm, w, w.span));
                }
            }
        }
    }
    out
}

/// The value of a declared constant in the model.
fn value_of(
    model: &oxiz_solver::Model,
    x: &Var,
    sort: SmtSort,
    tm: &mut TermManager,
) -> Result<Option<Value>, String> {
    match x {
        Var::Plain(x) => read(model, *x, sort, tm),
        Var::Wide(w) => {
            let half = |t: TermId, tm: &mut TermManager| match read(model, t, SmtSort::Int, tm)? {
                Some(Value::Int(n)) => Ok(Some(n.get())),
                None => Ok(None),
                Some(other) => Err(format!("a half that is not an integer: {other:?}")),
            };
            let (hi, lo) = (half(w.hi, tm)?, half(w.lo, tm)?);
            if hi.is_none() && lo.is_none() {
                return Ok(None);
            }
            // A half the solver left open can be anything; 0 is in range.
            let y = hi.unwrap_or(0) * HALF + lo.unwrap_or(0);
            Ok(Some(Value::Int(Int::new(w.base + y))))
        }
    }
}

/// The value of constant `x` in the model, `Ok(None)` when the solver
/// left it open (the model evaluates it to itself).
fn read(
    model: &oxiz_solver::Model,
    x: TermId,
    sort: SmtSort,
    tm: &mut TermManager,
) -> Result<Option<Value>, String> {
    let v = model.eval(x, tm);
    match (tm.get(v).map(|t| &t.kind), sort) {
        (Some(TermKind::True), SmtSort::Bool) => Ok(Some(Value::Bool(true))),
        (Some(TermKind::False), SmtSort::Bool) => Ok(Some(Value::Bool(false))),
        (Some(TermKind::IntConst(n)), SmtSort::Int) => i128::try_from(n)
            .map(|n| Some(Value::Int(Int::new(n))))
            .map_err(|_| "an integer beyond i128".to_string()),
        (Some(TermKind::Var(_)), _) => Ok(None),
        (other, _) => Err(format!("a value that is not a constant: {other:?}")),
    }
}

/// One fresh solver, the axioms unnamed, the `active` members named, one
/// check.
pub(crate) fn solve(problem: &FlatProblem, active: &[usize], limits: &SmtLimits) -> Raw {
    let mut tm = TermManager::new();
    let (vars, nodes) = match terms(problem, &mut tm) {
        Ok(t) => t,
        Err(detail) => return Raw::Broken(detail),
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
    solver.set_produce_unsat_cores(true);
    for t in bounds(problem, &vars, &mut tm) {
        solver.assert(t, &mut tm);
    }
    for a in problem.axioms() {
        if let Some(t) = nodes.get(a.node().index()) {
            solver.assert(*t, &mut tm);
        }
    }
    // The solver's core indices count every assertion; this map knows
    // which of them are members, and which member.
    let mut named: HashMap<u32, usize> = HashMap::new();
    for (position, m) in active.iter().enumerate() {
        let Some(member) = problem.members().get(*m) else {
            return Raw::Broken(format!("no member {m}"));
        };
        let Some(t) = nodes.get(member.node().index()) else {
            return Raw::Broken(format!("member {m} out of range"));
        };
        let index = u32::try_from(solver.num_assertions()).unwrap_or(u32::MAX);
        named.insert(index, position);
        solver.assert_named(*t, &format!("m{m}"), &mut tm);
    }
    match solver.check(&mut tm) {
        SolverResult::Unsat => Raw::Unsat(solver.get_unsat_core().map(|core| {
            let mut members: Vec<usize> = core
                .indices
                .iter()
                .filter_map(|i| named.get(i).copied())
                .collect();
            members.sort_unstable();
            members.dedup();
            members
        })),
        SolverResult::Unknown => Raw::Unknown,
        SolverResult::Sat => {
            let Some(model) = solver.model().cloned() else {
                // OxiZ gives no model when nothing needed deciding (no
                // member left, or every assertion folded). Every constant
                // is then open; the candidate is the empty case, which is
                // checked like any model. With nothing declared there is
                // nothing a model could have said.
                if problem.declarations().is_empty() || problem.members().is_empty() {
                    return Raw::Sat(Ok(vec![None; problem.declarations().len()]));
                }
                return Raw::NoModel;
            };
            let values = problem
                .declarations()
                .iter()
                .zip(&vars)
                .map(|(d, x)| value_of(&model, x, d.sort(), &mut tm))
                .collect::<Result<Vec<_>, _>>();
            Raw::Sat(values)
        }
    }
}
