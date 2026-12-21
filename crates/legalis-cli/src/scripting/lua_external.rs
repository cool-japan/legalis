//! The Lua engine: runs scripts through the external `legalis-lua` binary of
//! the `legalis-adapter-lua` quarantine crate, so the CLI itself links no C.
//!
//! One run is one child process: the request JSON goes to its stdin (from a
//! writer thread, so a large request cannot deadlock against a child that
//! writes first), and exactly one response JSON is read from its stdout
//! (bounded; an oversized or malformed response is an error). The parent
//! enforces the timeout as well: the adapter's own watchdog answers at the
//! deadline plus one second, and the parent kills the child a little later
//! if no answer arrived.

use super::engine::{
    EffectiveLimits, EngineKind, FailureKind, ScriptEngine, ScriptError, ScriptFailure,
    ScriptInput, ScriptOutcome, check_permissions, filesystem_root,
};
use super::lua_locate;
use super::lua_protocol::{
    self, LuaFilesystemPermissions, LuaLimits, LuaPermissions, LuaRequest, LuaScriptSource,
    PROTOCOL_VERSION, exit_code,
};
use super::{ScriptContext, ScriptPermissions};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Extra time the parent gives the adapter past the script timeout before
/// killing it (the adapter's watchdog answers after one second).
pub const KILL_GRACE: Duration = Duration::from_secs(3);

/// Wall-clock bound for `legalis-lua validate`.
pub const VALIDATE_TIMEOUT: Duration = Duration::from_secs(60);

/// Cap on the adapter's stderr kept for messages.
const STDERR_CAP: u64 = 64 * 1024;

/// Ceiling of the adapter's error messages (its `MESSAGE_CAP_CEILING`).
const ADAPTER_MESSAGE_CAP: u64 = 64 * 1024;

/// How long to wait for the output pipes to close after the child exited.
const DRAIN_WAIT: Duration = Duration::from_secs(2);

/// Poll interval while waiting for the child.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// The Lua engine backed by the `legalis-lua` binary.
#[derive(Debug, Clone)]
pub struct ExternalLuaEngine {
    program: PathBuf,
    prefix_args: Vec<OsString>,
    kill_grace: Duration,
    max_response_bytes: Option<u64>,
}

impl ExternalLuaEngine {
    /// Locate `legalis-lua` (`LEGALIS_LUA_BIN`, next to this executable,
    /// `PATH`); [`ScriptError::AdapterNotFound`] when it is absent.
    pub fn locate() -> Result<Self, ScriptError> {
        lua_locate::locate_adapter().map(Self::with_binary)
    }

