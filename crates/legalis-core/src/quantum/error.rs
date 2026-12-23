//! The error type of the [`crate::quantum`] module.

use crate::backend::BackendError;

/// Why a quantum-module operation could not produce a result.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum QuantumError {
    /// A capability this build cannot provide (for example the Falcon
    /// signature scheme, which the cryptographic foundation does not offer).
    #[error(transparent)]
    Backend(#[from] BackendError),
    /// The state vector would need more qubits than the simulator allows.
    #[error("{requested} qubits requested; the state-vector simulator allows at most {max}")]
    TooManyQubits {
        /// Qubits the operation needs.
        requested: usize,
        /// The limit ([`crate::quantum::MAX_SIMULATED_QUBITS`]).
        max: usize,
    },
    /// A gate names a qubit outside the register, or names one qubit twice.
    #[error("invalid gate {gate}: {reason}")]
    InvalidGate {
        /// The gate, as displayed.
        gate: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A problem, parameter or input that is malformed (wrong length,
    /// out-of-range index, non-finite number, empty search space).
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// The search space of an exact procedure exceeds its limit.
    #[error("search space too large: {what} needs {needed}, the limit is {limit}")]
    SearchSpaceTooLarge {
        /// What was being enumerated.
        what: String,
        /// The size that would be needed (saturating).
        needed: u128,
        /// The limit.
        limit: u128,
    },
    /// A condition nested deeper than the compilers accept.
    #[error("condition nested deeper than {max_depth} levels")]
    TooDeep {
        /// The depth limit.
        max_depth: usize,
    },
    /// The operation does not handle this kind of condition (it would have
    /// to approximate, and does not).
    #[error("unsupported condition: {0}")]
    UnsupportedCondition(String),
    /// A condition could not be evaluated classically in the given context.
    #[error("classical evaluation failed: {0}")]
    Evaluation(String),
    /// A signature, key or digest operation failed, or a signature or chain
    /// did not verify.
    #[error("cryptographic failure: {0}")]
    Crypto(String),
    /// The audit trail did not verify. `index` is the first entry that
    /// failed.
    #[error("audit trail entry {index} failed verification: {reason}")]
    AuditBroken {
        /// Zero-based index of the first failing entry.
        index: usize,
        /// Why it failed.
        reason: String,
    },
    /// The quantum and the classical computation disagreed. This indicates
    /// a defect in the simulator or the compiler and is never expected.
    #[error("internal inconsistency: {0}")]
    Inconsistent(String),
}

impl From<legalis_crypto::CryptoError> for QuantumError {
    fn from(err: legalis_crypto::CryptoError) -> Self {
        QuantumError::Crypto(err.to_string())
    }
}

impl From<crate::EvaluationError> for QuantumError {
    fn from(err: crate::EvaluationError) -> Self {
        QuantumError::Evaluation(err.to_string())
    }
}
