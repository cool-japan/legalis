//! The Rhai engine: Pure Rust, in-process, the default for new scripts.
//!
//! Script API (the same as the Lua adapter's, in Rhai syntax):
//!
//! - `args`: array of strings (0-based, unlike Lua's 1-based table);
//! - `env`: map of strings (empty unless the manifest grants `env`);
//! - `cwd`: the working directory as a string;
//! - `print(x)` / `debug(x)`: captured into the run's output;
//! - `date()`: the local date and time (like Lua's `os.date()`);
//! - `fs::read`, `fs::write`, `fs::list`, `fs::exists`: only when the
//!   manifest grants `filesystem`, confined to the working directory;
//! - the value of the last expression (or `return`) is the return value.
//!
//! Not available: `import` (no module resolver), `eval`, `sleep` (it would
//! outlast the timeout).
//!
//! Limits: the wall-clock `timeout` is checked from Rhai's progress callback
//! (and is sticky: once tripped every later operation stops the script, so
//! `try`/`catch` cannot swallow it); an operation budget proportional to the
//! timeout, as a backstop far above what a script reaches within it
//! ([`OPERATIONS_PER_SECOND`]); call depth 64 and expression depth 64; and `memory_limit`,
//! enforced in two ways:
//!
//! - on total heap growth, when the host program registered a heap gauge
//!   with [`register_heap_gauge`] (the `legalis` binary registers its
//!   tracking global allocator): the progress callback stops the script,
//!   stickily like the timeout, as soon as the live heap has grown by more
//!   than the limit since the run started;
//! - on every single value, always (Rhai has no allocator of its own):
//!   strings at a quarter of the limit, at most 16 MiB; arrays and maps at
//!   one element per 64 bytes, at most one million. These caps also bound
//!   how far one operation can overshoot the heap limit between two checks.
//!
//! Without a registered gauge (a library caller that installs no tracking
//! allocator) only the per-value caps apply. Captured output is capped at
//! 1 MiB.

pub use super::heap_gauge::register_heap_gauge;

use super::engine::{
    EffectiveLimits, EngineKind, FailureKind, ScriptEngine, ScriptError, ScriptFailure,
    ScriptInput, ScriptOutcome, check_permissions, filesystem_root,
};
use super::rhai_fs::{DENIED_PREFIX, FsGrant};
use super::{ScriptContext, ScriptPermissions};
use rhai::module_resolvers::DummyModuleResolver;
use rhai::{Array, Dynamic, Engine, EvalAltResult, FLOAT, INT, Map, OptimizationLevel, Scope};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Maximum function call nesting.
pub const MAX_CALL_LEVELS: usize = 64;
/// Maximum expression nesting (global level and inside functions).
pub const MAX_EXPR_DEPTH: usize = 64;
/// Ceiling of the per-string size limit.
pub const MAX_STRING_CEILING: usize = 16 * 1024 * 1024;
/// Ceiling of the per-array and per-map size limits.
pub const MAX_COLLECTION_CEILING: usize = 1_000_000;
/// Operations allowed per second of timeout.
///
/// A backstop behind the wall clock, not a second clock: it is far above
/// what the interpreter reaches (an empty loop runs some tens of millions
/// of operations per second on current hardware), so a script that runs
/// out of time is stopped by the timeout and reported as one, on a fast
/// machine as on a slow one. At 50 million the budget of a one-second
/// timeout was used up in 0.9 s on a fast machine, and the same script
/// ended as "operation limit" there and as "timeout" elsewhere.
pub const OPERATIONS_PER_SECOND: u64 = 1_000_000_000;
/// Maximum nesting of a return value converted to JSON.
const MAX_VALUE_DEPTH: usize = 128;

/// The Rhai engine.
#[derive(Debug, Clone, Copy, Default)]
pub struct RhaiEngine;

/// Shared state of one run, read by the engine callbacks.
struct RunState {
    output: Mutex<OutputBuffer>,
    output_exceeded: AtomicBool,
    deadline: Instant,
    timed_out: AtomicBool,
    denied: Arc<AtomicBool>,
    heap: Option<HeapWatch>,
    memory_exceeded: AtomicBool,
}

/// The heap gauge reading when the script starts running and the allowed
/// growth.
struct HeapWatch {
    gauge: fn() -> u64,
    baseline: AtomicU64,
    limit: u64,
}