    /// Use the adapter binary at `program`.
    pub fn with_binary(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            prefix_args: Vec::new(),
            kill_grace: KILL_GRACE,
            max_response_bytes: None,
        }
    }

    /// The adapter binary.
    pub fn binary(&self) -> &Path {
        &self.program
    }

    /// The protocol request for one run (permissions already checked).
    pub fn build_request(
        script_name: &str,
        source: String,
        context: &ScriptContext,
        permissions: &ScriptPermissions,
        limits: &EffectiveLimits,
    ) -> Result<LuaRequest, ScriptError> {
        let timeout_ms =
            u64::try_from(limits.timeout.as_millis()).map_err(|_| ScriptError::InvalidLimits {
                message: "timeout is too large".to_string(),
            })?;
        let env: BTreeMap<String, String> = if permissions.env {
            context
                .env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        } else {
            BTreeMap::new()
        };
        let filesystem = if permissions.filesystem {
            LuaFilesystemPermissions {
                read: Vec::new(),
                write: vec![filesystem_root(context).display().to_string()],
            }
        } else {
            LuaFilesystemPermissions::default()
        };
        Ok(LuaRequest {
            protocol_version: PROTOCOL_VERSION,
            script_name: script_name.to_string(),
            script: LuaScriptSource::Source(source),
            args: context.args.clone(),
            env,
            cwd: context.cwd.display().to_string(),
            permissions: LuaPermissions {
                env: permissions.env,
                filesystem,
                network: false,
                process: false,
            },
            limits: LuaLimits {
                timeout_ms,
                memory_bytes: limits.memory_bytes,
                max_output_bytes: limits.max_output_bytes,
            },
        })
    }

    fn command<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.prefix_args).args(args);
        // The adapter never reads its environment; pass only PATH.
        cmd.env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env("PATH", path);
        }
        cmd
    }

    /// Largest response accepted: output and return value are each capped
    /// at `max_output_bytes`, JSON escaping can grow text six-fold, plus the
    /// error message and some slack.
    fn response_cap(&self, limits: &EffectiveLimits) -> u64 {
        self.max_response_bytes.unwrap_or_else(|| {
            limits
                .max_output_bytes
                .saturating_mul(2)
                .saturating_add(ADAPTER_MESSAGE_CAP)
                .saturating_mul(6)
                .saturating_add(64 * 1024)
        })
    }

    fn interpret(
        &self,
        run: ChildRun,
        limits: &EffectiveLimits,
        started: Instant,
        cap: u64,
    ) -> Result<ScriptOutcome, ScriptError> {
        let duration = started.elapsed();
        if run.stdout_overflow {
            return Err(ScriptError::AdapterProtocol {
                message: format!("the response is larger than {cap} bytes"),
            });
        }
        let Some(status) = run.status else {
            return Ok(ScriptOutcome::new(
                EngineKind::Lua,
                String::new(),
                false,
                serde_json::Value::Null,
                Some(ScriptFailure::new(
                    FailureKind::Timeout,
                    format!(
                        "the script did not finish within {} ms and legalis stopped the legalis-lua runner",
                        limits.timeout.as_millis()
                    ),
                )),
                duration,
            ));
        };
        let code = check_exit_status(status, &run.stderr)?;
        let text = String::from_utf8(run.stdout).map_err(|_| ScriptError::AdapterProtocol {
            message: "the response is not UTF-8".to_string(),
        })?;
        let response = lua_protocol::parse_response(text.trim_end()).map_err(|message| {
            ScriptError::AdapterProtocol {
                message: with_stderr(message, &run.stderr),
            }
        })?;
        match (code, response.success, response.error) {
            (exit_code::SUCCESS, true, None) => Ok(ScriptOutcome::new(
                EngineKind::Lua,
                response.output,
                response.output_truncated,
                response.value,
                None,
                duration,
            )),
            (exit_code::SCRIPT_ERROR | exit_code::LIMIT_EXCEEDED, false, Some(error)) => {
                let kind =
                    failure_kind(&error.kind).ok_or_else(|| ScriptError::AdapterProtocol {
                        message: format!("unknown error kind `{}`", error.kind),
                    })?;
                if kind.exit_code() != code {
                    return Err(ScriptError::AdapterProtocol {
                        message: format!(
                            "exit code {code} does not match error kind `{}`",
                            error.kind
                        ),
                    });
                }
                Ok(ScriptOutcome::new(
                    EngineKind::Lua,
                    response.output,
                    response.output_truncated,
                    response.value,
                    Some(ScriptFailure::new(kind, error.message)),
                    duration,
                ))
            }
            (exit_code::PROTOCOL_ERROR, false, Some(error)) => Err(ScriptError::AdapterRejected {
                kind: error.kind,
                message: error.message,
            }),
            (code, success, error) => Err(ScriptError::AdapterProtocol {
                message: format!(
                    "exit code {code} does not match the response (success = {success}, error = {})",
                    error.map_or_else(|| "none".to_string(), |e| e.kind)
                ),
            }),
        }
    }
}

/// Map an adapter error kind of a script failure.
fn failure_kind(kind: &str) -> Option<FailureKind> {
    Some(match kind {
        "syntax" => FailureKind::Syntax,
        "runtime" => FailureKind::Runtime,
        "permission_denied" => FailureKind::PermissionDenied,
        "return_value" => FailureKind::ReturnValue,
        "timeout" => FailureKind::Timeout,
        "memory_limit" => FailureKind::MemoryLimit,
        "output_limit" => FailureKind::OutputLimit,
        _ => return None,
    })
}

