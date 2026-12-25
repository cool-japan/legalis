//! The checks behind [`StatuteVerifier`](crate::StatuteVerifier), with three
//! outcomes each.
//!
//! * [`graph`]: references between statutes and their cycles (iterative
//!   strongly connected components).
//! * [`logic`]: satisfiability, entailment and joint applicability, decided
//!   exactly by legalis-core without a solver; what it cannot decide is
//!   [`logic::Decision::Undecided`].
//! * [`jurisdiction`]: a statute against the rule set of one jurisdiction.
//! * [`principles`]: constitutional principles as documented predicates over
//!   the statute model.
//! * [`pipeline`]: the individual checks, each returning a
//!   [`outcome::VerificationReport`].
//! * [`outcome`]: passed / failed / not checked, and how "not checked" is
//!   shown in the 0.1.x [`VerificationResult`](crate::VerificationResult).
//! * [`coverage`]: condition coverage with undecided conditions kept apart.
//!
//! Every walk over a condition tree here uses an explicit stack, and every
//! decision procedure refuses conditions nested deeper than
//! [`legalis_core::MAX_CONDITION_DEPTH`], so hostile input cannot overflow
//! the stack.

pub mod coverage;
pub mod graph;
pub mod jurisdiction;
pub mod logic;
pub mod outcome;
pub(crate) mod pairs;
pub mod pipeline;
pub mod principles;
pub(crate) mod walk;

pub use outcome::{
    CheckKind, NOT_CHECKED_PREFIX, Outcome, UNDECIDED_PREFIX, Unchecked, UncheckedKind,
    VerificationReport, is_unchecked,
};

/// The cache key of a per-statute check: the check and the statute's
/// canonical content digest (legalis-core [`statute_digest`]), so two checks
/// never share an entry and any edit of any field gives a new key. `None`
/// when the statute has no digest (then the check is not cached).
///
/// [`statute_digest`]: legalis_core::digest::statute_digest
pub(crate) fn cache_key(
    check: CheckKind,
    statute: &legalis_core::Statute,
) -> Option<(CheckKind, String)> {
    legalis_core::digest::statute_digest(statute)
        .ok()
        .map(|d| (check, d.to_hex()))
}