impl HeapWatch {
    fn start(gauge: fn() -> u64, limit: u64) -> Self {
        Self {
            gauge,
            baseline: AtomicU64::new(gauge()),
            limit,
        }
    }

    /// Take the baseline again, so that the engine, the compiled script and
    /// the scope (built before evaluation) are not counted.
    fn rebase(&self) {
        self.baseline.store((self.gauge)(), Ordering::SeqCst);
    }

    /// Whether the heap grew by more than the limit since the baseline.
    fn exceeded(&self) -> bool {
        (self.gauge)().saturating_sub(self.baseline.load(Ordering::Relaxed)) > self.limit
    }
}

#[derive(Default)]
struct OutputBuffer {
    text: String,
    cap: usize,
    truncated: bool,
}

impl OutputBuffer {
    /// Append `line` and a newline, copying at most the remaining room (cut
    /// at a UTF-8 boundary). Returns `false` when the cap was hit.
    fn push_line(&mut self, line: &str) -> bool {
        for piece in [line, "\n"] {
            let room = self.cap.saturating_sub(self.text.len());
            if piece.len() <= room {
                self.text.push_str(piece);
            } else {
                let mut cut = room;
                while cut > 0 && !piece.is_char_boundary(cut) {
                    cut -= 1;
                }
                self.text.push_str(&piece[..cut]);
                self.truncated = true;
                return false;
            }
        }
        true
    }
}

impl RunState {
    fn capture(&self, line: &str) {
        let fits = match self.output.lock() {
            Ok(mut output) => output.push_line(line),
            Err(poisoned) => poisoned.into_inner().push_line(line),
        };
        if !fits {
            self.output_exceeded.store(true, Ordering::SeqCst);
        }
    }

    fn take_output(&self) -> (String, bool) {
        let mut guard = match self.output.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        (std::mem::take(&mut guard.text), guard.truncated)
    }
}

