//! The script engine abstraction shared by the Rhai engine (in-process,
//! Pure Rust) and the Lua engine (the `legalis-lua` adapter binary).
//!
//! An engine is chosen per script: by an explicit manifest `engine` field,
//! otherwise by the file extension (`.rhai` -> Rhai, `.lua` -> Lua).
//!
//! Permissions follow one rule for every engine: a permission either unlocks
//! a vetted host function confined by it, or the script is refused with a
//! typed [`ScriptError`]. Nothing is accepted and then ignored.

use super::{ScriptContext, ScriptPermissions, ScriptResult};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Largest script source accepted by any engine (64 MiB).
pub const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;

/// Largest accepted `timeout` permission in seconds (24 h).
pub const MAX_TIMEOUT_SECS: u64 = 24 * 60 * 60;

/// Default cap on captured `print` output (1 MiB), as in the Lua adapter.
pub const DEFAULT_MAX_OUTPUT_BYTES: u64 = 1024 * 1024;

/// A script engine implementation.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum EngineKind {
    /// Rhai, built into the CLI (Pure Rust). The default.
    #[default]
    Rhai,
    /// Lua 5.4, run by the external `legalis-lua` binary of the
    /// `legalis-adapter-lua` crate.
    Lua,
}

impl EngineKind {
    /// Every engine, in preference order.
    pub const ALL: [EngineKind; 2] = [EngineKind::Rhai, EngineKind::Lua];

    /// Short lowercase name (`"rhai"`, `"lua"`), as used in manifests.
    pub fn name(self) -> &'static str {
        match self {
            Self::Rhai => "rhai",
            Self::Lua => "lua",
        }
    }

    /// File extensions (without the dot) handled by this engine.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Rhai => &["rhai"],
            Self::Lua => &["lua"],
        }
    }

    /// The extension used for new scripts.
    pub fn default_extension(self) -> &'static str {
        self.extensions().first().copied().unwrap_or("rhai")
    }

    /// The engine handling the extension `ext` (case-insensitive, no dot).
    pub fn from_extension(ext: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| {
            kind.extensions()
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(ext))
        })
    }

    /// The engine for a script file, chosen by its extension.
    pub fn for_path(path: &Path) -> Result<Self, ScriptError> {
        path.extension()
            .and_then(|ext| ext.to_str())
            .and_then(Self::from_extension)
            .ok_or_else(|| ScriptError::UnknownEngine {
                script: path.display().to_string(),
            })
    }
}

impl fmt::Display for EngineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The script to validate or execute.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScriptInput {
    /// Inline source text with a name for messages.
    Source {
        /// Name used in error messages.
        name: String,
        /// The source text.
        code: String,
    },
    /// A script file.
    File(PathBuf),
}

impl ScriptInput {
    /// Inline source text.
    pub fn source(name: impl Into<String>, code: impl Into<String>) -> Self {
        Self::Source {
            name: name.into(),
            code: code.into(),
        }
    }

    /// A script file.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self::File(path.into())
    }

    /// The name used in messages.
    pub fn name(&self) -> String {
        match self {
            Self::Source { name, .. } => name.clone(),
            Self::File(path) => path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
        }
    }

    /// The source text: inline code, or the file contents (at most
    /// [`MAX_SOURCE_BYTES`], UTF-8).
    pub fn load(&self) -> Result<String, ScriptError> {
        match self {
            Self::Source { code, .. } => Ok(code.clone()),
            Self::File(path) => read_source_file(path),
        }
    }
}

