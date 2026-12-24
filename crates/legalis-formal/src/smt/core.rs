//! Deletion-based minimisation of an unsat core, every step a guarded
//! solve, every "needed" backed by a replayed case.
//!
//! OxiZ's own core lists every assertion, and its own minimiser gives no
//! evidence and is silently non-minimal when its budget runs out (spike
//! findings). Here a member counts as needed only when the other members
//! alone have a solution that the evaluator confirms; a member whose check
//! ended in "unknown" is kept and marked unproven; when the budget of
//! solver calls runs out the rest are marked not examined; and the final
//! set is asked again.

use legalis_core::Statute;
use legalis_core::formal::CaseContext;
use legalis_core::formal::smtlib::FlatProblem;

use super::answer::{CoreMember, Minimality, Recheck, UnknownReason, UnsatCore, Witness};
use super::requirement::Requirement;
use super::solve::{Ground, Solved, solve};

/// The problem a core is minimised in, with the requirement of each of its
/// members.
pub(crate) struct Subject<'a> {
    pub(crate) ground: Ground<'a>,
    pub(crate) statutes: &'a [Statute],
    pub(crate) problem: &'a FlatProblem,
    /// `requirements[i]` is the requirement of member `i` of `problem`.
    pub(crate) requirements: &'a [Requirement],
}

impl Subject<'_> {
    fn check(&self, members: &[usize]) -> (Solved, usize) {
        let replay = |case: &CaseContext| -> Result<(), String> {
            for m in members {
                let r = self
                    .requirements
                    .get(*m)
                    .ok_or_else(|| format!("no requirement for member {m}"))?;
                r.replay(self.statutes, case)?;
            }
            Ok(())
        };
        solve(&self.ground, self.problem, members, &replay)
    }

    fn member(&self, m: usize, minimality: Minimality) -> CoreMember {
        let name = self
            .problem
            .members()
            .get(m)
            .map_or_else(String::new, |x| x.name().to_string());
        let requirement = self
            .requirements
            .get(m)
            .cloned()
            .unwrap_or(Requirement::Applies {
                statute: usize::MAX,
            });
        CoreMember::new(requirement, name, minimality)
    }
}

fn without(set: &[usize], from: usize, to: usize) -> Vec<usize> {
    set.iter()
        .enumerate()
        .filter(|(i, _)| *i < from || *i >= to)
        .map(|(_, m)| *m)
        .collect()
}

/// Minimises the core of `all` (members of the subject's problem that the
/// solver reported unsat together), starting from `raw` when the solver
/// named a core. Returns the core and the solver calls made.
pub(crate) fn minimise(subject: &Subject<'_>, all: &[usize], raw: Option<&[usize]>) -> UnsatCore {
    let budget = subject.ground.engine.limits().max_core_solves();
    let mut solves = 0usize;
    // The solver's own core is a start, not evidence: it is used only if
    // it is unsat by itself.
    let mut current: Vec<usize> = all.to_vec();
    if let Some(raw) = raw {
        let start: Vec<usize> = all.iter().copied().filter(|m| raw.contains(m)).collect();
        if !start.is_empty() && start.len() < all.len() {
            let (answer, n) = subject.check(&start);
            solves += n;
            if matches!(answer, Solved::Unsat(_)) {
                current = start;
            }
        }
    }
    // Chunked deletion: drop whole runs while the rest stays unsat.
    let mut chunk = current.len() / 2;
    while chunk >= 2 && solves < budget {
        let mut i = 0;
        while i < current.len() && solves < budget {
            let end = (i + chunk).min(current.len());
            let rest = without(&current, i, end);
            if rest.is_empty() {
                i = end;
                continue;
            }
            let (answer, n) = subject.check(&rest);
            solves += n;
            if matches!(answer, Solved::Unsat(_)) {
                current = rest;
            } else {
                i = end;
            }
        }
        chunk /= 2;
    }
    // One member at a time, keeping the evidence.
    let mut verdicts: Vec<(usize, Minimality)> = Vec::new();
    let mut i = 0;
    while i < current.len() {
        if solves >= budget {
            verdicts.extend(current[i..].iter().map(|m| (*m, Minimality::NotExamined)));
            break;
        }
        let rest = without(&current, i, i + 1);
        let (answer, n) = subject.check(&rest);
        solves += n;
        match answer {
            Solved::Unsat(_) => {
                current.remove(i);
            }
            Solved::Sat(accepted) => {
                let witness = Witness::new(accepted.case, accepted.assignment, accepted.defaulted);
                verdicts.push((current[i], Minimality::Shown(witness)));
                i += 1;
            }
            Solved::Unknown(reason) => {
                verdicts.push((current[i], Minimality::Unproven(reason)));
                i += 1;
            }
        }
    }
    // The final set, asked again.
    let (answer, n) = subject.check(&current);
    solves += n;
    match answer {
        Solved::Unsat(_) => {
            let members = current
                .iter()
                .map(|m| {
                    let minimality = verdicts
                        .iter()
                        .find(|(v, _)| v == m)
                        .map_or(Minimality::NotExamined, |(_, x)| x.clone());
                    subject.member(*m, minimality)
                })
                .collect();
            UnsatCore::new(members, Recheck::Unsat, solves)
        }
        other => {
            let reason = match other {
                Solved::Unknown(r) => r,
                _ => UnknownReason::ReplayFailed {
                    detail: "the minimised set has a solution; minimisation is not trusted"
                        .to_string(),
                },
            };
            // Fall back to the set the solver did report unsat.
            let members = all
                .iter()
                .map(|m| subject.member(*m, Minimality::Unproven(reason.clone())))
                .collect();
            UnsatCore::new(members, Recheck::NotConfirmed(reason), solves)
        }
    }
}