fn usize_from(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// Apply the structural limits shared by validation and execution.
fn apply_structural_limits(engine: &mut Engine) {
    engine
        .set_max_call_levels(MAX_CALL_LEVELS)
        .set_max_expr_depths(MAX_EXPR_DEPTH, MAX_EXPR_DEPTH)
        .set_module_resolver(DummyModuleResolver::new())
        .set_max_modules(0);
    engine.disable_symbol("eval");
}

/// The local date and time in the format of Lua's `os.date()`.
fn local_date() -> String {
    chrono::Local::now()
        .format("%a %b %e %H:%M:%S %Y")
        .to_string()
}

fn no_sleep() -> Result<(), Box<EvalAltResult>> {
    Err("sleep is not available to scripts".into())
}

impl RhaiEngine {
    /// A Rhai engine.
    pub fn new() -> Self {
        Self
    }

    /// An engine that can only compile: no host functions, no optimizer.
    fn compiler() -> Engine {
        let mut engine = Engine::new_raw();
        apply_structural_limits(&mut engine);
        engine.set_optimization_level(OptimizationLevel::None);
        engine
    }

    fn runtime(limits: &EffectiveLimits, state: &Arc<RunState>, fs: Option<FsGrant>) -> Engine {
        let mut engine = Engine::new();
        apply_structural_limits(&mut engine);
        engine
            .set_max_operations(
                limits
                    .timeout
                    .as_secs()
                    .max(1)
                    .saturating_mul(OPERATIONS_PER_SECOND),
            )
            .set_max_string_size(usize_from(limits.memory_bytes / 4).min(MAX_STRING_CEILING))
            .set_max_array_size(usize_from(limits.memory_bytes / 64).min(MAX_COLLECTION_CEILING))
            .set_max_map_size(usize_from(limits.memory_bytes / 64).min(MAX_COLLECTION_CEILING));

        let print_state = Arc::clone(state);
        engine.on_print(move |text| print_state.capture(text));
        let debug_state = Arc::clone(state);
        engine.on_debug(move |text, _source, _pos| debug_state.capture(text));
        let progress_state = Arc::clone(state);
        engine.on_progress(move |ops| {
            if progress_state.output_exceeded.load(Ordering::Relaxed) {
                return Some(Dynamic::from("output_limit"));
            }
            if progress_state.memory_exceeded.load(Ordering::Relaxed)
                || progress_state
                    .heap
                    .as_ref()
                    .is_some_and(HeapWatch::exceeded)
            {
                progress_state
                    .memory_exceeded
                    .store(true, Ordering::Relaxed);
                return Some(Dynamic::from("memory_limit"));
            }
            if progress_state.timed_out.load(Ordering::Relaxed)
                || (ops % 64 == 0 && Instant::now() >= progress_state.deadline)
            {
                progress_state.timed_out.store(true, Ordering::Relaxed);
                return Some(Dynamic::from("timeout"));
            }
            None
        });
        engine.register_fn("date", local_date);
        // The `sleep` of the standard package blocks the thread, where the
        // timeout is not checked.
        engine.register_fn("sleep", |_: INT| no_sleep());
        engine.register_fn("sleep", |_: FLOAT| no_sleep());
        if let Some(grant) = fs {
            engine.register_static_module("fs", grant.module().into());
        }
        engine
    }

    fn scope(context: &ScriptContext, permissions: &ScriptPermissions) -> Scope<'static> {
        let args: Array = context.args.iter().cloned().map(Dynamic::from).collect();
        let mut env = Map::new();
        if permissions.env {
            for (key, value) in &context.env {
                env.insert(key.as_str().into(), Dynamic::from(value.clone()));
            }
        }
        let mut scope = Scope::new();
        scope.push_constant("args", args);
        scope.push_constant("env", env);
        scope.push_constant("cwd", context.cwd.display().to_string());
        scope
    }

    fn classify(error: &EvalAltResult, state: &RunState) -> FailureKind {
        match error.unwrap_inner() {
            EvalAltResult::ErrorTerminated(..) => {
                if state.output_exceeded.load(Ordering::SeqCst) {
                    FailureKind::OutputLimit
                } else if state.memory_exceeded.load(Ordering::SeqCst) {
                    FailureKind::MemoryLimit
                } else {
                    FailureKind::Timeout
                }
            }
            EvalAltResult::ErrorTooManyOperations(..) => FailureKind::OperationLimit,
            EvalAltResult::ErrorStackOverflow(..) => FailureKind::DepthLimit,
            EvalAltResult::ErrorDataTooLarge(..) | EvalAltResult::ErrorTooManyVariables(..) => {
                FailureKind::MemoryLimit
            }
            EvalAltResult::ErrorParsing(..) => FailureKind::Syntax,
            EvalAltResult::ErrorRuntime(value, _)
                if state.denied.load(Ordering::SeqCst)
                    && value.to_string().starts_with(DENIED_PREFIX) =>
            {
                FailureKind::PermissionDenied
            }
            _ => FailureKind::Runtime,
        }
    }
}

/// Convert a return value to JSON without running script code.
fn to_json(value: &Dynamic, depth: usize) -> Result<serde_json::Value, String> {
    if depth > MAX_VALUE_DEPTH {
        return Err(format!(
            "return value nests deeper than {MAX_VALUE_DEPTH} levels"
        ));
    }
    if value.is_unit() {
        return Ok(serde_json::Value::Null);
    }
    if let Ok(b) = value.as_bool() {
        return Ok(serde_json::Value::Bool(b));
    }
    if let Ok(i) = value.as_int() {
        return Ok(serde_json::Value::from(i));
    }
    if let Ok(f) = value.as_float() {
        return serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .ok_or_else(|| format!("return value contains the non-finite number {f}"));
    }
    if let Ok(c) = value.as_char() {
        return Ok(serde_json::Value::String(c.to_string()));
    }
    if value.is_string() {
        return Ok(serde_json::Value::String(value.to_string()));
    }
    if value.is_array() {
        let array = value.read_lock::<Array>().ok_or("cannot read array")?;
        return array
            .iter()
            .map(|item| to_json(item, depth + 1))
            .collect::<Result<Vec<_>, _>>()
            .map(serde_json::Value::Array);
    }
    if value.is_blob() {
        let blob = value.read_lock::<rhai::Blob>().ok_or("cannot read blob")?;
        return Ok(serde_json::Value::Array(
            blob.iter().map(|b| serde_json::Value::from(*b)).collect(),
        ));
    }
    if value.is_map() {
        let map = value.read_lock::<Map>().ok_or("cannot read map")?;
        let mut object = serde_json::Map::new();
        for (key, item) in map.iter() {
            object.insert(key.to_string(), to_json(item, depth + 1)?);
        }
        return Ok(serde_json::Value::Object(object));
    }
    Err(format!(
        "a value of type {} cannot be returned as JSON",
        value.type_name()
    ))
}