/// Read a script file of at most [`MAX_SOURCE_BYTES`] bytes as UTF-8.
///
/// Only regular files are read: a FIFO, device, socket or directory is
/// refused with [`ScriptError::NotRegularFile`] before it is opened, so it
/// cannot block the caller.
pub fn read_source_file(path: &Path) -> Result<String, ScriptError> {
    use std::io::Read;
    let io_error = |source: std::io::Error| ScriptError::Io {
        path: path.display().to_string(),
        source,
    };
    let file = super::regular_file::open_regular(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_SOURCE_BYTES {
        return Err(ScriptError::ScriptTooLarge {
            script: path.display().to_string(),
            limit: MAX_SOURCE_BYTES,
        });
    }
    String::from_utf8(bytes).map_err(|_| ScriptError::NotUtf8 {
        script: path.display().to_string(),
    })
}

/// Why a script that was accepted did not succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FailureKind {
    /// The script does not compile.
    Syntax,
    /// The script raised an error while running.
    Runtime,
    /// A host function refused access (for example a path outside the
    /// granted directory).
    PermissionDenied,
    /// The return value cannot be represented as JSON.
    ReturnValue,
    /// The wall-clock timeout elapsed.
    Timeout,
    /// The memory limit (or a data-size limit derived from it) was hit.
    MemoryLimit,
    /// Captured output, or the encoded return value, exceeded its cap.
    OutputLimit,
    /// The operation budget was exhausted.
    OperationLimit,
    /// Call or expression nesting went too deep.
    DepthLimit,
}

impl FailureKind {
    /// `true` for resource-limit kinds.
    pub fn is_limit(self) -> bool {
        matches!(
            self,
            Self::Timeout
                | Self::MemoryLimit
                | Self::OutputLimit
                | Self::OperationLimit
                | Self::DepthLimit
        )
    }

    /// Exit code of a script run that failed this way: `3` for limits, `1`
    /// otherwise (the same codes as the `legalis-lua` binary).
    pub fn exit_code(self) -> i32 {
        if self.is_limit() { 3 } else { 1 }
    }

    /// Short snake_case name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Syntax => "syntax",
            Self::Runtime => "runtime",
            Self::PermissionDenied => "permission_denied",
            Self::ReturnValue => "return_value",
            Self::Timeout => "timeout",
            Self::MemoryLimit => "memory_limit",
            Self::OutputLimit => "output_limit",
            Self::OperationLimit => "operation_limit",
            Self::DepthLimit => "depth_limit",
        }
    }
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A script failure: kind and message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ScriptFailure {
    /// Machine-readable kind.
    pub kind: FailureKind,
    /// Human-readable message.
    pub message: String,
}

impl ScriptFailure {
    /// Build a failure.
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for ScriptFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

/// Everything one run produced.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ScriptOutcome {
    /// The engine that ran the script.
    pub engine: EngineKind,
    /// Exit code, captured output, failure message and duration.
    pub result: ScriptResult,
    /// The script's return value as JSON (`null` for none).
    pub value: serde_json::Value,
    /// `true` when the captured output was cut at its cap.
    pub output_truncated: bool,
    /// Set when the script did not succeed.
    pub failure: Option<ScriptFailure>,
}

impl ScriptOutcome {
    /// Assemble an outcome; the [`ScriptResult`] is derived from the parts.
    pub fn new(
        engine: EngineKind,
        output: String,
        output_truncated: bool,
        value: serde_json::Value,
        failure: Option<ScriptFailure>,
        duration: Duration,
    ) -> Self {
        let (exit_code, stderr) = match &failure {
            None => (0, String::new()),
            Some(failure) => (failure.kind.exit_code(), format!("Script error: {failure}")),
        };
        Self {
            engine,
            result: ScriptResult {
                exit_code,
                stdout: output,
                stderr,
                execution_time_ms: duration.as_millis(),
            },
            value,
            output_truncated,
            failure,
        }
    }

    /// `true` when the script succeeded.
    pub fn is_success(&self) -> bool {
        self.failure.is_none()
    }
}

