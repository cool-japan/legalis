//! Running and validating scripts.

use crate::convert;
use crate::hostfs::{self, FsGrant, HostDenied};
use crate::limits::{self, LimitExceeded, LimitState};
use crate::output::Output;
use crate::protocol::{
    ErrorInfo, ErrorKind, MAX_TIMEOUT_MS, MIN_MEMORY_BYTES, PROTOCOL_VERSION, Request, Response,
    ScriptSource,
};
use crate::sandbox;
use mlua::chunk::ChunkMode;
use mlua::{Lua, MultiValue, Table, Value};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Largest script file read from disk (and largest request read by the
/// binary): 64 MiB.
pub const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;

/// Memory limit used while compiling for `validate`.
const VALIDATE_MEMORY_BYTES: usize = 256 * 1024 * 1024;

fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Run one request in a fresh sandboxed Lua state and report the outcome.
///
/// Limits are enforced inside the interpreter: the timeout by an
/// instruction-count hook (so it is cooperative: a single long-running C
/// library call, such as a pathological `string.find` pattern, is only
/// interrupted when it returns), memory by the Lua allocator, output by the
/// `print` host function. The `legalis-lua` binary adds a watchdog that
/// ends the process when even that is not enough; hosts that need a hard
/// bound should run the binary rather than call this function in-process.
///
/// Known in-process gaps, both closed by the binary's watchdog:
/// * a single long C library call is not interrupted;
/// * when the hook raises the timeout, mlua (0.11 and 0.12) truncates the interrupted
///   frame from inside the hook, so Lua runs pending `__close` handlers of
///   that frame with hooks disabled; a looping `__close` then never stops.
///
/// Error messages are capped (see [`message_cap`]) so that a script cannot
/// bypass the output cap through `error(huge_string)`.
pub fn run(request: &Request) -> Response {
    let start = Instant::now();
    let mut response = match run_inner(request, start) {
        Ok(response) => response,
        Err(error) => Response::failure(error, elapsed_ms(start)),
    };
    if let Some(error) = response.error.as_mut() {
        truncate_message(
            &mut error.message,
            message_cap(request.limits.max_output_bytes),
        );
    }
    response
}

/// Smallest cap applied to error messages.
const MESSAGE_CAP_FLOOR: usize = 1024;
/// Largest cap applied to error messages (also the cap used by `validate`).
pub const MESSAGE_CAP_CEILING: usize = 64 * 1024;

/// Cap for error messages of a run with the given output cap:
/// `max_output_bytes` clamped to 1 KiB ..= 64 KiB.
pub fn message_cap(max_output_bytes: u64) -> usize {
    usize::try_from(max_output_bytes)
        .unwrap_or(usize::MAX)
        .clamp(MESSAGE_CAP_FLOOR, MESSAGE_CAP_CEILING)
}

/// Cut `message` to at most `cap` bytes (at a char boundary), ending with a
/// marker that says how much was dropped.
fn truncate_message(message: &mut String, cap: usize) {
    if message.len() <= cap {
        return;
    }
    let original_len = message.len();
    let marker = format!(" ... [message truncated from {original_len} bytes]");
    let mut cut = cap.saturating_sub(marker.len());
    while cut > 0 && !message.is_char_boundary(cut) {
        cut -= 1;
    }
    message.truncate(cut);
    message.push_str(&marker);
}

/// Check every request-level constraint.
pub fn check_request(request: &Request) -> Result<(), ErrorInfo> {
    if request.protocol_version != PROTOCOL_VERSION {
        return Err(ErrorInfo::new(
            ErrorKind::UnsupportedProtocolVersion,
            format!(
                "unsupported protocol_version {}; this runner speaks version {PROTOCOL_VERSION}",
                request.protocol_version
            ),
        ));
    }
    if request.permissions.network {
        return Err(ErrorInfo::new(
            ErrorKind::UnsupportedPermission,
            "the network permission is not implemented by this runner; remove it from the script manifest",
        ));
    }
    if request.permissions.process {
        return Err(ErrorInfo::new(
            ErrorKind::UnsupportedPermission,
            "the process permission is not implemented by this runner; remove it from the script manifest",
        ));
    }
    if !request.permissions.env && !request.env.is_empty() {
        return Err(ErrorInfo::new(
            ErrorKind::InvalidRequest,
            "the request carries env entries but permissions.env is false",
        ));
    }
    let limits = &request.limits;
    if limits.timeout_ms == 0 || limits.timeout_ms > MAX_TIMEOUT_MS {
        return Err(ErrorInfo::new(
            ErrorKind::InvalidRequest,
            format!("limits.timeout_ms must be between 1 and {MAX_TIMEOUT_MS}"),
        ));
    }
    if limits.memory_bytes < MIN_MEMORY_BYTES || usize::try_from(limits.memory_bytes).is_err() {
        return Err(ErrorInfo::new(
            ErrorKind::InvalidRequest,
            format!("limits.memory_bytes must be at least {MIN_MEMORY_BYTES}"),
        ));
    }
    Ok(())
}

/// Read the script source named by the request.
pub fn load_source(script: &ScriptSource) -> Result<String, ErrorInfo> {
    match script {
        ScriptSource::Source(text) => Ok(text.clone()),
        ScriptSource::Path(path) => {
            let file = std::fs::File::open(path).map_err(|e| {
                ErrorInfo::new(ErrorKind::Io, format!("cannot open script {path}: {e}"))
            })?;
            let mut bytes = Vec::new();
            file.take(MAX_SOURCE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| {
                    ErrorInfo::new(ErrorKind::Io, format!("cannot read script {path}: {e}"))
                })?;
            if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_SOURCE_BYTES {
                return Err(ErrorInfo::new(
                    ErrorKind::InvalidRequest,
                    format!("script {path} is larger than {MAX_SOURCE_BYTES} bytes"),
                ));
            }
            String::from_utf8(bytes).map_err(|_| {
                ErrorInfo::new(
                    ErrorKind::InvalidRequest,
                    format!("script {path} is not UTF-8 Lua source text"),
                )
            })
        }
    }
}

fn internal(error: &mlua::Error) -> ErrorInfo {
    ErrorInfo::new(
        ErrorKind::Internal,
        format!("sandbox setup failed: {error}"),
    )
}

fn run_inner(request: &Request, start: Instant) -> Result<Response, ErrorInfo> {
    check_request(request)?;
    let source = load_source(&request.script)?;
    let grant = FsGrant::resolve(&request.cwd, &request.permissions.filesystem)?;
    let limits = LimitState::start(
        start,
        request.limits.timeout_ms,
        request.limits.memory_bytes,
        request.limits.max_output_bytes,
    )
    .ok_or_else(|| ErrorInfo::new(ErrorKind::InvalidRequest, "limits.timeout_ms is too large"))?;
    let output = Arc::new(Mutex::new(Output::default()));

    let lua = sandbox::new_state().map_err(|e| internal(&e))?;
    let env = sandbox::build_environment(&lua, &limits).map_err(|e| internal(&e))?;
    install_print(&lua, &env, &limits, &output).map_err(|e| internal(&e))?;
    if let Some(grant) = grant {
        let fs = hostfs::fs_table(&lua, grant, &limits).map_err(|e| internal(&e))?;
        env.raw_set("fs", fs).map_err(|e| internal(&e))?;
    }
    limits.install_hook(&lua).map_err(|e| internal(&e))?;
    let memory = usize::try_from(limits.memory_bytes()).unwrap_or(usize::MAX);
    lua.set_memory_limit(memory).map_err(|e| internal(&e))?;

    let outcome = execute(&lua, &env, request, &source)
        .map_err(|e| classify(&e, &limits))
        .and_then(|values| {
            convert::returned_values(&values, limits.max_output_bytes())
                .map_err(|e| ErrorInfo::new(e.kind, e.message))
        });
    let outcome = match (outcome, limits.tripped()) {
        // A limit that tripped but was swallowed somewhere (for example in
        // a finalizer) still fails the run.
        (Ok(_), Some(kind)) => Err(ErrorInfo::new(kind, limits.message(kind))),
        (other, _) => other,
    };
    // Close the state now (running finalizers under the still-active hook)
    // so that the duration covers all script work.
    drop(env);
    drop(lua);

    let (text, truncated) = match output.lock() {
        Ok(mut out) => (std::mem::take(&mut out.text), out.truncated),
        Err(poisoned) => {
            let mut out = poisoned.into_inner();
            (std::mem::take(&mut out.text), out.truncated)
        }
    };
    let duration_ms = elapsed_ms(start);
    Ok(match outcome {
        Ok(value) => Response {
            protocol_version: PROTOCOL_VERSION,
            success: true,
            output: text,
            output_truncated: truncated,
            value,
            error: None,
            duration_ms,
        },
        Err(error) => Response {
            protocol_version: PROTOCOL_VERSION,
            success: false,
            output: text,
            output_truncated: truncated,
            value: serde_json::Value::Null,
            error: Some(error),
            duration_ms,
        },
    })
}

fn execute(lua: &Lua, env: &Table, request: &Request, source: &str) -> mlua::Result<Vec<Value>> {
    let args = lua.create_sequence_from(request.args.iter().map(String::as_str))?;
    env.raw_set("args", args)?;
    let env_table = lua.create_table()?;
    if request.permissions.env {
        for (key, value) in &request.env {
            env_table.raw_set(key.as_str(), value.as_str())?;
        }
    }
    env.raw_set("env", env_table)?;
    env.raw_set("cwd", request.cwd.as_str())?;

    let function = lua
        .load(source)
        .set_name(format!("={}", request.script_name))
        .set_mode(ChunkMode::Text)
        .set_environment(env.clone())
        .into_function()?;
    let values: MultiValue = function.call(())?;
    Ok(values.into_iter().collect())
}

fn install_print(
    lua: &Lua,
    env: &Table,
    limits: &Arc<LimitState>,
    output: &Arc<Mutex<Output>>,
) -> mlua::Result<()> {
    let limits = Arc::clone(limits);
    let output = Arc::clone(output);
    // The cap is enforced piece by piece while the line is written, and at
    // most the remaining room is copied out of each Lua string (see
    // `output`), so `print(s, s, ...)` cannot amplify host memory. The lock
    // is taken per piece and never held while a value's `__tostring` runs
    // (that metamethod may itself call `print`).
    let print = lua.create_function(move |_lua, values: MultiValue| {
        let cap = usize::try_from(limits.max_output_bytes()).unwrap_or(usize::MAX);
        let lock = || {
            output
                .lock()
                .map_err(|_| mlua::Error::runtime("output buffer is unavailable"))
        };
        for (index, value) in values.iter().enumerate() {
            if index > 0 && !lock()?.push_str("\t", cap) {
                return Err(limits.raise(ErrorKind::OutputLimit));
            }
            let fits = match value {
                Value::String(s) => lock()?.push_bytes(&s.as_bytes(), cap),
                other => {
                    let text = other.to_string()?;
                    lock()?.push_str(&text, cap)
                }
            };
            if !fits {
                return Err(limits.raise(ErrorKind::OutputLimit));
            }
        }
        if !lock()?.push_str("\n", cap) {
            return Err(limits.raise(ErrorKind::OutputLimit));
        }
        Ok(())
    })?;
    env.raw_set("print", print)
}

/// Turn an mlua error into a protocol error, preferring tripped limits.
fn classify(error: &mlua::Error, limits: &LimitState) -> ErrorInfo {
    if let Some(kind) = limits.tripped() {
        return ErrorInfo::new(kind, limits.message(kind));
    }
    if limits::is_memory_error(error) {
        limits.trip(ErrorKind::MemoryLimit);
        return ErrorInfo::new(
            ErrorKind::MemoryLimit,
            limits.message(ErrorKind::MemoryLimit),
        );
    }
    match limits::root_cause(error) {
        mlua::Error::SyntaxError { message, .. } => {
            ErrorInfo::new(ErrorKind::Syntax, message.clone())
        }
        mlua::Error::ExternalError(inner) => {
            if let Some(limit) = inner.downcast_ref::<LimitExceeded>() {
                ErrorInfo::new(limit.kind, limit.message.clone())
            } else if inner.downcast_ref::<HostDenied>().is_some() {
                ErrorInfo::new(ErrorKind::PermissionDenied, error.to_string())
            } else {
                ErrorInfo::new(ErrorKind::Runtime, error.to_string())
            }
        }
        _ => ErrorInfo::new(ErrorKind::Runtime, error.to_string()),
    }
}

/// Compile `source` without running it. Bytecode is rejected.
pub fn validate_source(source: &str, script_name: &str) -> Result<(), ErrorInfo> {
    let lua =
        Lua::new_with(mlua::StdLib::NONE, mlua::LuaOptions::default()).map_err(|e| internal(&e))?;
    lua.set_memory_limit(VALIDATE_MEMORY_BYTES)
        .map_err(|e| internal(&e))?;
    match lua
        .load(source)
        .set_name(format!("={script_name}"))
        .set_mode(ChunkMode::Text)
        .into_function()
    {
        Ok(_function) => Ok(()),
        Err(error) => {
            let mut info = match limits::root_cause(&error) {
                mlua::Error::SyntaxError { message, .. } => {
                    ErrorInfo::new(ErrorKind::Syntax, message.clone())
                }
                mlua::Error::MemoryError(message) => {
                    ErrorInfo::new(ErrorKind::MemoryLimit, message.clone())
                }
                other => ErrorInfo::new(ErrorKind::Syntax, other.to_string()),
            };
            truncate_message(&mut info.message, MESSAGE_CAP_CEILING);
            Err(info)
        }
    }
}
