//! Programs that the user configured, run by [`legalis_core::subprocess`]
//! with the errors of this crate.

use std::path::Path;
use std::time::Duration;

use legalis_core::subprocess::{ProgramError, UserProgram};

use super::functions::ChainResult;
use super::types_19::ChainError;

/// A program and the limits of its answer.
pub(crate) struct Program<'p> {
    /// What the program is, for the messages of errors.
    pub(crate) role: &'p str,
    pub(crate) path: &'p Path,
    pub(crate) arguments: &'p [String],
    pub(crate) timeout: Duration,
    /// Longest answer that is read, in bytes.
    pub(crate) limit: u64,
}

impl Program<'_> {
    /// Writes the request to the program and reads its answer.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_not_configured`] recognises when there
    /// is no such program, and other errors when it does not answer, fails or
    /// writes too much.
    pub(crate) fn run(&self, request: Vec<u8>) -> ChainResult<Vec<u8>> {
        UserProgram::new(self.path)
            .args(self.arguments)
            .timeout(self.timeout)
            .max_answer_bytes(self.limit)
            .run(request)
            .map_err(|e| match e {
                ProgramError::NotFound { .. } => {
                    ChainError::not_configured(format!("{}: {e}", self.role))
                }
                _ => failed(self.role, &e.to_string()),
            })
    }
}

/// The error of a program in a role.
pub(crate) fn failed(role: &str, what: &str) -> ChainError {
    ChainError::GenerationError(format!(
        "{role}: {}",
        legalis_core::text::comment_text(what)
    ))
}