/// Accept the exit codes that carry a response (0, 1, 3, 4); turn usage,
/// internal, unknown codes and signals into [`ScriptError::AdapterFailed`].
fn check_exit_status(status: ExitStatus, stderr: &str) -> Result<i32, ScriptError> {
    match status.code() {
        Some(
            code @ (exit_code::SUCCESS
            | exit_code::SCRIPT_ERROR
            | exit_code::LIMIT_EXCEEDED
            | exit_code::PROTOCOL_ERROR),
        ) => Ok(code),
        Some(exit_code::USAGE) => Err(ScriptError::AdapterFailed {
            status: "exit code 2, usage error".to_string(),
            stderr: stderr.to_string(),
        }),
        Some(exit_code::INTERNAL) => Err(ScriptError::AdapterFailed {
            status: "exit code 5, internal error".to_string(),
            stderr: stderr.to_string(),
        }),
        Some(other) => Err(ScriptError::AdapterFailed {
            status: format!("unexpected exit code {other}"),
            stderr: stderr.to_string(),
        }),
        None => Err(ScriptError::AdapterFailed {
            status: "terminated by a signal".to_string(),
            stderr: stderr.to_string(),
        }),
    }
}

fn with_stderr(message: String, stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        message
    } else {
        format!("{message} (adapter stderr: {stderr})")
    }
}

/// Strip the `legalis-lua: ` prefix and an optional `kind: ` from a
/// diagnostic line of `legalis-lua validate`.
fn validate_message(stderr: &str, kind: &str) -> String {
    let text = stderr.trim();
    let text = text.strip_prefix("legalis-lua: ").unwrap_or(text);
    let text = text
        .strip_prefix(kind)
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(text);
    text.to_string()
}

impl ScriptEngine for ExternalLuaEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::Lua
    }

    fn validate(&self, script: &ScriptInput) -> Result<(), ScriptError> {
        let temp;
        let path: PathBuf = match script {
            ScriptInput::File(path) => path.clone(),
            ScriptInput::Source { code, .. } => {
                let mut file = tempfile::Builder::new()
                    .prefix("legalis-validate-")
                    .suffix(".lua")
                    .tempfile()
                    .map_err(|source| ScriptError::Io {
                        path: std::env::temp_dir().display().to_string(),
                        source,
                    })?;
                file.write_all(code.as_bytes())
                    .and_then(|()| file.flush())
                    .map_err(|source| ScriptError::Io {
                        path: file.path().display().to_string(),
                        source,
                    })?;
                temp = file;
                temp.path().to_path_buf()
            }
        };
        // `--` keeps a file name such as `-h.lua` from being read as an option.
        let cmd = self.command([OsStr::new("validate"), OsStr::new("--"), path.as_os_str()]);
        let run = run_child(cmd, None, STDERR_CAP, VALIDATE_TIMEOUT)?;
        let Some(status) = run.status else {
            return Err(ScriptError::AdapterFailed {
                status: format!(
                    "validation did not finish within {} s",
                    VALIDATE_TIMEOUT.as_secs()
                ),
                stderr: run.stderr,
            });
        };
        match status.code() {
            // Exit 0 counts only with the adapter's confirmation line: a
            // help or version text also exits 0.
            Some(exit_code::SUCCESS) if run.stdout.starts_with(b"valid:") => Ok(()),
            Some(exit_code::SUCCESS) => Err(ScriptError::AdapterFailed {
                status: "exit code 0 without a \"valid:\" confirmation".to_string(),
                stderr: String::from_utf8_lossy(&run.stdout).into_owned(),
            }),
            Some(exit_code::SCRIPT_ERROR) => Err(ScriptError::Syntax {
                engine: EngineKind::Lua,
                message: validate_message(&run.stderr, "syntax"),
            }),
            Some(exit_code::PROTOCOL_ERROR) => {
                let message = validate_message(&run.stderr, "");
                let (kind, message) = message
                    .split_once(": ")
                    .map_or(("io".to_string(), message.clone()), |(k, m)| {
                        (k.to_string(), m.to_string())
                    });
                Err(ScriptError::AdapterRejected { kind, message })
            }
            _ => Err(check_exit_status(status, &run.stderr)
                .err()
                .unwrap_or_else(|| ScriptError::AdapterFailed {
                    status: format!("unexpected exit status {status}"),
                    stderr: run.stderr.clone(),
                })),
        }
    }

    fn execute(
        &self,
        script: &ScriptInput,
        context: &ScriptContext,
        permissions: &ScriptPermissions,
    ) -> Result<ScriptOutcome, ScriptError> {
        check_permissions(EngineKind::Lua, permissions, context)?;
        let limits = EffectiveLimits::from_permissions(permissions)?;
        let source = script.load()?;
        let request = Self::build_request(&script.name(), source, context, permissions, &limits)?;
        let body = serde_json::to_vec(&request).map_err(|e| ScriptError::AdapterProtocol {
            message: format!("cannot encode the request: {e}"),
        })?;
        let mut cmd = self.command(["run"]);
        if context.cwd.is_dir() {
            cmd.current_dir(&context.cwd);
        }
        let cap = self.response_cap(&limits);
        let started = Instant::now();
        let run = run_child(
            cmd,
            Some(body),
            cap,
            limits.timeout.saturating_add(self.kill_grace),
        )?;
        self.interpret(run, &limits, started, cap)
    }
}

