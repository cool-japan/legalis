//! Running an external proof assistant (Coq / Rocq, Isabelle, ACL2, PVS,
//! Lean) as a subprocess.
//!
//! [`ProverCommand`] writes the proof text to a file in a fresh directory
//! under [`std::env::temp_dir`], runs the configured program on it with a
//! time limit, collects at most a bounded amount of its output, and removes
//! the directory again. A missing program is
//! [`VerifierError::ProverNotInstalled`]; a run past the time limit is
//! reported as [`VerifierError::Timeout`].
//!
//! A run is over when the program has exited **and** its output has ended:
//! a background process that keeps the output open counts as part of the
//! run. The limit covers both. On Unix the program runs in a process group
//! of its own, and at the limit the whole group is killed (a prover's JVM or
//! worker processes too); only a process that moved itself to another group
//! or session survives. On other systems only the started process is
//! killed. Either way the call returns at the limit.
//!
//! Nothing here ever reports a proof as checked: the caller interprets the
//! [`ProverRun`] (exit status and output) for its prover.
//!
//! The program is either a path or a bare name; a bare name is looked up by
//! the operating system in the `PATH` of the process. The input file is
//! appended to the arguments, or substituted for every argument that
//! contains [`INPUT_PLACEHOLDER`].

use crate::error::VerifierError;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The argument text replaced by the input file's path.
pub const INPUT_PLACEHOLDER: &str = "{input}";

/// The default time limit of a run.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// The default bound on the output kept per stream.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1 << 20;

/// The longest accepted input name (the file stem, also the module or theory
/// name for most provers).
pub const MAX_INPUT_NAME_LEN: usize = 128;

/// How to run one external prover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProverCommand {
    prover: String,
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
    max_output_bytes: usize,
    extension: String,
}

/// The outcome of a run that finished within its time limit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProverRun {
    /// The exit code (`None` when the process was ended by a signal).
    pub exit_code: Option<i32>,
    /// Whether the process exited with status zero.
    pub success: bool,
    /// Standard output (lossy UTF-8), at most the configured bound.
    pub stdout: String,
    /// Standard error (lossy UTF-8), at most the configured bound.
    pub stderr: String,
    /// Whether either stream was cut at the bound.
    pub output_truncated: bool,
    /// How long the run took.
    pub elapsed: Duration,
}

impl ProverCommand {
    /// A command for the prover named `prover` (used in errors) that runs
    /// `program` on input files with the extension `extension` (without the
    /// dot, e.g. `v` for Coq).
    pub fn new(
        prover: impl Into<String>,
        program: impl Into<PathBuf>,
        extension: impl Into<String>,
    ) -> Self {
        Self {
            prover: prover.into(),
            program: program.into(),
            args: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            extension: extension.into(),
        }
    }

    /// Adds an argument (before the input file, or with
    /// [`INPUT_PLACEHOLDER`] in it).
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Sets the time limit.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets the bound on the output kept per stream.
    #[must_use]
    pub fn max_output_bytes(mut self, max: usize) -> Self {
        self.max_output_bytes = max;
        self
    }

    /// The prover's name.
    #[must_use]
    pub fn prover(&self) -> &str {
        &self.prover
    }

    /// The program that is run.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The extension of the input file (without the dot).
    #[must_use]
    pub fn extension(&self) -> &str {
        &self.extension
    }

