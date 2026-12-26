//! Running a program that the user configured: one request on its standard
//! input, one answer on its standard output, within a time and a size.
//!
//! This is the one runner for back ends that are external programs (a model,
//! a compiler, a text recogniser). What it guarantees:
//!
//! - No shell is involved: the program and its arguments are passed as they
//!   are.
//! - The call returns at the deadline, whatever the program does: every pipe
//!   has a thread of its own, so a program that does not read its input or
//!   fills one of its outputs holds up nothing.
//! - A run is over when the program has ended **and** its outputs are closed;
//!   a process it left behind that keeps them open counts as part of the run.
//! - A run that fails is ended. On Unix the program has a process group of
//!   its own and the whole group is killed; only a process that moved itself
//!   to another group or session survives. On other systems only the program
//!   itself is killed.
//! - An answer longer than the limit is an error, never a shortened answer.
//!
//! ```
//! use legalis_core::subprocess::{ProgramError, UserProgram};
//!
//! let missing = UserProgram::new("/no/such/program").run(b"question".to_vec());
//! assert!(matches!(missing, Err(ProgramError::NotFound { .. })));
//! ```

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// How long a program may take when nothing else is said.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// The longest answer in bytes when nothing else is said.
pub const DEFAULT_MAX_ANSWER_BYTES: u64 = 4 * 1024 * 1024;

/// How much of the error output is kept, in bytes.
const MAX_ERROR_OUTPUT: usize = 64 * 1024;

/// How much of the error output an error quotes, in characters.
const QUOTED_CHARS: usize = 300;

/// A program with its arguments and limits (see the [module
/// documentation](self)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserProgram {
    program: PathBuf,
    args: Vec<OsString>,
    timeout: Duration,
    max_answer_bytes: u64,
}

/// Why there is no answer of a program.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProgramError {
    /// There is no such program: a matter of configuration.
    #[error("there is no program {}", program.display())]
    NotFound {
        /// The configured program.
        program: PathBuf,
    },
    /// The operating system did not start the program.
    #[error("cannot start {}: {source}", program.display())]
    Start {
        /// The configured program.
        program: PathBuf,
        /// What the operating system says.
        source: std::io::Error,
    },
    /// The program did not end within its time and was stopped.
    #[error("no answer within the time limit of {limit:?}")]
    TimedOut {
        /// The configured time.
        limit: Duration,
    },
    /// The answer is longer than allowed.
    #[error("an answer of more than {limit} bytes")]
    AnswerTooLong {
        /// The longest answer allowed.
        limit: u64,
    },
    /// The program ended with a status other than success.
    #[error("ended with {status}: {message}")]
    Failed {
        /// How it ended.
        status: std::process::ExitStatus,
        /// The beginning of its error output, on one line.
        message: String,
    },
    /// Reading from the program or waiting for it failed.
    #[error("the program could not be read: {0}")]
    Io(#[from] std::io::Error),
}

impl UserProgram {
    /// A program: a path, or a bare name that the operating system looks up.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            max_answer_bytes: DEFAULT_MAX_ANSWER_BYTES,
        }
    }

    /// Adds arguments.
    #[must_use]
    pub fn args<A: Into<OsString>>(mut self, args: impl IntoIterator<Item = A>) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets how long a run may take.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets the longest answer that is accepted.
    #[must_use]
    pub fn max_answer_bytes(mut self, max: u64) -> Self {
        self.max_answer_bytes = max;
        self
    }

    /// The program.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Starts the program, writes `request` to it and returns its answer.
    ///
    /// The program need not read the whole request: if it ends with success,
    /// its answer counts.
    ///
    /// # Errors
    ///
    /// See [`ProgramError`].
    pub fn run(&self, request: Vec<u8>) -> Result<Vec<u8>, ProgramError> {
        let start = Instant::now();
        let mut command = Command::new(&self.program);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| {
                let program = self.program.clone();
                match source.kind() {
                    ErrorKind::NotFound => ProgramError::NotFound { program },
                    _ => ProgramError::Start { program, source },
                }
            })?;
        let answer = self.exchange(&mut child, request, start);
        match &answer {
            // It was waited for: its id may name another process by now.
            Ok(_) | Err(ProgramError::Failed { .. }) => {}
            Err(_) => stop(&mut child),
        }
        answer
    }

    fn exchange(
        &self,
        child: &mut Child,
        request: Vec<u8>,
        start: Instant,
    ) -> Result<Vec<u8>, ProgramError> {
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(std::io::Error::other("no pipes to the program").into());
        };
        std::thread::spawn(move || {
            // Fails when the program ends without reading everything; its
            // status and answer are judged below.
            let _ = stdin.write_all(&request);
        });
        let limit = self.max_answer_bytes;
        let answer = on_a_thread(move || {
            let mut bytes = Vec::new();
            let mut stdout = stdout.take(limit.saturating_add(1));
            stdout.read_to_end(&mut bytes).map(|_| bytes)
        });
        let messages = on_a_thread(move || read_beginning(stderr));

        let left = || self.timeout.saturating_sub(start.elapsed());
        let timed_out = || ProgramError::TimedOut {
            limit: self.timeout,
        };
        let receive = |output: Receiver<std::io::Result<Vec<u8>>>| {
            output.recv_timeout(left()).map_err(|e| match e {
                RecvTimeoutError::Timeout => timed_out(),
                RecvTimeoutError::Disconnected => {
                    std::io::Error::other("a reading thread ended early").into()
                }
            })
        };
        let answer = receive(answer)??;
        if answer.len() as u64 > limit {
            return Err(ProgramError::AnswerTooLong { limit });
        }
        let messages = receive(messages)??;
        // Only now, with the outputs closed, may the program be waited for:
        // until then its id names its process group.
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if left().is_zero() {
                return Err(timed_out());
            }
            std::thread::sleep(Duration::from_millis(2).min(left()));
        };
        if !status.success() {
            let message: String = String::from_utf8_lossy(&messages)
                .trim()
                .chars()
                .take(QUOTED_CHARS)
                .collect();
            return Err(ProgramError::Failed {
                status,
                message: crate::text::comment_text(&message),
            });
        }
        Ok(answer)
    }
}

fn on_a_thread(
    read: impl FnOnce() -> std::io::Result<Vec<u8>> + Send + 'static,
) -> Receiver<std::io::Result<Vec<u8>>> {
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        // Nobody listens any more after the deadline.
        let _ = sender.send(read());
    });
    receiver
}

/// Reads a stream to its end and keeps the beginning.
fn read_beginning(mut stream: impl Read) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let count = match stream.read(&mut buffer) {
            Ok(0) => return Ok(kept),
            Ok(count) => count,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let room = MAX_ERROR_OUTPUT.saturating_sub(kept.len());
        kept.extend(buffer.iter().take(count.min(room)));
    }
}

/// Ends a program that was not waited for and, on Unix, its process group.
fn stop(child: &mut Child) {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, kill_process_group};
        if let Some(group) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
            // Fails only when the group has already ended.
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod tests;