/// What a finished (or killed) child produced.
#[derive(Debug)]
struct ChildRun {
    /// `None` when the parent killed the child at the deadline.
    status: Option<ExitStatus>,
    stdout: Vec<u8>,
    stdout_overflow: bool,
    stderr: String,
}

/// Read at most `cap` bytes; set `overflow` and stop (closing the pipe)
/// when more arrive.
fn read_capped(mut pipe: impl Read, cap: u64, overflow: &AtomicBool) -> Vec<u8> {
    let mut bytes = Vec::new();
    let read = pipe
        .by_ref()
        .take(cap.saturating_add(1))
        .read_to_end(&mut bytes);
    if read.is_ok() && u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
        overflow.store(true, Ordering::SeqCst);
        bytes.truncate(usize::try_from(cap).unwrap_or(usize::MAX));
    }
    bytes
}

/// Spawn `cmd`, feed `stdin` from a writer thread, read stdout (at most
/// `stdout_cap` bytes) and stderr on reader threads, and kill the child
/// when `deadline` passes or stdout overflows. Never waits unboundedly.
fn run_child(
    mut cmd: Command,
    stdin: Option<Vec<u8>>,
    stdout_cap: u64,
    deadline: Duration,
) -> Result<ChildRun, ScriptError> {
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .spawn()
        .map_err(|source| ScriptError::AdapterSpawn { program, source })?;

    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // A child that exits without reading makes this fail with EPIPE,
        // which is fine: its response (or exit code) tells what happened.
        thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
        });
    }

    let overflow = Arc::new(AtomicBool::new(false));
    let (out_tx, out_rx) = mpsc::channel();
    if let Some(pipe) = child.stdout.take() {
        let overflow = Arc::clone(&overflow);
        thread::spawn(move || {
            let _ = out_tx.send(read_capped(pipe, stdout_cap, &overflow));
        });
    }
    let (err_tx, err_rx) = mpsc::channel();
    if let Some(pipe) = child.stderr.take() {
        thread::spawn(move || {
            let ignore = AtomicBool::new(false);
            let mut bytes = read_capped(pipe, STDERR_CAP, &ignore);
            if ignore.load(Ordering::SeqCst) {
                bytes.extend_from_slice(b"...");
            }
            let _ = err_tx.send(bytes);
        });
    }

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
        if overflow.load(Ordering::SeqCst) {
            let _ = child.kill();
            break child.wait().ok();
        }
        if started.elapsed() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(POLL_INTERVAL);
    };

    let stdout = out_rx.recv_timeout(DRAIN_WAIT).ok();
    let stderr = err_rx.recv_timeout(DRAIN_WAIT).unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    let stdout_overflow = overflow.load(Ordering::SeqCst);
    let Some(stdout) = stdout else {
        if status.is_none() {
            return Ok(ChildRun {
                status,
                stdout: Vec::new(),
                stdout_overflow,
                stderr,
            });
        }
        return Err(ScriptError::AdapterProtocol {
            message: with_stderr(
                "the adapter exited but its stdout stayed open".to_string(),
                &stderr,
            ),
        });
    };
    Ok(ChildRun {
        status,
        stdout,
        stdout_overflow,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn context(dir: &Path) -> ScriptContext {
        ScriptContext {
            args: vec!["a".to_string(), "b".to_string()],
            env: HashMap::new(),
            cwd: dir.to_path_buf(),
        }
    }

    fn permissions(timeout: u64) -> ScriptPermissions {
        ScriptPermissions {
            timeout,
            ..ScriptPermissions::default()
        }
    }

    #[test]
    fn request_converts_manifest_permissions() {
        let dir = std::env::temp_dir();
        let mut ctx = context(&dir);
        ctx.env.insert("LANG".to_string(), "en".to_string());
        let perms = ScriptPermissions {
            filesystem: true,
            env: true,
            timeout: 7,
            memory_limit: 3,
            ..ScriptPermissions::default()
        };
        let limits = EffectiveLimits::from_permissions(&perms).expect("limits");
        let request =
            ExternalLuaEngine::build_request("s", "return 1".to_string(), &ctx, &perms, &limits)
                .expect("request");
        assert_eq!(request.limits.timeout_ms, 7000);
        assert_eq!(request.limits.memory_bytes, 3 * 1024 * 1024);
        assert_eq!(
            request.permissions.filesystem.write,
            vec![dir.display().to_string()]
        );
        assert!(request.permissions.filesystem.read.is_empty());
        assert_eq!(request.env.get("LANG").map(String::as_str), Some("en"));
        assert!(!request.permissions.network && !request.permissions.process);

        let plain = ScriptPermissions::default();
        let limits = EffectiveLimits::from_permissions(&plain).expect("limits");
        let request =
            ExternalLuaEngine::build_request("s", String::new(), &context(&dir), &plain, &limits)
                .expect("request");
        assert!(request.env.is_empty());
        assert!(request.permissions.filesystem.write.is_empty());
        assert_eq!(request.limits.timeout_ms, 30_000);
    }

    #[test]
    fn refused_permissions_never_spawn() {
        // The program does not exist: reaching spawn would be AdapterSpawn.
        let root = tempfile::TempDir::new().expect("tempdir");
        let engine = ExternalLuaEngine::with_binary(root.path().join("absent"));
        let perms = ScriptPermissions {
            network: true,
            ..ScriptPermissions::default()
        };
        let result = engine.execute(
            &ScriptInput::source("s", "print(1)"),
            &context(root.path()),
            &perms,
        );
        assert!(matches!(
            result,
            Err(ScriptError::UnsupportedPermission {
                permission: "network",
                ..
            })
        ));
    }

    #[test]
    fn spawn_failure_is_typed() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let engine = ExternalLuaEngine::with_binary(root.path().join("absent"));
        let result = engine.execute(
            &ScriptInput::source("s", "print(1)"),
            &context(root.path()),
            &ScriptPermissions::default(),
        );
        assert!(matches!(result, Err(ScriptError::AdapterSpawn { .. })));
    }

    #[cfg(unix)]
    fn shell_engine(script: &str) -> ExternalLuaEngine {
        ExternalLuaEngine {
            program: PathBuf::from("sh"),
            prefix_args: vec![
                OsString::from("-c"),
                OsString::from(script),
                OsString::from("sh"),
            ],
            kill_grace: Duration::from_millis(200),
            max_response_bytes: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn parent_kills_a_hanging_adapter() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let engine = shell_engine("while :; do :; done");
        let started = Instant::now();
        let outcome = engine
            .execute(
                &ScriptInput::source("s", "x"),
                &context(root.path()),
                &permissions(1),
            )
            .expect("outcome");
        assert!(started.elapsed() < Duration::from_secs(10));
        let failure = outcome.failure.expect("failure");
        assert_eq!(failure.kind, FailureKind::Timeout);
        assert_eq!(outcome.result.exit_code, 3);
    }

    #[cfg(unix)]
    #[test]
    fn malformed_response_is_an_error() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let engine = shell_engine("printf 'not json'; exit 0");
        let result = engine.execute(
            &ScriptInput::source("s", "x"),
            &context(root.path()),
            &permissions(5),
        );
        assert!(
            matches!(result, Err(ScriptError::AdapterProtocol { .. })),
            "{result:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn exit_code_must_match_the_response() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let ok = r#"{"protocol_version":1,"success":true,"output":"hi\n","output_truncated":false,"value":7,"error":null,"duration_ms":0}"#;
        // Success body with a failure exit code.
        let engine = shell_engine(&format!("printf '%s' '{ok}'; exit 1"));
        let result = engine.execute(
            &ScriptInput::source("s", "x"),
            &context(root.path()),
            &permissions(5),
        );
        assert!(matches!(result, Err(ScriptError::AdapterProtocol { .. })));

        // Consistent success.
        let engine = shell_engine(&format!("printf '%s' '{ok}'; exit 0"));
        let outcome = engine
            .execute(
                &ScriptInput::source("s", "x"),
                &context(root.path()),
                &permissions(5),
            )
            .expect("outcome");
        assert!(outcome.is_success());
        assert_eq!(outcome.result.stdout, "hi\n");
        assert_eq!(outcome.value, serde_json::json!(7));

        // A limit failure.
        let limit = r#"{"protocol_version":1,"success":false,"output":"","output_truncated":true,"value":null,"error":{"kind":"output_limit","message":"too much"},"duration_ms":0}"#;
        let engine = shell_engine(&format!("printf '%s' '{limit}'; exit 3"));
        let outcome = engine
            .execute(
                &ScriptInput::source("s", "x"),
                &context(root.path()),
                &permissions(5),
            )
            .expect("outcome");
        assert_eq!(outcome.result.exit_code, 3);
        assert!(outcome.output_truncated);
        assert_eq!(
            outcome.failure.map(|f| f.kind),
            Some(FailureKind::OutputLimit)
        );

        // A protocol rejection is a typed error.
        let rejected = r#"{"protocol_version":1,"success":false,"output":"","output_truncated":false,"value":null,"error":{"kind":"unsupported_permission","message":"network"},"duration_ms":0}"#;
        let engine = shell_engine(&format!("printf '%s' '{rejected}'; exit 4"));
        let result = engine.execute(
            &ScriptInput::source("s", "x"),
            &context(root.path()),
            &permissions(5),
        );
        assert!(matches!(result, Err(ScriptError::AdapterRejected { .. })));

        // Internal error and usage error exit codes.
        for code in [2, 5, 9] {
            let engine = shell_engine(&format!("echo oops >&2; exit {code}"));
            let result = engine.execute(
                &ScriptInput::source("s", "x"),
                &context(root.path()),
                &permissions(5),
            );
            assert!(
                matches!(result, Err(ScriptError::AdapterFailed { .. })),
                "{code}: {result:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn oversized_response_is_an_error_and_stops_the_child() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let mut engine =
            shell_engine("while :; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done");
        engine.max_response_bytes = Some(4096);
        let started = Instant::now();
        let result = engine.execute(
            &ScriptInput::source("s", "x"),
            &context(root.path()),
            &permissions(30),
        );
        assert!(
            matches!(result, Err(ScriptError::AdapterProtocol { ref message }) if message.contains("larger than")),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn large_stdin_does_not_deadlock() {
        // `cat` echoes stdin to stdout while reading it: a parent writing
        // the whole request before reading would deadlock on full pipes.
        let mut cmd = Command::new("cat");
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env_clear().env("PATH", path);
        }
        let input: Vec<u8> = (0..4 * 1024 * 1024)
            .map(|i| b'a' + (i % 26) as u8)
            .collect();
        let run = run_child(
            cmd,
            Some(input.clone()),
            8 * 1024 * 1024,
            Duration::from_secs(30),
        )
        .expect("run");
        assert!(run.status.is_some_and(|s| s.success()));
        assert!(!run.stdout_overflow);
        assert_eq!(run.stdout, input);
    }

    /// The path must follow `--`, so a file named `-h.lua` is a path to the
    /// adapter and not an option.
    #[cfg(unix)]
    #[test]
    fn validate_passes_the_path_after_a_separator() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let file = root.path().join("-h.lua");
        std::fs::write(&file, "return 1").expect("write");
        let engine = shell_engine(
            "if [ \"$1\" = validate ] && [ \"$2\" = -- ] && [ $# -eq 3 ]; then \
             printf 'valid: %s\\n' \"$3\"; exit 0; fi; echo \"argv: $*\" >&2; exit 2",
        );
        let result = engine.validate(&ScriptInput::File(file));
        assert!(result.is_ok(), "{result:?}");
    }

    /// Exit 0 without the `valid:` confirmation (e.g. clap printing help)
    /// is not a successful validation.
    #[cfg(unix)]
    #[test]
    fn validate_requires_the_confirmation_line() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let file = root.path().join("ok.lua");
        std::fs::write(&file, "return 1").expect("write");
        let engine = shell_engine("echo 'Usage: legalis-lua <COMMAND>'; exit 0");
        let result = engine.validate(&ScriptInput::File(file));
        assert!(
            matches!(result, Err(ScriptError::AdapterFailed { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn validate_messages_drop_prefixes() {
        assert_eq!(
            validate_message(
                "legalis-lua: syntax: bad.lua:1: unexpected symbol\n",
                "syntax"
            ),
            "bad.lua:1: unexpected symbol"
        );
        assert_eq!(validate_message("plain", "syntax"), "plain");
    }
}
