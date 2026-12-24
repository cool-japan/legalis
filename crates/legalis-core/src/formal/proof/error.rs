//! The typed errors of the proof generator.
//!
//! ```
//! use legalis_core::formal::proof::{ProofError, ProofOptions};
//!
//! let refused = ProofOptions::new().with_label("two words");
//! assert!(matches!(refused, Err(ProofError::InvalidLabel { .. })));
//! ```

use crate::formal::FormalError;
use crate::formal::lean::{LeanError, ProfileViolation};

/// Why no proof script was produced.
///
/// None of these is ever turned into a script that "might check": a caller
/// that receives one has no theorem and nothing to give to a checker.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProofError {
    /// The specification or the case is not well formed.
    #[error(transparent)]
    Formal(#[from] FormalError),
    /// A value of the case does not fit the Lean binder of its fact.
    #[error(transparent)]
    Lean(#[from] LeanError),
    /// The statement names a statute, a precondition or an exception that
    /// the specification does not have (a statute is found by its id and
    /// its content digest).
    #[error("the statement does not bind to the specification: {detail}")]
    Unbound {
        /// What was not found.
        detail: String,
    },
    /// The statement says that two statutes with opposite effects apply
    /// together, and the effects of these two are not opposite: no case
    /// shows it.
    #[error("the effects of statutes {first} and {second} are not opposite")]
    EffectsNotOpposite {
        /// The id of one statute.
        first: String,
        /// The id of the other.
        second: String,
    },
    /// The Lean module is not the text the emitter writes for this
    /// specification (another specification, or a printing rule changed).
    #[error("the Lean module is not the text of this specification: {definition}: {detail}")]
    ModuleMismatch {
        /// The definition at which the two part.
        definition: String,
        /// What differs.
        detail: String,
    },
    /// The case does not show the claim: the generator evaluated the
    /// statement on the case and found it false. Nothing was written.
    #[error("the case does not show the claim: {detail}")]
    NotShown {
        /// The first part of the statement that is false on the case.
        detail: String,
    },
    /// The claim is about every case and this route proves it only when
    /// the two sides are the same formula (the same normal form). They are
    /// not: nothing is established here, and nothing is refuted. The
    /// question goes to a solver.
    #[error("not established here: {detail}")]
    NotEstablished {
        /// Where the two sides differ.
        detail: String,
    },
    /// The claim was given to the wrong route: a claim about every case to
    /// the route that needs a case, or the reverse.
    #[error("wrong route: {detail}")]
    WrongRoute {
        /// What was expected.
        detail: String,
    },
    /// The proof would need something the profile or the checker's
    /// elaborator cannot take, and there is no way round it.
    #[error("cannot certify {construct}: {detail}")]
    CannotCertify {
        /// The construct.
        construct: String,
        /// Why not.
        detail: String,
    },
    /// A theorem would pass a size limit of the profile even after the
    /// obligation was split into lemmas.
    #[error("theorem {theorem}: {what} would be {found}, the limit is {limit}")]
    LimitExceeded {
        /// The theorem (or the structure) that grew too large.
        theorem: String,
        /// What grew too large.
        what: String,
        /// The size it would have.
        found: u64,
        /// The limit.
        limit: u64,
    },
    /// The label asked for cannot be part of a theorem name.
    #[error("label {label:?} cannot be used: {reason}")]
    InvalidLabel {
        /// The label.
        label: String,
        /// Why not.
        reason: String,
    },
    /// An emitted definition and the formula it was printed from have
    /// different values on this case: a defect of the emitter, found
    /// before any proof was written.
    #[error("definition {definition} and its formula disagree on this case")]
    Disagreement {
        /// The fully qualified name of the definition.
        definition: String,
    },
    /// The text the generator produced fails the profile screen. This is a
    /// defect of the generator, reported instead of returning the text.
    #[error("the generated text fails the profile screen: {0}")]
    Profile(ProfileViolation),
}