impl ScriptEngine for RhaiEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::Rhai
    }

    fn validate(&self, script: &ScriptInput) -> Result<(), ScriptError> {
        let source = script.load()?;
        Self::compiler()
            .compile(&source)
            .map(|_| ())
            .map_err(|error| ScriptError::Syntax {
                engine: EngineKind::Rhai,
                message: format!("{}: {error}", script.name()),
            })
    }

    fn execute(
        &self,
        script: &ScriptInput,
        context: &ScriptContext,
        permissions: &ScriptPermissions,
    ) -> Result<ScriptOutcome, ScriptError> {
        self.execute_with_gauge(
            script,
            context,
            permissions,
            super::heap_gauge::registered(),
        )
    }
}

impl RhaiEngine {
    /// [`ScriptEngine::execute`] with an explicit heap gauge (`None`: only
    /// the per-value caps).
    fn execute_with_gauge(
        &self,
        script: &ScriptInput,
        context: &ScriptContext,
        permissions: &ScriptPermissions,
        gauge: Option<fn() -> u64>,
    ) -> Result<ScriptOutcome, ScriptError> {
        check_permissions(EngineKind::Rhai, permissions, context)?;
        let limits = EffectiveLimits::from_permissions(permissions)?;
        let source = script.load()?;
        let started = Instant::now();

        let denied = Arc::new(AtomicBool::new(false));
        let fs = if permissions.filesystem {
            let root = filesystem_root(context);
            Some(
                FsGrant::new(root, limits.memory_bytes / 4, Arc::clone(&denied)).map_err(
                    |source| ScriptError::Io {
                        path: root.display().to_string(),
                        source,
                    },
                )?,
            )
        } else {
            None
        };
        let state = Arc::new(RunState {
            output: Mutex::new(OutputBuffer {
                cap: usize_from(limits.max_output_bytes),
                ..OutputBuffer::default()
            }),
            output_exceeded: AtomicBool::new(false),
            deadline: started + limits.timeout,
            timed_out: AtomicBool::new(false),
            denied,
            heap: gauge.map(|gauge| HeapWatch::start(gauge, limits.memory_bytes)),
            memory_exceeded: AtomicBool::new(false),
        });
        let engine = Self::runtime(&limits, &state, fs);

        let finish = |value: serde_json::Value, failure: Option<ScriptFailure>| {
            let (output, truncated) = state.take_output();
            ScriptOutcome::new(
                EngineKind::Rhai,
                output,
                truncated,
                value,
                failure,
                started.elapsed(),
            )
        };

        let ast = match engine.compile(&source) {
            Ok(ast) => ast,
            Err(error) => {
                return Ok(finish(
                    serde_json::Value::Null,
                    Some(ScriptFailure::new(
                        FailureKind::Syntax,
                        format!("{}: {error}", script.name()),
                    )),
                ));
            }
        };
        let mut scope = Self::scope(context, permissions);
        if let Some(heap) = &state.heap {
            heap.rebase();
        }
        let result = engine.eval_ast_with_scope::<Dynamic>(&mut scope, &ast);
        // Output that overflowed in the last statement leaves no operation
        // for the progress callback to stop; report it here.
        let overflowed = state.output_exceeded.load(Ordering::SeqCst);
        // Likewise for heap growth in the last statement.
        let over_memory = state.memory_exceeded.load(Ordering::SeqCst)
            || state.heap.as_ref().is_some_and(HeapWatch::exceeded);
        Ok(match result {
            Err(error) => {
                let kind = Self::classify(&error, &state);
                finish(
                    serde_json::Value::Null,
                    Some(ScriptFailure::new(kind, error.to_string())),
                )
            }
            Ok(_) if over_memory => finish(
                serde_json::Value::Null,
                Some(ScriptFailure::new(
                    FailureKind::MemoryLimit,
                    format!(
                        "the heap grew by more than the memory limit of {} bytes",
                        limits.memory_bytes
                    ),
                )),
            ),
            Ok(_) if overflowed => finish(
                serde_json::Value::Null,
                Some(ScriptFailure::new(
                    FailureKind::OutputLimit,
                    format!("output exceeded {} bytes", limits.max_output_bytes),
                )),
            ),
            Ok(value) => match to_json(&value, 0) {
                Ok(json) => {
                    let size = serde_json::to_vec(&json).map_or(usize::MAX, |v| v.len());
                    if size > usize_from(limits.max_output_bytes) {
                        finish(
                            serde_json::Value::Null,
                            Some(ScriptFailure::new(
                                FailureKind::OutputLimit,
                                format!(
                                    "the encoded return value exceeds {} bytes",
                                    limits.max_output_bytes
                                ),
                            )),
                        )
                    } else {
                        finish(json, None)
                    }
                }
                Err(message) => finish(
                    serde_json::Value::Null,
                    Some(ScriptFailure::new(FailureKind::ReturnValue, message)),
                ),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;
    use std::time::Duration;

    fn context(dir: &Path) -> ScriptContext {
        ScriptContext {
            args: vec!["first".to_string(), "second".to_string()],
            env: HashMap::new(),
            cwd: dir.to_path_buf(),
        }
    }

    fn run(code: &str, dir: &Path, permissions: &ScriptPermissions) -> ScriptOutcome {
        RhaiEngine::new()
            .execute(
                &ScriptInput::source("t.rhai", code),
                &context(dir),
                permissions,
            )
            .expect("accepted")
    }

    fn failure_kind(outcome: &ScriptOutcome) -> Option<FailureKind> {
        outcome.failure.as_ref().map(|f| f.kind)
    }

    #[test]
    fn script_api_args_cwd_print_and_value() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let outcome = run(
            "print(`n=${args.len()} a0=${args[0]}`); debug(\"dbg\"); #{ n: args.len(), cwd: cwd, env: env.len() }",
            root.path(),
            &ScriptPermissions::default(),
        );
        assert!(outcome.is_success(), "{:?}", outcome.failure);
        assert_eq!(outcome.result.exit_code, 0);
        assert!(outcome.result.stdout.starts_with("n=2 a0=first\n"));
        assert!(outcome.result.stdout.contains("dbg"));
        assert_eq!(outcome.value["n"], serde_json::json!(2));
        assert_eq!(
            outcome.value["cwd"],
            serde_json::json!(root.path().display().to_string())
        );
        assert_eq!(outcome.value["env"], serde_json::json!(0));
    }

    #[test]
    fn env_is_exposed_only_with_the_permission() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let mut ctx = context(root.path());
        ctx.env.insert("LANG".to_string(), "en".to_string());
        let granted = ScriptPermissions {
            env: true,
            ..ScriptPermissions::default()
        };
        let outcome = RhaiEngine::new()
            .execute(&ScriptInput::source("t", "env.LANG"), &ctx, &granted)
            .expect("accepted");
        assert_eq!(outcome.value, serde_json::json!("en"));
        let refused = RhaiEngine::new().execute(
            &ScriptInput::source("t", "1"),
            &ctx,
            &ScriptPermissions::default(),
        );
        assert!(matches!(refused, Err(ScriptError::EnvNotPermitted)));
    }

    #[test]
    fn network_and_process_are_refused() {
        let root = tempfile::TempDir::new().expect("tempdir");
        for perms in [
            ScriptPermissions {
                network: true,
                ..ScriptPermissions::default()
            },
            ScriptPermissions {
                process: true,
                ..ScriptPermissions::default()
            },
        ] {
            let result = RhaiEngine::new().execute(
                &ScriptInput::source("t", "print(\"ran\")"),
                &context(root.path()),
                &perms,
            );
            assert!(matches!(
                result,
                Err(ScriptError::UnsupportedPermission { .. })
            ));
        }
    }

    #[test]
    fn a_script_cannot_sleep_past_its_timeout() {
        let root = tempfile::TempDir::new().expect("tempdir");
        for sleeping in ["sleep(3)", "sleep(3.0)", "Fn(\"sleep\").call(3)"] {
            let started = Instant::now();
            let outcome = run(sleeping, root.path(), &ScriptPermissions::default());
            assert_eq!(
                failure_kind(&outcome),
                Some(FailureKind::Runtime),
                "{sleeping}"
            );
            assert!(started.elapsed().as_secs() < 2, "{sleeping}");
        }
    }

    #[test]
    fn filesystem_is_absent_without_the_permission() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let outcome = run(
            "fs::write(\"x.txt\", \"data\")",
            root.path(),
            &ScriptPermissions::default(),
        );
        assert_eq!(failure_kind(&outcome), Some(FailureKind::Runtime));
        assert!(!root.path().join("x.txt").exists());
    }

    #[test]
    fn filesystem_permission_confines_to_cwd() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let work = root.path().join("work");
        std::fs::create_dir_all(&work).expect("mkdir");
        let perms = ScriptPermissions {
            filesystem: true,
            ..ScriptPermissions::default()
        };
        let outcome = run(
            "fs::write(\"x.txt\", \"data\"); fs::read(\"x.txt\") + fs::list(\".\").len()",
            &work,
            &perms,
        );
        assert!(outcome.is_success(), "{:?}", outcome.failure);
        assert_eq!(outcome.value, serde_json::json!("data1"));

        let outcome = run("fs::write(\"../escape.txt\", \"x\")", &work, &perms);
        assert_eq!(failure_kind(&outcome), Some(FailureKind::PermissionDenied));
        assert!(!root.path().join("escape.txt").exists());
    }

