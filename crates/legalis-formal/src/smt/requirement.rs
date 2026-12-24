//! Requirements: the parts of a question, each with a formula over the
//! specification and a replay through the ordinary evaluator.

use legalis_core::applicability::{Applicability, assess};
use legalis_core::formal::smtlib::{FlatBuilder, FlatNode};
use legalis_core::formal::{CaseContext, FormalError, FormalSpec, Pair, ReadingId};
use legalis_core::{EvaluationContext, Statute};

/// One thing a case is asked to show. Statutes are named by their
/// position in the list the checker was built from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Requirement {
    /// The statute is in force (on the date of the case, if it has a
    /// period of validity).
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
        /// The value required.
        value: bool,
    },
    /// The condition of the exception evaluates to `value`.
    Exception {
        /// The statute.
        statute: usize,
        /// The position of the exception.
        index: usize,
        /// The value required.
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
    /// The two statutes get different answers (applies, does not apply,
    /// undetermined).
    Differs {
        /// One statute.
        first: usize,
        /// The other.
        second: usize,
    },
}

fn pair(spec: &FormalSpec, reading: ReadingId) -> Result<Pair, FormalError> {
    spec.pair(reading).ok_or_else(|| FormalError::Malformed {
        detail: "a reading outside the specification".to_string(),
    })
}

fn statute_spec(
    spec: &FormalSpec,
    index: usize,
) -> Result<&legalis_core::formal::StatuteSpec, FormalError> {
    spec.statutes()
        .get(index)
        .ok_or_else(|| FormalError::Malformed {
            detail: format!("no statute {index} in the specification"),
        })
}

/// What the evaluator answers, as `Some(true)`, `Some(false)` or `None`.
fn answer<C: EvaluationContext + ?Sized>(statute: &Statute, case: &C) -> Option<bool> {
    match assess(statute, case) {
        Applicability::Applies => Some(true),
        Applicability::DoesNotApply(_) => Some(false),
        Applicability::Undetermined(_) => None,
    }
}

impl Requirement {
    /// The statutes the requirement is about.
    #[must_use]
    pub fn statutes(&self) -> Vec<usize> {
        match self {
            Self::InForce { statute }
            | Self::Precondition { statute, .. }
            | Self::Exception { statute, .. }
            | Self::Applies { statute }
            | Self::DoesNotApply { statute }
            | Self::NotApplies { statute } => vec![*statute],
            Self::Differs { first, second } => vec![*first, *second],
        }
    }

    /// The requirement in words, with the ids of the statutes.
    #[must_use]
    pub fn describe(&self, statutes: &[Statute]) -> String {
        let id = |i: &usize| {
            statutes
                .get(*i)
                .map_or_else(|| format!("#{i}"), |s| s.id.clone())
        };
        match self {
            Self::InForce { statute } => format!("statute {} is in force", id(statute)),
            Self::Precondition {
                statute,
                index,
                value,
            } => format!("statute {}: precondition {index} is {value}", id(statute)),
            Self::Exception {
                statute,
                index,
                value,
            } => {
                let e = statutes
                    .get(*statute)
                    .and_then(|s| s.exceptions.get(*index))
                    .map_or_else(|| index.to_string(), |e| e.id.clone());
                format!("statute {}: exception {e} is {value}", id(statute))
            }
            Self::Applies { statute } => format!("statute {} applies", id(statute)),
            Self::DoesNotApply { statute } => {
                format!("statute {} does not apply", id(statute))
            }
            Self::NotApplies { statute } => {
                format!("statute {} does not apply or is undetermined", id(statute))
            }
            Self::Differs { first, second } => format!(
                "statutes {} and {} get different answers",
                id(first),
                id(second)
            ),
        }
    }