/// Errors that stop a script before (or instead of) running it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ScriptError {
    /// No engine handles the script's file extension.
    #[error(
        "cannot choose a script engine for {script}: use a .rhai file (Rhai, built in) or a .lua file (Lua, through the legalis-lua adapter), or set `engine` in script.toml"
    )]
    UnknownEngine {
        /// The script path or name.
        script: String,
    },
    /// The manifest asks for a permission no engine implements.
    #[error(
        "the script requests the `{permission}` permission, which the {engine} engine does not implement; remove it from [permissions] in script.toml"
    )]
    UnsupportedPermission {
        /// The engine.
        engine: EngineKind,
        /// The permission name (`network`, `process`).
        permission: &'static str,
    },
    /// Environment entries were supplied without the `env` permission.
    #[error(
        "environment variables were passed to the script, but its manifest does not grant `env = true`"
    )]
    EnvNotPermitted,
    /// A limit in the manifest is out of range.
    #[error("invalid script limits: {message}")]
    InvalidLimits {
        /// What is wrong.
        message: String,
    },
    /// Validation found a syntax error.
    #[error("{engine} syntax error: {message}")]
    Syntax {
        /// The engine.
        engine: EngineKind,
        /// The compiler message.
        message: String,
    },
    /// The script file could not be read.
    #[error("cannot read script {path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// The I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The script file is larger than [`MAX_SOURCE_BYTES`].
    #[error("script {script} is larger than {limit} bytes")]
    ScriptTooLarge {
        /// The file.
        script: String,
        /// The limit in bytes.
        limit: u64,
    },
    /// The script file is not UTF-8.
    #[error("script {script} is not valid UTF-8")]
    NotUtf8 {
        /// The file.
        script: String,
    },
    /// The script path names a FIFO, device, socket or directory instead of
    /// a regular file (reading those could block forever or never end).
    #[error("script {path} is not a regular file ({file_type})")]
    NotRegularFile {
        /// The path.
        path: String,
        /// What the path is instead (for example "a FIFO").
        file_type: &'static str,
    },
    /// An installed script's manifest `main` does not name a file inside the
    /// script's own directory (absolute, contains `..`, or resolves
    /// elsewhere through a symbolic link).
    #[error("script {script}: main = \"{main}\" is not allowed: {reason}")]
    InvalidMain {
        /// The script name.
        script: String,
        /// The manifest's `main` value.
        main: String,
        /// Why it was refused.
        reason: String,
    },
    /// The `legalis-lua` binary was not found.
    #[error(
        "Lua scripts need the legalis-lua binary from the legalis-adapter-lua crate, which was not found (searched: {}). Install it with `cargo install legalis-adapter-lua` (or build it in the Legalis workspace with `cargo build -p legalis-adapter-lua`), then put legalis-lua next to the legalis executable or on PATH, or set LEGALIS_LUA_BIN to its path. Rhai scripts (.rhai) need no adapter.",
        searched.join(", ")
    )]
    AdapterNotFound {
        /// Every location that was tried.
        searched: Vec<String>,
    },
    /// The adapter binary could not be started.
    #[error("cannot start the Lua adapter {program}: {source}")]
    AdapterSpawn {
        /// The binary.
        program: String,
        /// The I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The adapter answered with something that is not a valid response.
    #[error("the Lua adapter sent an invalid response: {message}")]
    AdapterProtocol {
        /// What is wrong.
        message: String,
    },
    /// The adapter refused the request (exit code 4).
    #[error("the Lua adapter rejected the request ({kind}): {message}")]
    AdapterRejected {
        /// The adapter's error kind.
        kind: String,
        /// The adapter's message.
        message: String,
    },
    /// The adapter failed internally, was killed by a signal, or reported a
    /// usage error.
    #[error("the Lua adapter failed ({status}): {stderr}")]
    AdapterFailed {
        /// Exit status description.
        status: String,
        /// The adapter's diagnostics (truncated).
        stderr: String,
    },
}

/// A script engine.
pub trait ScriptEngine {
    /// Which engine this is.
    fn kind(&self) -> EngineKind;

