//! The solver stage (feature `smt`): the question of each obligation put
//! to the SMT checker, its answer turned into the parts of a certificate.

use legalis_core::Statute;
use legalis_core::formal::{Certificate, Evidence, Statement, Verdict};

use super::certificate::{CoreMinimality, CoreRecord};
use super::error::EngineError;
use super::obligation::Obligation;
use super::options::EngineLimits;
use super::pipeline::{Asked, Found};
use super::provision::Provision;
use crate::smt::{Finding, Minimality, Recheck, SmtAnswer, SmtChecker, SmtEngine, SmtLimits};

/// The engine for a run, with the budgets of the options.
pub(crate) fn engine(limits: &EngineLimits) -> SmtEngine {
    SmtEngine::new(
        SmtLimits::default()
            .with_timeout(limits.solver_timeout())
            .with_conflicts(limits.solver_conflicts())
            .with_decisions(limits.solver_decisions())
            .with_max_core_solves(limits.core_solves()),
    )
}

fn failed(e: &crate::smt::SmtError) -> EngineError {
    EngineError::Solver {
        detail: e.to_string(),
    }
}

/// What the solver says about one direction of an amendment, in words.
fn direction(answer: &SmtAnswer, what: &str) -> String {
    match answer.finding() {
        Finding::Case(w) => format!(
            "{what}: yes, for example in the case {}",
            w.case().describe().join("; ")
        ),
        Finding::NoCase(_) => format!("{what}: no such case, by the solver's report"),
        Finding::Unknown(r) => format!("{what}: not decided ({r})"),
        Finding::Unsupported(r) => format!("{what}: not asked ({r})"),
    }
}

/// Asks the question of `obligation` about the statutes of the checker
/// (the statutes of the obligation, in its order).
pub(crate) fn ask(
    checker: &SmtChecker,
    obligation: &Obligation,
    statement: &Statement,
    local: &[Statute],
) -> Result<Asked, EngineError> {
    let mut notes = Vec::new();
    let answer = match obligation {
        Obligation::CanApply { .. } => checker.can_apply(0),
        Obligation::Dead { .. } => checker.dead(0),
        Obligation::CanFailToApply { .. } => checker.can_fail_to_apply(0),
        Obligation::ElementNecessary { precondition, .. } => {
            checker.element_necessary(0, *precondition)
        }
        Obligation::ExceptionDefeats { exception, .. } => checker.exception_defeats(0, exception),
        Obligation::Conflict { .. } => checker.conflict(0, 1),
        Obligation::Equivalent { .. } => checker.equivalent(0, 1),
        Obligation::Amendment { .. } => {
            let amendment = checker.amendment(0, 1).map_err(|e| failed(&e))?;
            notes.push(direction(
                amendment.widened(),
                "does the new version cover a case the old one does not",
            ));
            notes.push(direction(
                amendment.narrowed(),
                "does the old version cover a case the new one does not",
            ));
            Ok(amendment.differs().clone())
        }
    }
    .map_err(|e| failed(&e))?;
    let mut abstractions = answer.abstractions().to_vec();
    abstractions.extend(answer.assumptions().iter().cloned());
    let open = |reason: String| {
        answer.certificate().cloned().unwrap_or_else(|| {
            Certificate::new(
                statement.clone(),
                Verdict::Open,
                Evidence::Unknown { reason },
            )
        })
    };
    let found = match answer.finding() {
        Finding::Case(w) => Found::Case(w.case().clone()),
        Finding::NoCase(core) => {
            let mut records = Vec::with_capacity(core.members().len());
            for member in core.members() {
                let provision = Provision::of(member.requirement());
                let text = provision.describe(local);
                let (minimality, needed_by) = match member.minimality() {
                    Minimality::Shown(w) => (CoreMinimality::Shown, Some(w.case().clone())),
                    Minimality::Unproven(r) => (
                        CoreMinimality::Unproven {
                            reason: r.to_string(),
                        },
                        None,
                    ),
                    Minimality::NotExamined => (CoreMinimality::NotExamined, None),
                };
                records.push(CoreRecord::new(provision, text, minimality, needed_by));
            }
            match answer.certificate() {
                Some(certificate) => Found::NoCase {
                    certificate: certificate.clone(),
                    core: records,
                    confirmed: matches!(core.recheck(), Recheck::Unsat),
                },
                None => Found::Open {
                    certificate: open("the solver's answer carries no certificate".to_string()),
                },
            }
        }
        Finding::Unknown(r) => {
            notes.push(format!("the solver reached no answer: {r}"));
            Found::Open {
                certificate: open(r.to_string()),
            }
        }
        Finding::Unsupported(r) => {
            notes.push(format!("the solver does not ask this: {r}"));
            Found::Open {
                certificate: open(r.clone()),
            }
        }
    };
    Ok(Asked {
        found,
        abstractions,
        notes,
    })
}

/// Asks the question of `statement` again, about `local` (the statutes of
/// the statement, in its order), with the verifier's budgets: what
/// re-verification does with a solver's "no case".
pub(crate) fn ask_again(
    local: &[Statute],
    statement: &Statement,
    limits: &EngineLimits,
) -> Result<Asked, EngineError> {
    let obligation = Obligation::of_statement(statement).ok_or_else(|| EngineError::Solver {
        detail: "the statement asks no question of the solver".to_string(),
    })?;
    let checker = SmtChecker::new(local, engine(limits)).map_err(|e| failed(&e))?;
    ask(&checker, &obligation, statement, local)
}