    /// A FIFO in the granted directory must not block `fs::read` or
    /// `fs::write` (both would hang in open, beyond the timeout's reach).
    #[cfg(unix)]
    #[test]
    fn filesystem_refuses_fifos_within_the_deadline() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let fifo = root.path().join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo failed");
        for code in ["fs::read(\"pipe\")", "fs::write(\"pipe\", \"x\")"] {
            let dir = root.path().to_path_buf();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let perms = ScriptPermissions {
                    filesystem: true,
                    timeout: 1,
                    ..ScriptPermissions::default()
                };
                let _ = tx.send(run(code, &dir, &perms));
            });
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(outcome) => {
                    assert!(!outcome.is_success(), "{code} succeeded on a FIFO");
                    let message = outcome
                        .failure
                        .as_ref()
                        .map(|f| f.message.clone())
                        .unwrap_or_default();
                    assert!(message.contains("not a regular file"), "{code}: {message}");
                }
                Err(_) => {
                    // Unblock the stuck thread (open the other end) before failing.
                    let _ = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&fifo);
                    panic!("{code} on a FIFO did not return within 10 s");
                }
            }
        }
    }

    #[test]
    fn imports_and_eval_are_unavailable() {
        let root = tempfile::TempDir::new().expect("tempdir");
        std::fs::write(root.path().join("m.rhai"), "export const X = 1;").expect("write");
        let outcome = run(
            "import \"m\" as m; m::X",
            root.path(),
            &ScriptPermissions::default(),
        );
        assert!(!outcome.is_success());
        let outcome = run(
            "eval(\"1 + 1\")",
            root.path(),
            &ScriptPermissions::default(),
        );
        assert!(!outcome.is_success());
    }

    #[test]
    fn timeout_cannot_be_swallowed_by_try_catch() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let perms = ScriptPermissions {
            timeout: 1,
            ..ScriptPermissions::default()
        };
        let started = Instant::now();
        let outcome = run(
            "fn spin() { loop { } } loop { try { spin(); } catch { } }",
            root.path(),
            &perms,
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(failure_kind(&outcome), Some(FailureKind::Timeout));
        assert_eq!(outcome.result.exit_code, 3);
    }

    #[test]
    fn deep_recursion_hits_the_depth_limit() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let outcome = run(
            "fn f(n) { f(n + 1) } f(0)",
            root.path(),
            &ScriptPermissions::default(),
        );
        assert_eq!(failure_kind(&outcome), Some(FailureKind::DepthLimit));
    }

    #[test]
    fn data_size_limits_follow_memory_limit() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let perms = ScriptPermissions {
            memory_limit: 1,
            ..ScriptPermissions::default()
        };
        // 1 MiB: strings up to 256 KiB, arrays up to 16384 elements.
        let outcome = run("let s = \"x\"; while true { s += s; }", root.path(), &perms);
        assert_eq!(failure_kind(&outcome), Some(FailureKind::MemoryLimit));
        let outcome = run("let a = []; while true { a.push(1); }", root.path(), &perms);
        assert_eq!(failure_kind(&outcome), Some(FailureKind::MemoryLimit));
    }

    /// A fake gauge whose reading grows by 1 MiB per call.
    fn growing_gauge() -> u64 {
        static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        CALLS.fetch_add(1, Ordering::SeqCst) * 1024 * 1024
    }

    /// A gauge whose reading never changes.
    fn flat_gauge() -> u64 {
        7
    }

    #[test]
    fn heap_gauge_growth_beyond_memory_limit_stops_the_script() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let perms = ScriptPermissions {
            memory_limit: 16,
            ..ScriptPermissions::default()
        };
        let started = Instant::now();
        // `try`/`catch` cannot swallow the stop.
        let outcome = RhaiEngine::new()
            .execute_with_gauge(
                &ScriptInput::source("t", "loop { try { let x = 1; } catch { } }"),
                &context(root.path()),
                &perms,
                Some(growing_gauge),
            )
            .expect("accepted");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(failure_kind(&outcome), Some(FailureKind::MemoryLimit));
        assert_eq!(outcome.result.exit_code, 3);

        let outcome = RhaiEngine::new()
            .execute_with_gauge(
                &ScriptInput::source("t", "let n = 0; for i in 0..1000 { n += i; } n"),
                &context(root.path()),
                &perms,
                Some(flat_gauge),
            )
            .expect("accepted");
        assert!(outcome.is_success(), "{:?}", outcome.failure);
        assert_eq!(outcome.value, serde_json::json!(499500));
    }

    #[test]
    fn output_is_capped() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let outcome = run(
            "let s = \"0123456789\"; s.pad(100000, 'x'); loop { print(s); }",
            root.path(),
            &ScriptPermissions::default(),
        );
        assert_eq!(failure_kind(&outcome), Some(FailureKind::OutputLimit));
        assert!(outcome.output_truncated);
        assert!(outcome.result.stdout.len() <= 1024 * 1024);

        // Overflow in the very last statement is still reported.
        let outcome = run(
            "let s = \"y\"; s.pad(2000000, 'y'); print(s)",
            root.path(),
            &ScriptPermissions::default(),
        );
        assert_eq!(failure_kind(&outcome), Some(FailureKind::OutputLimit));
    }

    #[test]
    fn syntax_and_runtime_errors_are_failures() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let outcome = run("let = ;", root.path(), &ScriptPermissions::default());
        assert_eq!(failure_kind(&outcome), Some(FailureKind::Syntax));
        assert_eq!(outcome.result.exit_code, 1);
        let outcome = run("throw \"boom\"", root.path(), &ScriptPermissions::default());
        assert_eq!(failure_kind(&outcome), Some(FailureKind::Runtime));
        assert!(outcome.result.stderr.contains("boom"));
    }

    #[test]
    fn unrepresentable_return_values_fail() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let outcome = run("|x| x + 1", root.path(), &ScriptPermissions::default());
        assert_eq!(failure_kind(&outcome), Some(FailureKind::ReturnValue));
        let outcome = run("1.0 / 0.0", root.path(), &ScriptPermissions::default());
        assert_eq!(failure_kind(&outcome), Some(FailureKind::ReturnValue));
    }

    #[test]
    fn validate_only_compiles() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let marker = root.path().join("marker.txt");
        let file = root.path().join("v.rhai");
        std::fs::write(
            &file,
            "fs::write(\"marker.txt\", \"x\"); print(\"hi\"); date();",
        )
        .expect("write");
        RhaiEngine::new()
            .validate(&ScriptInput::file(&file))
            .expect("valid");
        assert!(!marker.exists());
        let bad = RhaiEngine::new().validate(&ScriptInput::source("b", "let x = ;"));
        assert!(matches!(bad, Err(ScriptError::Syntax { .. })));
    }

    #[test]
    fn date_is_available() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let outcome = run("date()", root.path(), &ScriptPermissions::default());
        assert!(outcome.is_success(), "{:?}", outcome.failure);
        assert!(outcome.value.as_str().is_some_and(|s| !s.is_empty()));
    }
}
