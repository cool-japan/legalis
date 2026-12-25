//! Three outcomes for every check: passed, failed, or not checked.
//!
//! [`VerificationResult`] has two outcomes (`passed` true or false). A check
//! that could not be carried out - no procedure in this build or
//! configuration ([`UncheckedKind::NotChecked`]), or a procedure that ran and
//! could not decide ([`UncheckedKind::Undecided`]) - is neither. A
//! [`VerificationReport`] keeps such checks apart in
//! [`VerificationReport::unchecked`], and [`VerificationReport::outcome`]
//! says [`Outcome::Incomplete`] for them.
//!
//! # The 0.1.x result
//!
//! [`VerificationReport::into_result`] gives the [`VerificationResult`] that
//! [`StatuteVerifier::verify`](crate::StatuteVerifier::verify) returns. An
//! unchecked item is never a pass there:
//!
//! * an unchecked **blocking** check (references, dead statutes,
//!   constitutional compliance, contradictions) becomes a
//!   [`VerificationError::Ambiguity`] whose message starts with
//!   [`NOT_CHECKED_PREFIX`] or [`UNDECIDED_PREFIX`], so `passed` is false;
//!   [`is_unchecked`] recognises these errors;
//! * an unchecked **advisory** check (redundant conditions, unreachable
//!   branches, which only ever produce suggestions and warnings) becomes a
//!   warning with the same prefixes.

use crate::{VerificationError, VerificationResult};

/// The message prefix of a check that has no procedure in this build or
/// configuration.
pub const NOT_CHECKED_PREFIX: &str = "not checked: ";
/// The message prefix of a check whose procedure could not decide.
pub const UNDECIDED_PREFIX: &str = "undecided: ";

/// The checks of [`StatuteVerifier`](crate::StatuteVerifier).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CheckKind {
    /// Cycles of references between statutes.
    CircularReferences,
    /// Statutes that can never apply.
    DeadStatutes,
    /// Constitutional principles.
    ConstitutionalCompliance,
    /// Pairs of statutes with conflicting effects that apply together.
    Contradictions,
    /// Preconditions implied by other preconditions.
    RedundantConditions,
    /// Branches of a condition that can never be taken.
    UnreachableBranches,
    /// Consistency proofs of [`crate::formal_methods::FormalMethodsVerifier`]
    /// (blocking: a statute whose proof was asked for and not checked fails
    /// the result).
    FormalProofs,
}

impl CheckKind {
    /// A stable name for messages and cache keys.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::CircularReferences => "circular-references",
            Self::DeadStatutes => "dead-statutes",
            Self::ConstitutionalCompliance => "constitutional-compliance",
            Self::Contradictions => "contradictions",
            Self::RedundantConditions => "redundant-conditions",
            Self::UnreachableBranches => "unreachable-branches",
            Self::FormalProofs => "formal-proofs",
        }
    }

    /// Whether a finding of this check makes a verification fail (the
    /// advisory checks only produce suggestions and warnings).
    #[must_use]
    pub fn is_blocking(self) -> bool {
        !matches!(self, Self::RedundantConditions | Self::UnreachableBranches)
    }
}

/// Why a check was not carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UncheckedKind {
    /// No procedure exists in this build or configuration (a feature is off,
    /// a principle needs a predicate that was not registered).
    NotChecked,
    /// A procedure ran and could not decide (conditions outside the decided
    /// fragment, a limit reached).
    Undecided,
}

impl UncheckedKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::NotChecked => NOT_CHECKED_PREFIX,
            Self::Undecided => UNDECIDED_PREFIX,
        }
    }
}

/// A check that was not carried out for some statutes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unchecked {
    /// The check.
    pub check: CheckKind,
    /// Not checked or undecided.
    pub kind: UncheckedKind,
    /// The statutes concerned.
    pub statute_ids: Vec<String>,
    /// Why.
    pub reason: String,
}