    /// The formula of the requirement, built in `builder`.
    pub(crate) fn formula(
        &self,
        spec: &FormalSpec,
        builder: &mut FlatBuilder<'_>,
    ) -> Result<FlatNode, FormalError> {
        let out_of_range = || FormalError::Malformed {
            detail: "a requirement names a part the statute does not have".to_string(),
        };
        match self {
            Self::InForce { statute } => {
                let s = statute_spec(spec, *statute)?;
                builder.formula(pair(spec, s.in_force())?.holds)
            }
            Self::Precondition {
                statute,
                index,
                value,
            } => {
                let s = statute_spec(spec, *statute)?;
                let reading = *s.preconditions().get(*index).ok_or_else(out_of_range)?;
                let p = pair(spec, reading)?;
                builder.formula(if *value { p.holds } else { p.fails })
            }
            Self::Exception {
                statute,
                index,
                value,
            } => {
                let s = statute_spec(spec, *statute)?;
                let e = s.exceptions().get(*index).ok_or_else(out_of_range)?;
                let p = pair(spec, e.reading())?;
                builder.formula(if *value { p.holds } else { p.fails })
            }
            Self::Applies { statute } => builder.formula(statute_spec(spec, *statute)?.applies()),
            Self::DoesNotApply { statute } => {
                builder.formula(statute_spec(spec, *statute)?.does_not_apply())
            }
            Self::NotApplies { statute } => {
                let a = builder.formula(statute_spec(spec, *statute)?.applies())?;
                builder.not(a)
            }
            Self::Differs { first, second } => {
                let (a, b) = (statute_spec(spec, *first)?, statute_spec(spec, *second)?);
                let (aa, an) = (
                    builder.formula(a.applies())?,
                    builder.formula(a.does_not_apply())?,
                );
                let (ba, bn) = (
                    builder.formula(b.applies())?,
                    builder.formula(b.does_not_apply())?,
                );
                // Different answers: not (same "applies" and same "does not
                // apply"); undetermined is where both are false.
                let same_applies = builder.iff(aa, ba)?;
                let same_fails = builder.iff(an, bn)?;
                let same = builder.and(&[same_applies, same_fails])?;
                builder.not(same)
            }
        }
    }

    /// Whether the ordinary evaluator, run on `case`, shows the
    /// requirement. `Err` names what it answered instead.
    pub(crate) fn replay(&self, statutes: &[Statute], case: &CaseContext) -> Result<(), String> {
        let get = |i: &usize| {
            statutes
                .get(*i)
                .ok_or_else(|| format!("no statute at position {i}"))
        };
        let shown = match self {
            Self::InForce { statute } => {
                // `assess` on the statute without its conditions answers
                // exactly "in force" (applies), "not in force" or
                // "undetermined for want of a date".
                let mut bare = get(statute)?.clone();
                bare.preconditions.clear();
                bare.exceptions.clear();
                answer(&bare, case) == Some(true)
            }
            Self::Precondition {
                statute,
                index,
                value,
            } => {
                let c = get(statute)?
                    .preconditions
                    .get(*index)
                    .ok_or_else(|| format!("no precondition {index}"))?;
                c.evaluate(case) == Ok(*value)
            }
            Self::Exception {
                statute,
                index,
                value,
            } => {
                let e = get(statute)?
                    .exceptions
                    .get(*index)
                    .ok_or_else(|| format!("no exception {index}"))?;
                e.condition.evaluate(case) == Ok(*value)
            }
            Self::Applies { statute } => answer(get(statute)?, case) == Some(true),
            Self::DoesNotApply { statute } => answer(get(statute)?, case) == Some(false),
            Self::NotApplies { statute } => answer(get(statute)?, case) != Some(true),
            Self::Differs { first, second } => {
                answer(get(first)?, case) != answer(get(second)?, case)
            }
        };
        if shown {
            Ok(())
        } else {
            Err(format!(
                "the evaluator does not show that {}",
                self.describe(statutes)
            ))
        }
    }
}

/// The requirements whose conjunction is "statute `index` applies": in
/// force, every precondition true, every exception false.
pub(crate) fn applies(statute: &Statute, index: usize) -> Vec<Requirement> {
    let mut out = vec![Requirement::InForce { statute: index }];
    out.extend(
        (0..statute.preconditions.len()).map(|i| Requirement::Precondition {
            statute: index,
            index: i,
            value: true,
        }),
    );
    out.extend(
        (0..statute.exceptions.len()).map(|i| Requirement::Exception {
            statute: index,
            index: i,
            value: false,
        }),
    );
    out
}
