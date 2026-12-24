//! The typed errors of the Lean emitter.

use super::profile::ProfileViolation;
use crate::formal::FormalError;

/// Why a specification could not be written in the Lean Core profile.
///
/// No error is ever papered over: the emitter writes nothing rather than
/// a file that one of the checkers would read differently or choke on.
///
/// ```
/// use legalis_core::formal::lean::{LeanError, LeanOptions};
///
/// let refused = LeanOptions::new().with_namespace("Legalis.Core.Mine");
/// assert!(matches!(refused, Err(LeanError::InvalidNamespace { .. })));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LeanError {
    /// The specification itself is not well formed or too large.
    #[error(transparent)]
    Formal(#[from] FormalError),
    /// The specification uses a construct the profile cannot express
    /// (for example a sum of several facts, which needs `Nat.add`).
    #[error("outside the Lean Core profile: {construct} ({detail})")]
    Unsupported {
        /// The construct.
        construct: String,
        /// Where it occurs.
        detail: String,
    },
    /// A numeral of an atom would be `2^64` or more.
    #[error("numeral {value} for fact {fact} is not below 2^64")]
    NumeralOutOfRange {
        /// The stable name of the fact.
        fact: String,
        /// The numeral that does not fit.
        value: String,
    },
    /// A declaration would pass a size limit of the profile.
    #[error("declaration {declaration}: {what} would be {found}, the limit is {limit}")]
    LimitExceeded {
        /// The kernel name of the declaration.
        declaration: String,
        /// What grew too large.
        what: String,
        /// The size it would have.
        found: u64,
        /// The limit.
        limit: u64,
    },
    /// The namespace asked for cannot be used.
    #[error("namespace {namespace:?} cannot be used: {reason}")]
    InvalidNamespace {
        /// The namespace.
        namespace: String,
        /// Why not.
        reason: String,
    },
    /// Two declarations would get the same name (two statutes with the
    /// same identifier).
    #[error("two declarations would be named {name}")]
    DuplicateName {
        /// The name.
        name: String,
    },
    /// A value does not fit the binder it is meant for.
    #[error("value for fact {fact} does not fit its binder: {detail}")]
    Value {
        /// The stable name of the fact.
        fact: String,
        /// Why not.
        detail: String,
    },
    /// The text the emitter produced fails the profile screen. This is a
    /// defect of the emitter, reported instead of returning the text.
    #[error("the emitted text fails the profile screen: {0}")]
    Profile(ProfileViolation),
}