    /// Display name of the engine.
    fn name(&self) -> &'static str {
        self.kind().name()
    }

    /// File extensions handled by the engine.
    fn extensions(&self) -> &'static [&'static str] {
        self.kind().extensions()
    }

    /// Compile the script without executing any of it.
    fn validate(&self, script: &ScriptInput) -> Result<(), ScriptError>;

    /// Run the script. Script failures (syntax, runtime, limits) are an
    /// `Ok` outcome with [`ScriptOutcome::failure`] set; `Err` means the
    /// script was refused or could not be run at all.
    fn execute(
        &self,
        script: &ScriptInput,
        context: &ScriptContext,
        permissions: &ScriptPermissions,
    ) -> Result<ScriptOutcome, ScriptError>;
}

/// Limits derived from [`ScriptPermissions`], checked for range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveLimits {
    /// Wall-clock timeout.
    pub timeout: Duration,
    /// Memory limit in bytes.
    pub memory_bytes: u64,
    /// Cap on captured output (and on the encoded return value).
    pub max_output_bytes: u64,
}

impl EffectiveLimits {
    /// Convert the manifest values (`timeout` in seconds, `memory_limit` in
    /// MiB), rejecting zero and out-of-range values.
    pub fn from_permissions(permissions: &ScriptPermissions) -> Result<Self, ScriptError> {
        if permissions.timeout == 0 || permissions.timeout > MAX_TIMEOUT_SECS {
            return Err(ScriptError::InvalidLimits {
                message: format!(
                    "timeout must be between 1 and {MAX_TIMEOUT_SECS} seconds, got {}",
                    permissions.timeout
                ),
            });
        }
        let memory_bytes = u64::try_from(permissions.memory_limit)
            .ok()
            .filter(|mb| *mb > 0)
            .and_then(|mb| mb.checked_mul(1024 * 1024))
            .ok_or_else(|| ScriptError::InvalidLimits {
                message: format!(
                    "memory_limit must be a positive number of MiB, got {}",
                    permissions.memory_limit
                ),
            })?;
        Ok(Self {
            timeout: Duration::from_secs(permissions.timeout),
            memory_bytes,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        })
    }
}

/// Apply the permission rule shared by all engines: `network` and `process`
/// are not implemented and are refused; environment entries require `env`.
pub fn check_permissions(
    engine: EngineKind,
    permissions: &ScriptPermissions,
    context: &ScriptContext,
) -> Result<(), ScriptError> {
    if permissions.network {
        return Err(ScriptError::UnsupportedPermission {
            engine,
            permission: "network",
        });
    }
    if permissions.process {
        return Err(ScriptError::UnsupportedPermission {
            engine,
            permission: "process",
        });
    }
    if !permissions.env && !context.env.is_empty() {
        return Err(ScriptError::EnvNotPermitted);
    }
    Ok(())
}

/// The directory a `filesystem = true` grant confines file access to: the
/// script's working directory (`ScriptContext::cwd`).
pub fn filesystem_root(context: &ScriptContext) -> &Path {
    &context.cwd
}

