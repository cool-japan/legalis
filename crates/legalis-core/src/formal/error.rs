//! The typed errors of the formal reading.
//!
//! ```
//! use legalis_core::formal::FormalError;
//!
//! let e = FormalError::OutOfDomain {
//!     fact: "attr.integer[hours]".to_string(),
//!     detail: "37.5 is not an integer".to_string(),
//! };
//! assert!(e.to_string().contains("outside the exact domain"));
//! ```

/// Why an operation of [`crate::formal`] could not give an exact answer.
///
/// None of these is ever turned into a truth value: a caller that receives
/// one has no result.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FormalError {
    /// A size limit of the representation was reached; nothing was
    /// truncated.
    #[error("limit exceeded: {what} (limit {limit})")]
    LimitExceeded {
        /// What grew too large.
        what: String,
        /// The limit.
        limit: u64,
    },
    /// The case lies outside the domain on which the reading of this fact
    /// is exact (see [`crate::formal::Assumption`]).
    #[error("fact {fact} is outside the exact domain: {detail}")]
    OutOfDomain {
        /// The stable name of the fact.
        fact: String,
        /// What was found.
        detail: String,
    },
    /// No case can show these fact values together (for example a text
    /// that both matches and does not match what the facts say).
    #[error("no case realizes fact {fact}: {detail}")]
    Unrealizable {
        /// The stable name of the fact.
        fact: String,
        /// Why no value was found.
        detail: String,
    },
    /// The assignment does not fit the schema (wrong length, wrong sort,
    /// value outside the declared bounds).
    #[error("assignment does not fit the schema: {detail}")]
    BadAssignment {
        /// What does not fit.
        detail: String,
    },
    /// The specification is not well formed (a reference to a node or fact
    /// that does not exist, a node that refers forward).
    #[error("malformed specification: {detail}")]
    Malformed {
        /// What is wrong.
        detail: String,
    },
    /// A content digest could not be computed.
    #[error("digest failed: {reason}")]
    Digest {
        /// The error reported by the digest layer.
        reason: String,
    },
    /// The certificate does not speak about these statutes.
    #[error("certificate does not bind: {detail}")]
    Binding {
        /// What differs.
        detail: String,
    },
}

impl From<crate::digest::DigestError> for FormalError {
    fn from(e: crate::digest::DigestError) -> Self {
        Self::Digest {
            reason: e.to_string(),
        }
    }
}

/// A failure of the hashing layer, as an error of this module. (Not a
/// `From` implementation: the public surface of the module names no type
/// of another crate.)
pub(crate) fn hashing(e: &legalis_crypto::CryptoError) -> FormalError {
    FormalError::Digest {
        reason: e.to_string(),
    }
}

pub(crate) fn malformed(detail: impl Into<String>) -> FormalError {
    FormalError::Malformed {
        detail: detail.into(),
    }
}
