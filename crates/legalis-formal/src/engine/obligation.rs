//! The obligations: what is asked about each statute and pair, the
//! statement of `legalis_core::formal` each one settles, and the
//! provisions a case must meet for it.

use legalis_core::Statute;
use legalis_core::formal::{FormalError, Statement, StatuteRef, Verdict};
use serde::{Deserialize, Serialize};

use super::error::EngineError;
use super::provision::Provision;

/// A kind of obligation asked for every statute (or every pair of
/// statutes with opposite effects).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ObligationKind {
    /// Can the statute apply? A case shows it; "no case" means the statute
    /// is dead, by the solver's word.
    CanApply,
    /// Can the statute definitely fail to apply?
    CanFailToApply,
    /// Is each precondition needed (one obligation per precondition)?
    ElementNecessary,
    /// Does each exception defeat the rule (one obligation per distinct
    /// exception id)?
    ExceptionDefeats,
    /// Do two statutes with opposite effects apply in one case (one
    /// obligation per such pair)?
    Conflict,
    /// Is the statute dead? The same question as [`Self::CanApply`] with
    /// the opposite statement; not asked by default.
    Dead,
}

impl ObligationKind {
    /// The kinds asked unless the options say otherwise.
    pub const DEFAULT: [Self; 5] = [
        Self::CanApply,
        Self::CanFailToApply,
        Self::ElementNecessary,
        Self::ExceptionDefeats,
        Self::Conflict,
    ];
}

/// One obligation. Statutes are named by their position in the list given
/// to [`crate::engine::prove`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Obligation {
    /// In some case the statute applies.
    CanApply {
        /// The statute.
        statute: usize,
    },
    /// In some case the statute definitely does not apply.
    CanFailToApply {
        /// The statute.
        statute: usize,
    },
    /// The precondition is needed.
    ElementNecessary {
        /// The statute.
        statute: usize,
        /// The position of the precondition.
        precondition: usize,
    },
    /// The exception defeats the rule.
    ExceptionDefeats {
        /// The statute.
        statute: usize,
        /// The id of the exception.
        exception: String,
    },
    /// The two statutes, whose effects are opposite, apply in one case.
    Conflict {
        /// One statute.
        first: usize,
        /// The other.
        second: usize,
    },
    /// The amendment changes the outcome in some case.
    Amendment {
        /// The statute before.
        before: usize,
        /// The statute after.
        after: usize,
    },
    /// The two statutes get the same answer in every case.
    Equivalent {
        /// One statute.
        first: usize,
        /// The other.
        second: usize,
    },
    /// The statute applies in no case.
    Dead {
        /// The statute.
        statute: usize,
    },
}

impl Obligation {
    /// The statutes the obligation is about, in the order of its
    /// statement. They are lowered together, and only they.
    #[must_use]
    pub fn statutes(&self) -> Vec<usize> {
        match self {
            Self::CanApply { statute }
            | Self::CanFailToApply { statute }
            | Self::ElementNecessary { statute, .. }
            | Self::ExceptionDefeats { statute, .. }
            | Self::Dead { statute } => vec![*statute],
            Self::Conflict { first, second } | Self::Equivalent { first, second } => {
                vec![*first, *second]
            }
            Self::Amendment { before, after } => vec![*before, *after],
        }
    }

    /// Whether the statement is about every case ("there is no case such
    /// that ..."): a case refutes it, and "no case" is the solver's word.
    #[must_use]
    pub fn is_universal(&self) -> bool {
        matches!(self, Self::Equivalent { .. } | Self::Dead { .. })
    }

    /// The verdicts on the statement: when a case is found, and when the
    /// solver reports that none exists.
    pub(crate) fn verdicts(&self) -> (Verdict, Verdict) {
        if self.is_universal() {
            (Verdict::Refuted, Verdict::Holds)
        } else {
            (Verdict::Holds, Verdict::Refuted)
        }
    }