impl Unchecked {
    /// A check without a procedure.
    pub fn not_checked(
        check: CheckKind,
        statute_ids: Vec<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            check,
            kind: UncheckedKind::NotChecked,
            statute_ids,
            reason: reason.into(),
        }
    }

    /// A check whose procedure could not decide.
    pub fn undecided(
        check: CheckKind,
        statute_ids: Vec<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            check,
            kind: UncheckedKind::Undecided,
            statute_ids,
            reason: reason.into(),
        }
    }

    /// The message (with its prefix) used in the 0.1.x result.
    #[must_use]
    pub fn message(&self) -> String {
        let ids: Vec<String> = self
            .statute_ids
            .iter()
            .map(|id| format!("{id:?}"))
            .collect();
        format!(
            "{}{} for {}: {}",
            self.kind.prefix(),
            self.check.name(),
            ids.join(", "),
            self.reason
        )
    }
}

/// Whether `error` stands for an unchecked blocking check (see the
/// [module documentation](self)).
#[must_use]
pub fn is_unchecked(error: &VerificationError) -> bool {
    matches!(error, VerificationError::Ambiguity { message }
        if message.starts_with(NOT_CHECKED_PREFIX) || message.starts_with(UNDECIDED_PREFIX))
}

/// The overall outcome of a verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Outcome {
    /// Every check ran and found nothing.
    Passed,
    /// A check found an error.
    Failed,
    /// No check found an error, but some blocking checks were not carried
    /// out.
    Incomplete,
}

/// The result of a verification with the checks that were not carried out.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct VerificationReport {
    /// What the checks that ran found.
    pub result: VerificationResult,
    /// The checks that did not run or did not decide.
    pub unchecked: Vec<Unchecked>,
}

impl Default for VerificationReport {
    fn default() -> Self {
        Self::new()
    }
}

impl VerificationReport {
    /// An empty, passing report.
    #[must_use]
    pub fn new() -> Self {
        Self {
            result: VerificationResult::pass(),
            unchecked: Vec::new(),
        }
    }

    /// A report of a result with nothing unchecked.
    #[must_use]
    pub fn from_result(result: VerificationResult) -> Self {
        Self {
            result,
            unchecked: Vec::new(),
        }
    }

    /// Records an unchecked item.
    pub fn push_unchecked(&mut self, item: Unchecked) {
        self.unchecked.push(item);
    }

    /// Merges another report into this one.
    pub fn merge(&mut self, other: VerificationReport) {
        self.result.merge(other.result);
        self.unchecked.extend(other.unchecked);
    }

    /// The overall outcome.
    #[must_use]
    pub fn outcome(&self) -> Outcome {
        if !self.result.passed || !self.result.errors.is_empty() {
            Outcome::Failed
        } else if self.unchecked.iter().any(|u| u.check.is_blocking()) {
            Outcome::Incomplete
        } else {
            Outcome::Passed
        }
    }

    /// The 0.1.x result (see the [module documentation](self)).
    #[must_use]
    pub fn into_result(self) -> VerificationResult {
        let mut result = self.result;
        for item in self.unchecked {
            if item.check.is_blocking() {
                result.passed = false;
                result.errors.push(VerificationError::Ambiguity {
                    message: item.message(),
                });
            } else {
                result.warnings.push(item.message());
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocking_unchecked_is_not_a_pass() {
        let mut report = VerificationReport::new();
        assert_eq!(report.outcome(), Outcome::Passed);
        report.push_unchecked(Unchecked::undecided(
            CheckKind::DeadStatutes,
            vec!["s".to_string()],
            "threshold",
        ));
        assert_eq!(report.outcome(), Outcome::Incomplete);
        let result = report.into_result();
        assert!(!result.passed);
        assert_eq!(result.errors.len(), 1);
        assert!(is_unchecked(&result.errors[0]));
        assert!(
            result.errors[0]
                .to_string()
                .contains("undecided: dead-statutes")
        );
    }

    #[test]
    fn advisory_unchecked_is_a_warning() {
        let mut report = VerificationReport::new();
        report.push_unchecked(Unchecked::not_checked(
            CheckKind::RedundantConditions,
            vec!["s".to_string()],
            "pattern",
        ));
        assert_eq!(report.outcome(), Outcome::Passed);
        let result = report.into_result();
        assert!(result.passed);
        assert!(result.warnings[0].starts_with(NOT_CHECKED_PREFIX));
    }
}
