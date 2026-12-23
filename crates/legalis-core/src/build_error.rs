//! Errors of the builders' `try_build` methods.
//!
//! A builder whose required input is missing returns a [`BuildError`]
//! instead of panicking or filling in a value the caller never gave.

/// A builder could not produce a value from what it was given.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BuildError {
    /// A required field was never set.
    #[error("{builder}: required field `{field}` is not set")]
    MissingField {
        /// The builder, e.g. `"StatuteBuilder"`.
        builder: &'static str,
        /// The field, e.g. `"effect"`.
        field: &'static str,
    },
    /// The builder was given nothing to build from.
    #[error("{builder}: nothing to build ({what})")]
    Empty {
        /// The builder, e.g. `"ConditionBuilder"`.
        builder: &'static str,
        /// What is missing, e.g. `"no condition was added"`.
        what: &'static str,
    },
    /// A value is outside the range the built type can hold.
    #[error("{builder}: `{field}` = {value} is out of range ({reason})")]
    OutOfRange {
        /// The constructor, e.g. `"Case::try_new"`.
        builder: &'static str,
        /// The field, e.g. `"year"`.
        field: &'static str,
        /// The rejected value.
        value: String,
        /// The range that is accepted.
        reason: &'static str,
    },
}