    /// Runs the prover on `text`, written to `<name>.<extension>`. `name`
    /// must be 1 to [`MAX_INPUT_NAME_LEN`] ASCII letters, digits or `_`,
    /// starting with a letter (a valid module / theory name).
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for a bad name;
    /// [`VerifierError::ProverNotInstalled`] when the program does not exist;
    /// [`VerifierError::Timeout`] when the run exceeds the limit (see the
    /// [module documentation](self) for what is killed);
    /// [`VerifierError::Io`] for other operating-system errors.
    pub fn run_on_text(&self, name: &str, text: &str) -> Result<ProverRun, VerifierError> {
        check_name(name)?;
        let dir = std::env::temp_dir().join(format!(
            "legalis-verifier-prover-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir(&dir)?;
        let outcome = self.run_in(&dir, name, text);
        let cleanup = std::fs::remove_dir_all(&dir);
        let run = outcome?;
        cleanup?;
        Ok(run)
    }

    fn run_in(&self, dir: &Path, name: &str, text: &str) -> Result<ProverRun, VerifierError> {
        let input = dir.join(format!("{name}.{}", self.extension));
        std::fs::write(&input, text)?;
        let input_text = input.to_string_lossy().into_owned();
        let mut args: Vec<String> = Vec::with_capacity(self.args.len() + 1);
        let mut substituted = false;
        for arg in &self.args {
            if arg.contains(INPUT_PLACEHOLDER) {
                substituted = true;
                args.push(arg.replace(INPUT_PLACEHOLDER, &input_text));
            } else {
                args.push(arg.clone());
            }
        }
        if !substituted {
            args.push(input_text);
        }
        let start = Instant::now();
        let mut command = Command::new(&self.program);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .args(&args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => VerifierError::ProverNotInstalled {
                    prover: self.prover.clone(),
                    detail: format!("{} was not found", self.program.display()),
                },
                _ => VerifierError::Io(format!("starting {}: {e}", self.program.display())),
            })?;
        let limit = self.max_output_bytes;
        let stdout = child.stdout.take().map(|s| bounded_reader(s, limit));
        let stderr = child.stderr.take().map(|s| bounded_reader(s, limit));
        let outcome = self.wait(&mut child, start, name, stdout, stderr);
        if outcome.is_err() {
            // The child has not been reaped on this path, so its id still
            // names its process group.
            kill_group(&child);
            let _ = child.kill();
            let _ = child.wait();
        }
        outcome
    }

    /// Waits for the output to end and then for the process to exit, both
    /// within the limit counted from `start`.
    fn wait(
        &self,
        child: &mut Child,
        start: Instant,
        name: &str,
        stdout: Option<Reader>,
        stderr: Option<Reader>,
    ) -> Result<ProverRun, VerifierError> {
        let left = || self.timeout.saturating_sub(start.elapsed());
        let timeout = || VerifierError::Timeout {
            what: format!("{} on {name}", self.prover),
            millis: u64::try_from(self.timeout.as_millis()).unwrap_or(u64::MAX),
        };
        let (out, out_cut) = finish_reader(stdout, left())?.ok_or_else(timeout)?;
        let (err, err_cut) = finish_reader(stderr, left())?.ok_or_else(timeout)?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if left().is_zero() {
                return Err(timeout());
            }
            std::thread::sleep(Duration::from_millis(5).min(left()));
        };
        Ok(ProverRun {
            exit_code: status.code(),
            success: status.success(),
            stdout: out,
            stderr: err,
            output_truncated: out_cut || err_cut,
            elapsed: start.elapsed(),
        })
    }
}

/// Kills the process group led by `child`, which must not have been reaped.
#[cfg(unix)]
fn kill_group(child: &Child) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if let Some(group) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
        // Fails only when the group has already ended.
        let _ = kill_process_group(group, Signal::KILL);
    }
}

#[cfg(not(unix))]
fn kill_group(_child: &Child) {}

fn check_name(name: &str) -> Result<(), VerifierError> {
    let mut chars = name.chars();
    let valid = name.len() <= MAX_INPUT_NAME_LEN
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if valid {
        Ok(())
    } else {
        Err(VerifierError::invalid_input(format!(
            "prover input name {name:?} must be 1 to {MAX_INPUT_NAME_LEN} ASCII letters, digits or '_', starting with a letter"
        )))
    }
}

type Output = std::io::Result<(Vec<u8>, bool)>;
type Reader = mpsc::Receiver<Output>;

/// Reads a stream to its end on a thread, keeping at most `limit` bytes. The
/// thread ends when the last process holding the stream closes it.
fn bounded_reader<R: Read + Send + 'static>(mut stream: R, limit: usize) -> Reader {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut read = || -> Output {
            let mut kept = Vec::new();
            let mut cut = false;
            let mut buf = [0u8; 8192];
            loop {
                let n = match stream.read(&mut buf) {
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                };
                if n == 0 {
                    return Ok((kept, cut));
                }
                let room = limit.saturating_sub(kept.len());
                if n > room {
                    cut = true;
                }
                kept.extend_from_slice(&buf[..n.min(room)]);
            }
        };
        // Nobody listens any more after a timeout.
        let _ = sender.send(read());
    });
    receiver
}

