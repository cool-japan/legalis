//! Satisfiability, entailment and contradiction, decided without a solver.
//!
//! Every question here is answered by the exact procedures of legalis-core:
//! [`legalis_core::contradiction::joint_applicability`] (can statutes apply
//! together) and [`legalis_core::quantum::entailment::decide`] (does one
//! condition entail another). They enumerate one representative context from
//! every class of contexts that the atoms cannot tell apart - for numeric
//! atoms (`Age`, `Income`, `ResidencyDuration`, `Duration` per unit,
//! `Percentage` per context) that is interval reasoning around every
//! constant; dates, attributes, regions, relationships and `Custom`
//! propositions are partitioned likewise. The answers are exact, not
//! heuristic, and carry a witness or a counter-example.
//!
//! Conditions the procedure does not decide - `Pattern`, `Calculation`,
//! `Threshold`, `Fuzzy` and `Temporal` atoms, nesting deeper than
//! [`legalis_core::MAX_CONDITION_DEPTH`], or more representative contexts
//! than [`legalis_core::quantum::entailment::MAX_ENTAILMENT_MODELS`] - give
//! [`Decision::Undecided`]. They are never turned into "satisfiable" or "no
//! contradiction".
//!
//! # Why the SMT solver is not consulted here
//!
//! With the `smt-solver` feature the crate also offers
//! `SmtVerifier`. It has no exact encoding of exactly the atoms above in
//! this release and refuses them with an error, so it could not decide more
//! here. The checks of [`StatuteVerifier`](crate::StatuteVerifier) therefore report such
//! conditions as undecided in every build; an exact encoding is planned for
//! the formal track (`legalis-formal`).

use legalis_core::contradiction::joint_applicability;
use legalis_core::quantum::entailment::decide;
use legalis_core::{Condition, Effect, EffectType, Statute};

/// The answer to a yes / no question about conditions.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Decision {
    /// The property holds. `evidence` describes a witness where one exists
    /// (a context in which the condition holds).
    Yes {
        /// A description of a witness, if the question has one.
        evidence: Option<String>,
    },
    /// The property does not hold. `evidence` describes a counter-example
    /// where one exists.
    No {
        /// A description of a counter-example, if the question has one.
        evidence: Option<String>,
    },
    /// The procedure could not decide the question.
    Undecided {
        /// Why (the condition kinds or limits involved).
        reason: String,
    },
}

impl Decision {
    /// Whether the property was shown to hold.
    #[must_use]
    pub fn is_yes(&self) -> bool {
        matches!(self, Self::Yes { .. })
    }

    /// Whether the property was shown not to hold.
    #[must_use]
    pub fn is_no(&self) -> bool {
        matches!(self, Self::No { .. })
    }

    /// Whether the question was left open.
    #[must_use]
    pub fn is_undecided(&self) -> bool {
        matches!(self, Self::Undecided { .. })
    }

    /// The decision with yes and no exchanged (undecided stays undecided).
    #[must_use]
    pub fn negate(self) -> Self {
        match self {
            Self::Yes { evidence } => Self::No { evidence },
            Self::No { evidence } => Self::Yes { evidence },
            undecided => undecided,
        }
    }
}

/// A statute that applies exactly when all of `conditions` hold.
fn carrier(conditions: &[&Condition]) -> Statute {
    let mut statute = Statute::new(
        "legalis-verifier/condition",
        "condition",
        Effect::new(EffectType::Custom, "condition"),
    );
    statute.preconditions = conditions.iter().map(|c| (*c).clone()).collect();
    statute
}

fn from_joint(answer: Result<Option<String>, String>) -> Decision {
    match answer {
        Ok(Some(witness)) => Decision::Yes {
            evidence: Some(witness),
        },
        Ok(None) => Decision::No { evidence: None },
        Err(reason) => Decision::Undecided { reason },
    }
}

/// Whether all of `conditions` can hold in one context.
#[must_use]
pub fn jointly_satisfiable(conditions: &[&Condition]) -> Decision {
    let s = carrier(conditions);
    from_joint(joint_applicability(&s, &s))
}

/// Whether `condition` can hold in some context.
#[must_use]
pub fn satisfiable(condition: &Condition) -> Decision {
    jointly_satisfiable(&[condition])
}

/// Whether `condition` holds in every context in which it can be evaluated
/// (its negation is unsatisfiable).
#[must_use]
pub fn tautology(condition: &Condition) -> Decision {
    let negation = Condition::Not(Box::new(condition.clone()));
    satisfiable(&negation).negate()
}

/// Whether a statute can apply at all: some context satisfies its period of
/// validity and every precondition while no exception holds.
#[must_use]
pub fn can_apply(statute: &Statute) -> Decision {
    from_joint(joint_applicability(statute, statute))
}

/// Whether two statutes can apply in one context.
#[must_use]
pub fn can_apply_together(a: &Statute, b: &Statute) -> Decision {
    from_joint(joint_applicability(a, b))
}

/// Whether `premise` entails `hypothesis`: every context in which the premise
/// holds also satisfies the hypothesis. `No` carries a counter-example.
#[must_use]
pub fn entails(premise: &Condition, hypothesis: &Condition) -> Decision {
    match decide(premise, hypothesis) {
        Ok(check) if check.entailed => Decision::Yes { evidence: None },
        Ok(check) => Decision::No {
            evidence: check.counterexample,
        },
        Err(err) => Decision::Undecided {
            reason: err.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, DurationUnit};

    fn age(op: ComparisonOp, v: u32) -> Condition {
        Condition::age(op, v)
    }

    #[test]
    fn interval_contradiction_is_unsatisfiable() {
        let a = age(ComparisonOp::GreaterOrEqual, 18);
        let b = age(ComparisonOp::LessThan, 18);
        assert!(jointly_satisfiable(&[&a, &b]).is_no());
        assert!(jointly_satisfiable(&[&a]).is_yes());
    }

    #[test]
    fn entailment_has_a_counterexample() {
        let over_21 = age(ComparisonOp::GreaterOrEqual, 21);
        let adult = age(ComparisonOp::GreaterOrEqual, 18);
        assert!(entails(&over_21, &adult).is_yes());
        match entails(&adult, &over_21) {
            Decision::No { evidence } => assert!(evidence.is_some()),
            other => panic!("expected a counter-example, got {other:?}"),
        }
    }

    #[test]
    fn excluded_middle_is_a_tautology() {
        let a = age(ComparisonOp::GreaterOrEqual, 18);
        let either = Condition::Or(
            Box::new(a.clone()),
            Box::new(Condition::Not(Box::new(a.clone()))),
        );
        assert!(tautology(&either).is_yes());
        assert!(tautology(&a).is_no());
    }

    #[test]
    fn months_and_years_are_separate_answers_not_a_contradiction() {
        // Different units are different questions to a context, so twelve
        // months and one year can hold together.
        let months = Condition::Duration {
            operator: ComparisonOp::Equal,
            value: 12,
            unit: DurationUnit::Months,
        };
        let year = Condition::Duration {
            operator: ComparisonOp::Equal,
            value: 1,
            unit: DurationUnit::Years,
        };
        assert!(jointly_satisfiable(&[&months, &year]).is_yes());
    }

    #[test]
    fn threshold_is_undecided_not_unsatisfiable() {
        let t = Condition::Threshold {
            attributes: vec![("x".to_string(), 0.57)],
            operator: ComparisonOp::Equal,
            value: 57.0,
        };
        assert!(satisfiable(&t).is_undecided());
        assert!(tautology(&t).is_undecided());
    }
}