    /// The obligation a statement asks, about the statutes of the
    /// statement in its order (positions 0 and 1): what re-verification
    /// asks the solver again.
    #[cfg_attr(not(feature = "smt"), allow(dead_code))]
    pub(crate) fn of_statement(statement: &Statement) -> Option<Self> {
        Some(match statement {
            Statement::CanApply { .. } => Self::CanApply { statute: 0 },
            Statement::CanFailToApply { .. } => Self::CanFailToApply { statute: 0 },
            Statement::ElementNecessary { precondition, .. } => Self::ElementNecessary {
                statute: 0,
                precondition: usize::try_from(*precondition).ok()?,
            },
            Statement::ExceptionDefeats { exception, .. } => Self::ExceptionDefeats {
                statute: 0,
                exception: exception.clone(),
            },
            Statement::OppositeEffectsOverlap { .. } => Self::Conflict {
                first: 0,
                second: 1,
            },
            Statement::AmendmentDiffers { .. } => Self::Amendment {
                before: 0,
                after: 1,
            },
            Statement::Equivalent { .. } => Self::Equivalent {
                first: 0,
                second: 1,
            },
            Statement::Dead { .. } => Self::Dead { statute: 0 },
            _ => return None,
        })
    }

    /// The statement, with the statutes of `local` (the statutes of the
    /// obligation, in the order of [`Obligation::statutes`]).
    pub(crate) fn statement(&self, local: &[Statute]) -> Result<Statement, EngineError> {
        let at = |i: usize| -> Result<StatuteRef, EngineError> {
            let s = local.get(i).ok_or(EngineError::NoStatute { index: i })?;
            Ok(StatuteRef::of(s)?)
        };
        Ok(match self {
            Self::CanApply { .. } => Statement::CanApply { statute: at(0)? },
            Self::CanFailToApply { .. } => Statement::CanFailToApply { statute: at(0)? },
            Self::ElementNecessary { precondition, .. } => Statement::ElementNecessary {
                statute: at(0)?,
                precondition: u32::try_from(*precondition).map_err(|_| {
                    FormalError::LimitExceeded {
                        what: "precondition position".to_string(),
                        limit: u64::from(u32::MAX),
                    }
                })?,
            },
            Self::ExceptionDefeats { exception, .. } => Statement::ExceptionDefeats {
                statute: at(0)?,
                exception: exception.clone(),
            },
            Self::Conflict { .. } => Statement::OppositeEffectsOverlap {
                first: at(0)?,
                second: at(1)?,
            },
            Self::Amendment { .. } => Statement::AmendmentDiffers {
                before: at(0)?,
                after: at(1)?,
            },
            Self::Equivalent { .. } => Statement::Equivalent {
                first: at(0)?,
                second: at(1)?,
            },
            Self::Dead { .. } => Statement::Dead { statute: at(0)? },
        })
    }
}

/// The statement a case proves when it settles `statement` with
/// `verdict`: the statement itself for a claim about some case; for a
/// claim about every case refuted by a case, the claim about some case
/// that is its negation (a case in which a dead statute applies; a case
/// in which two formulations differ). `None` when no case can settle the
/// verdict. Used by the prover and by re-verification alike.
#[must_use]
pub fn case_statement(statement: &Statement, verdict: Verdict) -> Option<Statement> {
    if !statement.settled_by_a_case(verdict) {
        return None;
    }
    Some(match statement {
        Statement::Dead { statute } => Statement::CanApply {
            statute: statute.clone(),
        },
        Statement::Equivalent { first, second } => Statement::AmendmentDiffers {
            before: first.clone(),
            after: second.clone(),
        },
        other => other.clone(),
    })
}

