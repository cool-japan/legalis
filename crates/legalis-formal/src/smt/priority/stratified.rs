//! The stratified loop: the smallest set of rules to set aside, stratum
//! by stratum, every solver call guarded and every model checked.
//!
//! For the top stratum first, the loop asks for more kept rules than the
//! best set found so far until the solver says no; that best is then
//! pinned as a constraint and the next stratum is optimised. When all
//! strata are pinned, each rule is probed: is there a best set with the
//! opposite choice for it? A model found by any call is checked in Rust
//! (bounds, opposite pairs, pins) before it counts; "no better set" and
//! "no best set with the other choice" are the solver's word.

use crate::smt::{SmtEngine, UnknownReason};

use super::answer::StallCause;
use super::encode::{self, Raw, ZeroOne};

/// A group of rules connected by conflicts, in local numbering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Component {
    /// The number of rules.
    pub(crate) rules: usize,
    /// The pairs with opposite effects.
    pub(crate) edges: Vec<(usize, usize)>,
    /// The strata, the highest first; every rule in exactly one.
    pub(crate) strata: Vec<Vec<usize>>,
}

/// The lexicographic optimum of a component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Optimum {
    /// The best number of kept rules per stratum.
    pub(crate) best: Vec<usize>,
    /// One best set, checked.
    pub(crate) kept: Vec<bool>,
    /// For each rule: kept by every best set, dropped by every best set,
    /// or neither (shown by two checked best sets).
    pub(crate) forced: Vec<Option<bool>>,
}

/// Where the loop stopped without an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Halt {
    /// While optimising a stratum.
    Stratum {
        stratum: usize,
        lower: usize,
        upper: usize,
        cause: StallCause,
    },
    /// While probing whether the choice for a rule is forced.
    Probe { rule: usize, cause: StallCause },
}

/// The solver calls a question may still make, shared by its components.
#[derive(Debug)]
pub(crate) struct Budget {
    left: usize,
    used: usize,
}

impl Budget {
    pub(crate) fn new(solves: usize) -> Self {
        Self {
            left: solves,
            used: 0,
        }
    }

    pub(crate) fn used(&self) -> usize {
        self.used
    }

    /// Counts `solves` calls made elsewhere (the derived specificity).
    pub(crate) fn charge(&mut self, solves: usize) {
        self.left = self.left.saturating_sub(solves);
        self.used = self.used.saturating_add(solves);
    }

    /// Fails when no call is left.
    pub(crate) fn check(&self) -> Result<(), StallCause> {
        if self.left == 0 {
            Err(StallCause::Budget { solves: self.used })
        } else {
            Ok(())
        }
    }

    fn take(&mut self) -> Result<(), StallCause> {
        if self.left == 0 {
            return Err(StallCause::Budget { solves: self.used });
        }
        self.left -= 1;
        self.used += 1;
        Ok(())
    }
}

/// The answer of one guarded, checked call.
enum Call {
    Sat(Vec<bool>),
    Unsat,
}

/// One guarded call; a model is completed (open values false, then true
/// if that fails) and checked against `problem` before it is returned.
fn call(engine: &SmtEngine, problem: &ZeroOne, budget: &mut Budget) -> Result<Call, StallCause> {
    budget.take()?;
    let (p, limits) = (problem.clone(), engine.limits().clone());
    let raw = engine
        .guarded(move || encode::solve(&p, &limits))
        .map_err(StallCause::Solver)?;
    match raw {
        Raw::Unsat => Ok(Call::Unsat),
        Raw::Unknown => Err(StallCause::Solver(UnknownReason::Solver)),
        Raw::Broken(detail) => Err(StallCause::Solver(UnknownReason::Encoding { detail })),
        Raw::Sat(values) => {
            let complete =
                |open: bool| -> Vec<bool> { values.iter().map(|v| v.unwrap_or(open)).collect() };
            let (low, high) = (complete(false), complete(true));
            if problem.admits(&low) {
                Ok(Call::Sat(low))
            } else if problem.admits(&high) {
                Ok(Call::Sat(high))
            } else {
                Err(StallCause::ModelRejected {
                    detail: "the model keeps two opposed rules or breaks a pinned count"
                        .to_string(),
                })
            }
        }
    }
}

