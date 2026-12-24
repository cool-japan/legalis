//! Provisions: the parts of a question a case must meet, each replayed
//! through the ordinary evaluator and described in the words of the
//! statute.

use legalis_core::applicability::{Applicability, assess};
use legalis_core::formal::CaseContext;
use legalis_core::{EvaluationContext, Statute};
use serde::{Deserialize, Serialize};

/// One provision of a question. Statutes are named by their position in
/// the statutes of the certificate ([`crate::engine::EngineCertificate::statutes`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Provision {
    /// The statute is in force on the date of the case.
    InForce {
        /// The statute.
        statute: usize,
    },
    /// The precondition evaluates to `value`.
    Precondition {
        /// The statute.
        statute: usize,
        /// The position of the precondition.
        index: usize,
        /// The value.
        value: bool,
    },
    /// The condition of the exception evaluates to `value`.
    Exception {
        /// The statute.
        statute: usize,
        /// The position of the exception.
        index: usize,
        /// The value.
        value: bool,
    },
    /// The statute applies.
    Applies {
        /// The statute.
        statute: usize,
    },
    /// The statute definitely does not apply.
    DoesNotApply {
        /// The statute.
        statute: usize,
    },
    /// The statute does not apply or is undetermined.
    NotApplies {
        /// The statute.
        statute: usize,
    },
    /// The two statutes get different answers.
    Differs {
        /// One statute.
        first: usize,
        /// The other.
        second: usize,
    },
}

fn answer<C: EvaluationContext + ?Sized>(statute: &Statute, case: &C) -> Option<bool> {
    match assess(statute, case) {
        Applicability::Applies => Some(true),
        Applicability::DoesNotApply(_) => Some(false),
        Applicability::Undetermined(_) => None,
    }
}

fn id(statutes: &[Statute], i: usize) -> String {
    statutes
        .get(i)
        .map_or_else(|| format!("#{i}"), |s| s.id.clone())
}

impl Provision {
    /// Whether the ordinary evaluator, run on `case`, shows the provision.
    /// A provision naming something the statutes do not have is not shown.
    #[must_use]
    pub fn shown_by(&self, statutes: &[Statute], case: &CaseContext) -> bool {
        match self {
            Self::InForce { statute } => statutes.get(*statute).is_some_and(|s| {
                // `assess` on the statute without its conditions answers
                // exactly "in force".
                let mut bare = s.clone();
                bare.preconditions.clear();
                bare.exceptions.clear();
                answer(&bare, case) == Some(true)
            }),
            Self::Precondition {
                statute,
                index,
                value,
            } => statutes
                .get(*statute)
                .and_then(|s| s.preconditions.get(*index))
                .is_some_and(|c| c.evaluate(case) == Ok(*value)),
            Self::Exception {
                statute,
                index,
                value,
            } => statutes
                .get(*statute)
                .and_then(|s| s.exceptions.get(*index))
                .is_some_and(|e| e.condition.evaluate(case) == Ok(*value)),
            Self::Applies { statute } => statutes
                .get(*statute)
                .is_some_and(|s| answer(s, case) == Some(true)),
            Self::DoesNotApply { statute } => statutes
                .get(*statute)
                .is_some_and(|s| answer(s, case) == Some(false)),
            Self::NotApplies { statute } => statutes
                .get(*statute)
                .is_some_and(|s| answer(s, case) != Some(true)),
            Self::Differs { first, second } => {
                match (statutes.get(*first), statutes.get(*second)) {
                    (Some(a), Some(b)) => answer(a, case) != answer(b, case),
                    _ => false,
                }
            }
        }
    }

    /// The provision in words, numbering preconditions and exceptions from
    /// 1 and quoting each condition as the statute writes it.
    #[must_use]
    pub fn describe(&self, statutes: &[Statute]) -> String {
        let is = |value: bool| if value { "holds" } else { "does not hold" };
        match self {
            Self::InForce { statute } => {
                format!(
                    "{} is in force on the date of the case",
                    id(statutes, *statute)
                )
            }
            Self::Precondition {
                statute,
                index,
                value,
            } => {
                let text = statutes
                    .get(*statute)
                    .and_then(|s| s.preconditions.get(*index))
                    .map_or_else(String::new, |c| format!(" ({c})"));
                format!(
                    "precondition {} of {}{text} {}",
                    index + 1,
                    id(statutes, *statute),
                    is(*value)
                )
            }
            Self::Exception {
                statute,
                index,
                value,
            } => {
                let text = statutes
                    .get(*statute)
                    .and_then(|s| s.exceptions.get(*index))
                    .map_or_else(String::new, |e| format!(" {} ({})", e.id, e.condition));
                format!(
                    "exception {}{text} of {} {}",
                    index + 1,
                    id(statutes, *statute),
                    is(*value)
                )
            }
            Self::Applies { statute } => format!("{} applies", id(statutes, *statute)),
            Self::DoesNotApply { statute } => {
                format!("{} does not apply", id(statutes, *statute))
            }
            Self::NotApplies { statute } => format!(
                "{} does not apply or cannot be decided",
                id(statutes, *statute)
            ),
            Self::Differs { first, second } => format!(
                "{} and {} give different answers",
                id(statutes, *first),
                id(statutes, *second)
            ),
        }
    }
}

#[cfg(feature = "smt")]
impl Provision {
    /// The provision of a requirement of the SMT checker (the match is
    /// exhaustive: a kind of requirement added later must be handled
    /// here).
    pub(crate) fn of(requirement: &crate::smt::Requirement) -> Self {
        use crate::smt::Requirement as R;
        match requirement {
            R::InForce { statute } => Self::InForce { statute: *statute },
            R::Precondition {
                statute,
                index,
                value,
            } => Self::Precondition {
                statute: *statute,
                index: *index,
                value: *value,
            },
            R::Exception {
                statute,
                index,
                value,
            } => Self::Exception {
                statute: *statute,
                index: *index,
                value: *value,
            },
            R::Applies { statute } => Self::Applies { statute: *statute },
            R::DoesNotApply { statute } => Self::DoesNotApply { statute: *statute },
            R::NotApplies { statute } => Self::NotApplies { statute: *statute },
            R::Differs { first, second } => Self::Differs {
                first: *first,
                second: *second,
            },
        }
    }
}