/// The provisions a case must meet together to settle `statement` by a
/// case, over `local` (the statutes the statement names, in its order).
/// The same lists the SMT checker asks: "applies" is "in force, every
/// precondition true, every exception false". `None` when no one list is
/// the question: an exception id shared by several exceptions.
pub(crate) fn provisions(statement: &Statement, local: &[Statute]) -> Option<Vec<Provision>> {
    let applies = |index: usize| -> Option<Vec<Provision>> {
        let s = local.get(index)?;
        let mut out = vec![Provision::InForce { statute: index }];
        out.extend((0..s.preconditions.len()).map(|i| Provision::Precondition {
            statute: index,
            index: i,
            value: true,
        }));
        out.extend((0..s.exceptions.len()).map(|i| Provision::Exception {
            statute: index,
            index: i,
            value: false,
        }));
        Some(out)
    };
    Some(match statement {
        Statement::CanApply { .. } | Statement::Dead { .. } => applies(0)?,
        Statement::CanFailToApply { .. } => vec![Provision::DoesNotApply { statute: 0 }],
        Statement::ElementNecessary { precondition, .. } => {
            let at = *precondition as usize;
            applies(0)?
                .into_iter()
                .map(|p| match p {
                    Provision::Precondition { statute, index, .. } if index == at => {
                        Provision::Precondition {
                            statute,
                            index,
                            value: false,
                        }
                    }
                    other => other,
                })
                .collect()
        }
        Statement::ExceptionDefeats { exception, .. } => {
            let s = local.first()?;
            // Several exceptions with the id: no one list of provisions is
            // the question (a case of any of them shows the statement), so
            // no core can answer it.
            let mut with_id = s
                .exceptions
                .iter()
                .enumerate()
                .filter(|(_, e)| e.id == *exception)
                .map(|(i, _)| i);
            let index = with_id.next()?;
            if with_id.next().is_some() {
                return None;
            }
            let mut out = vec![Provision::InForce { statute: 0 }];
            out.extend((0..s.preconditions.len()).map(|i| Provision::Precondition {
                statute: 0,
                index: i,
                value: true,
            }));
            out.push(Provision::Exception {
                statute: 0,
                index,
                value: true,
            });
            out
        }
        Statement::OppositeEffectsOverlap { .. } => {
            let mut out = applies(0)?;
            out.extend(applies(1)?);
            out
        }
        Statement::AmendmentDiffers { .. } | Statement::Equivalent { .. } => {
            vec![Provision::Differs {
                first: 0,
                second: 1,
            }]
        }
        _ => return None,
    })
}

/// Every obligation of a run, in a fixed order: per statute the kinds in
/// the order asked, then the conflicts, then the amendments and
/// equivalences in the order named.
pub(crate) fn plan(
    statutes: &[Statute],
    kinds: &[ObligationKind],
    opposed: &dyn Fn(usize, usize) -> bool,
    amendments: &[(usize, usize)],
    equivalences: &[(usize, usize)],
) -> Result<Vec<Obligation>, EngineError> {
    for (a, b) in amendments.iter().chain(equivalences) {
        for i in [a, b] {
            if *i >= statutes.len() {
                return Err(EngineError::NoStatute { index: *i });
            }
        }
    }
    let mut out = Vec::new();
    for (index, statute) in statutes.iter().enumerate() {
        for kind in kinds {
            match kind {
                ObligationKind::CanApply => out.push(Obligation::CanApply { statute: index }),
                ObligationKind::CanFailToApply => {
                    out.push(Obligation::CanFailToApply { statute: index });
                }
                ObligationKind::ElementNecessary => {
                    out.extend((0..statute.preconditions.len()).map(|precondition| {
                        Obligation::ElementNecessary {
                            statute: index,
                            precondition,
                        }
                    }));
                }
                ObligationKind::ExceptionDefeats => {
                    let mut ids: Vec<&str> = Vec::new();
                    for e in &statute.exceptions {
                        if !ids.contains(&e.id.as_str()) {
                            ids.push(e.id.as_str());
                        }
                    }
                    out.extend(ids.into_iter().map(|id| Obligation::ExceptionDefeats {
                        statute: index,
                        exception: id.to_string(),
                    }));
                }
                ObligationKind::Dead => out.push(Obligation::Dead { statute: index }),
                ObligationKind::Conflict => {}
            }
        }
    }
    if kinds.contains(&ObligationKind::Conflict) {
        for first in 0..statutes.len() {
            for second in first + 1..statutes.len() {
                if opposed(first, second) {
                    out.push(Obligation::Conflict { first, second });
                }
            }
        }
    }
    out.extend(
        amendments
            .iter()
            .map(|(before, after)| Obligation::Amendment {
                before: *before,
                after: *after,
            }),
    );
    out.extend(
        equivalences
            .iter()
            .map(|(first, second)| Obligation::Equivalent {
                first: *first,
                second: *second,
            }),
    );
    Ok(out)
}
