//! Running a program the caller installed, by [`legalis_core::subprocess`]
//! with the errors of this crate.

use crate::{LodError, LodResult};
use legalis_core::subprocess::{ProgramError, UserProgram};
use std::path::Path;
use std::time::Duration;

/// Most bytes of what a program writes.
const MAX_OUTPUT_BYTES: u64 = 64 << 20;

/// Starts `program`, hands it `input` and returns what it writes. `name`
/// begins the messages of errors.
///
/// # Errors
///
/// [`LodError::is_not_configured`] when the program does not exist; another
/// error when it fails, takes longer than `timeout` or writes too much.
pub(crate) fn run(
    name: &str,
    program: &Path,
    args: &[&str],
    input: Vec<u8>,
    timeout: Duration,
) -> LodResult<Vec<u8>> {
    UserProgram::new(program)
        .args(args)
        .timeout(timeout)
        .max_answer_bytes(MAX_OUTPUT_BYTES)
        .run(input)
        .map_err(|e| {
            let what = format!("{name}: {e}");
            match e {
                ProgramError::NotFound { .. } => LodError::not_configured(what),
                _ => LodError::SerializationError(what),
            }
        })
}