/// The text of a stream and whether it was cut, or `None` when the stream
/// has not ended within `limit`.
fn finish_reader(
    reader: Option<Reader>,
    limit: Duration,
) -> Result<Option<(String, bool)>, VerifierError> {
    let Some(reader) = reader else {
        return Ok(Some((String::new(), false)));
    };
    match reader.recv_timeout(limit) {
        Ok(output) => {
            let (bytes, cut) = output?;
            Ok(Some((String::from_utf8_lossy(&bytes).into_owned(), cut)))
        }
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(VerifierError::Io(
            "the output reader thread ended without a result".to_string(),
        )),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A shell script under the temp dir acting as a prover.
    struct Script(PathBuf);

    impl Script {
        fn new(body: &str) -> Result<Self, VerifierError> {
            let path = std::env::temp_dir().join(format!(
                "legalis-verifier-fake-prover-{}.sh",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            Ok(Self(path))
        }
    }

    impl Drop for Script {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn runs_on_the_written_file_and_reports_the_exit_status() -> Result<(), VerifierError> {
        let script = Script::new(
            "grep -q 'Qed.' \"$1\" && echo checked && exit 0; echo 'Error: no proof' >&2; exit 3",
        )?;
        let cmd = ProverCommand::new("coq", &script.0, "v").timeout(Duration::from_secs(20));
        let ok = cmd.run_on_text("Statute_1", "Theorem t : True. Proof. exact I. Qed.")?;
        assert!(ok.success);
        assert_eq!(ok.stdout.trim(), "checked");
        let bad = cmd.run_on_text("Statute_1", "Theorem t : True.")?;
        assert!(!bad.success);
        assert_eq!(bad.exit_code, Some(3));
        assert!(bad.stderr.contains("no proof"));
        Ok(())
    }

    #[test]
    fn placeholder_is_substituted() -> Result<(), VerifierError> {
        let script = Script::new("echo \"$2\"")?;
        let cmd = ProverCommand::new("isabelle", &script.0, "thy")
            .arg("-T")
            .arg("{input}");
        let run = cmd.run_on_text("Theory_1", "theory x begin end")?;
        assert!(
            run.stdout.trim().ends_with("Theory_1.thy"),
            "{}",
            run.stdout
        );
        Ok(())
    }

    #[test]
    fn missing_program_is_prover_not_installed() {
        let missing = std::env::temp_dir().join("legalis-verifier-no-such-prover-binary");
        let err = ProverCommand::new("pvs", missing, "pvs").run_on_text("T", "x");
        assert!(
            matches!(err, Err(VerifierError::ProverNotInstalled { ref prover, .. }) if prover == "pvs")
        );
    }

    #[test]
    fn slow_program_is_killed_at_the_limit() -> Result<(), VerifierError> {
        let script = Script::new("sleep 30")?;
        let start = Instant::now();
        let err = ProverCommand::new("acl2", &script.0, "lisp")
            .timeout(Duration::from_millis(200))
            .run_on_text("T", "x");
        assert!(matches!(err, Err(VerifierError::Timeout { .. })), "{err:?}");
        assert!(start.elapsed() < Duration::from_secs(20));
        Ok(())
    }

    #[test]
    fn output_is_bounded() -> Result<(), VerifierError> {
        let script =
            Script::new("i=0; while [ $i -lt 2000 ]; do echo 0123456789; i=$((i+1)); done")?;
        let run = ProverCommand::new("lean", &script.0, "lean")
            .max_output_bytes(100)
            .timeout(Duration::from_secs(20))
            .run_on_text("T", "x")?;
        assert_eq!(run.stdout.len(), 100);
        assert!(run.output_truncated);
        Ok(())
    }

    #[test]
    fn bad_names_are_refused() {
        let missing =
            std::env::temp_dir().join(format!("legalis-no-prover-{}", uuid::Uuid::new_v4()));
        let cmd = ProverCommand::new("coq", missing, "v");
        for name in ["", "1abc", "../x", "a b", "a.b"] {
            assert!(matches!(
                cmd.run_on_text(name, ""),
                Err(VerifierError::InvalidInput { .. })
            ));
        }
    }

    #[test]
    fn the_work_directory_is_removed() -> Result<(), VerifierError> {
        let script = Script::new("pwd")?;
        let run = ProverCommand::new("coq", &script.0, "v").run_on_text("T", "x")?;
        let dir = PathBuf::from(run.stdout.trim());
        assert!(!dir.exists(), "{} still exists", dir.display());
        Ok(())
    }

    /// A background child that inherits the pipes used to keep the reader
    /// threads, and so the caller, waiting past the limit.
    #[test]
    fn a_grandchild_holding_the_pipes_does_not_outlast_the_limit() -> Result<(), VerifierError> {
        let script = Script::new("sleep 12 &\necho hi\nexit 0")?;
        let start = Instant::now();
        let run = ProverCommand::new("coq", &script.0, "v")
            .timeout(Duration::from_secs(1))
            .run_on_text("T", "x");
        assert!(matches!(run, Err(VerifierError::Timeout { .. })), "{run:?}");
        assert!(start.elapsed() < Duration::from_secs(8));
        Ok(())
    }

    /// The processes the prover started end with it.
    #[test]
    fn the_whole_process_group_is_killed() -> Result<(), VerifierError> {
        let marker = std::env::temp_dir().join(format!(
            "legalis-verifier-survivor-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let script = Script::new(&format!(
            "(sleep 2; echo alive > '{}') &\nsleep 30",
            marker.display()
        ))?;
        let run = ProverCommand::new("coq", &script.0, "v")
            .timeout(Duration::from_millis(300))
            .run_on_text("T", "x");
        assert!(matches!(run, Err(VerifierError::Timeout { .. })), "{run:?}");
        std::thread::sleep(Duration::from_secs(3));
        let survived = marker.exists();
        let _ = std::fs::remove_file(&marker);
        assert!(!survived, "a child of the prover outlived the run");
        Ok(())
    }
}