/// An engine instance for `kind`. The Lua engine locates the `legalis-lua`
/// binary and fails with [`ScriptError::AdapterNotFound`] when it is absent.
pub fn engine_for(kind: EngineKind) -> Result<Box<dyn ScriptEngine>, ScriptError> {
    match kind {
        EngineKind::Rhai => Ok(Box::new(super::rhai_engine::RhaiEngine::new())),
        EngineKind::Lua => Ok(Box::new(super::lua_external::ExternalLuaEngine::locate()?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn context() -> ScriptContext {
        ScriptContext {
            args: Vec::new(),
            env: HashMap::new(),
            cwd: std::env::temp_dir(),
        }
    }

    #[test]
    fn engine_is_chosen_by_extension() {
        assert_eq!(
            EngineKind::for_path(Path::new("a/main.rhai")).ok(),
            Some(EngineKind::Rhai)
        );
        assert_eq!(
            EngineKind::for_path(Path::new("main.LUA")).ok(),
            Some(EngineKind::Lua)
        );
        assert!(matches!(
            EngineKind::for_path(Path::new("main.py")),
            Err(ScriptError::UnknownEngine { .. })
        ));
        assert!(EngineKind::for_path(Path::new("main")).is_err());
    }

    #[test]
    fn engine_kind_serde_names() {
        let kind: EngineKind = serde_json::from_str("\"lua\"").expect("parse");
        assert_eq!(kind, EngineKind::Lua);
        assert_eq!(
            serde_json::to_string(&EngineKind::Rhai).expect("encode"),
            "\"rhai\""
        );
        assert!(serde_json::from_str::<EngineKind>("\"python\"").is_err());
    }

    #[test]
    fn network_and_process_are_refused() {
        let ctx = context();
        let network = ScriptPermissions {
            network: true,
            ..ScriptPermissions::default()
        };
        assert!(matches!(
            check_permissions(EngineKind::Rhai, &network, &ctx),
            Err(ScriptError::UnsupportedPermission {
                permission: "network",
                ..
            })
        ));
        let process = ScriptPermissions {
            process: true,
            ..ScriptPermissions::default()
        };
        assert!(matches!(
            check_permissions(EngineKind::Lua, &process, &ctx),
            Err(ScriptError::UnsupportedPermission {
                permission: "process",
                ..
            })
        ));
    }

    #[test]
    fn env_entries_need_the_env_permission() {
        let mut ctx = context();
        ctx.env.insert("K".to_string(), "V".to_string());
        assert!(matches!(
            check_permissions(EngineKind::Rhai, &ScriptPermissions::default(), &ctx),
            Err(ScriptError::EnvNotPermitted)
        ));
        let granted = ScriptPermissions {
            env: true,
            ..ScriptPermissions::default()
        };
        assert!(check_permissions(EngineKind::Rhai, &granted, &ctx).is_ok());
    }

    #[test]
    fn limits_are_converted_and_checked() {
        let defaults = ScriptPermissions {
            timeout: 30,
            memory_limit: 100,
            ..ScriptPermissions::default()
        };
        let limits = EffectiveLimits::from_permissions(&defaults).expect("valid");
        assert_eq!(limits.timeout, Duration::from_secs(30));
        assert_eq!(limits.memory_bytes, 100 * 1024 * 1024);
        assert_eq!(limits.max_output_bytes, DEFAULT_MAX_OUTPUT_BYTES);

        let zero_timeout = ScriptPermissions {
            timeout: 0,
            ..defaults.clone()
        };
        assert!(EffectiveLimits::from_permissions(&zero_timeout).is_err());
        let zero_memory = ScriptPermissions {
            memory_limit: 0,
            ..defaults.clone()
        };
        assert!(EffectiveLimits::from_permissions(&zero_memory).is_err());
        let huge_memory = ScriptPermissions {
            memory_limit: usize::MAX,
            ..defaults
        };
        assert!(EffectiveLimits::from_permissions(&huge_memory).is_err());
    }

    #[test]
    fn failure_exit_codes_match_the_adapter() {
        assert_eq!(FailureKind::Runtime.exit_code(), 1);
        assert_eq!(FailureKind::Syntax.exit_code(), 1);
        assert_eq!(FailureKind::Timeout.exit_code(), 3);
        assert_eq!(FailureKind::OutputLimit.exit_code(), 3);
    }

    #[test]
    fn missing_adapter_error_names_the_adapter() {
        let error = ScriptError::AdapterNotFound {
            searched: vec!["PATH".to_string()],
        };
        let text = error.to_string();
        assert!(text.contains("legalis-adapter-lua"));
        assert!(text.contains("LEGALIS_LUA_BIN"));
    }
}