/// A model that keeps more rules of a pinned stratum than its best shows
/// that an earlier "no better set" was wrong: nothing is believed then.
fn exceeds_pins(pins: &[(Vec<usize>, usize)], kept: &[bool]) -> Option<StallCause> {
    pins.iter().find_map(|(stratum, best)| {
        let n = count(stratum, kept);
        (n > *best).then(|| StallCause::Disagreement {
            detail: format!(
                "the solver reported that at most {best} rules of a stratum can be kept, \
                 then returned a set keeping {n}"
            ),
        })
    })
}

fn count(stratum: &[usize], kept: &[bool]) -> usize {
    stratum
        .iter()
        .filter(|r| kept.get(**r).copied().unwrap_or(false))
        .count()
}

/// Runs the loop on `component`.
pub(crate) fn optimise(
    engine: &SmtEngine,
    component: &Component,
    budget: &mut Budget,
) -> Result<Optimum, Halt> {
    let base = ZeroOne {
        rules: component.rules,
        edges: component.edges.clone(),
        at_least: Vec::new(),
        fixed: Vec::new(),
    };
    // Keeping nothing breaks no constraint; it is the first candidate.
    let mut kept = vec![false; component.rules];
    let mut pins: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut best_counts = Vec::with_capacity(component.strata.len());
    for (k, stratum) in component.strata.iter().enumerate() {
        let mut best = count(stratum, &kept);
        while best < stratum.len() {
            let mut problem = base.clone();
            problem.at_least = pins.clone();
            problem.at_least.push((stratum.clone(), best + 1));
            match call(engine, &problem, budget) {
                Ok(Call::Sat(model)) => {
                    if let Some(cause) = exceeds_pins(&pins, &model) {
                        return Err(Halt::Stratum {
                            stratum: k,
                            lower: best,
                            upper: stratum.len(),
                            cause,
                        });
                    }
                    best = count(stratum, &model).max(best + 1);
                    kept = model;
                }
                Ok(Call::Unsat) => break,
                Err(cause) => {
                    return Err(Halt::Stratum {
                        stratum: k,
                        lower: best,
                        upper: stratum.len(),
                        cause,
                    });
                }
            }
        }
        pins.push((stratum.clone(), best));
        best_counts.push(best);
    }
    // Which choices are forced: a rule seen both kept and dropped in best
    // sets is not; the others are probed.
    let mut seen_kept: Vec<bool> = kept.clone();
    let mut seen_dropped: Vec<bool> = kept.iter().map(|k| !k).collect();
    for rule in 0..component.rules {
        let (yes, no) = (
            seen_kept.get(rule).copied().unwrap_or(false),
            seen_dropped.get(rule).copied().unwrap_or(false),
        );
        if yes && no {
            continue;
        }
        let mut problem = base.clone();
        problem.at_least = pins.clone();
        problem.fixed = vec![(rule, !yes)];
        match call(engine, &problem, budget) {
            Ok(Call::Sat(model)) => {
                if let Some(cause) = exceeds_pins(&pins, &model) {
                    return Err(Halt::Probe { rule, cause });
                }
                for (i, k) in model.iter().enumerate() {
                    if let (Some(y), Some(n)) = (seen_kept.get_mut(i), seen_dropped.get_mut(i)) {
                        if *k {
                            *y = true;
                        } else {
                            *n = true;
                        }
                    }
                }
            }
            Ok(Call::Unsat) => {}
            Err(cause) => return Err(Halt::Probe { rule, cause }),
        }
    }
    let forced = seen_kept
        .iter()
        .zip(&seen_dropped)
        .map(|(y, n)| match (y, n) {
            (true, false) => Some(true),
            (false, true) => Some(false),
            _ => None,
        })
        .collect();
    Ok(Optimum {
        best: best_counts,
        kept,
        forced,
    })
}
