//! Versioned JSON contract between a host (the `legalis` CLI) and the
//! `legalis-lua` runner.
//!
//! The host writes one [`Request`] as JSON to the runner's stdin and reads one
//! [`Response`] as JSON from its stdout. Every message carries
//! `protocol_version`; a runner rejects any version other than
//! [`PROTOCOL_VERSION`] with [`ErrorKind::UnsupportedProtocolVersion`] before
//! looking at the rest of the message.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// The only protocol version this crate speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// Default wall-clock timeout (30 s, the CLI manifest default).
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Default memory limit for the Lua state (100 MiB, the CLI manifest default).
pub const DEFAULT_MEMORY_BYTES: u64 = 100 * 1024 * 1024;
/// Default cap on captured `print` output (1 MiB).
pub const DEFAULT_MAX_OUTPUT_BYTES: u64 = 1024 * 1024;
/// Smallest accepted memory limit (the bare sandbox needs some head room).
pub const MIN_MEMORY_BYTES: u64 = 256 * 1024;
/// Largest accepted timeout (24 h).
pub const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;

/// Process exit codes of the `legalis-lua` binary.
pub mod exit_code {
    /// The script ran and succeeded (or `validate` found no syntax error).
    pub const SUCCESS: i32 = 0;
    /// The script failed: syntax error, runtime error, denied host access,
    /// or a return value that cannot be represented as JSON.
    pub const SCRIPT_ERROR: i32 = 1;
    /// Command-line usage error (reported by the argument parser).
    pub const USAGE: i32 = 2;
    /// A resource limit was exceeded: timeout, memory or output.
    pub const LIMIT_EXCEEDED: i32 = 3;
    /// The request could not be accepted: malformed JSON, unsupported
    /// protocol version, unsupported permission, unreadable input.
    pub const PROTOCOL_ERROR: i32 = 4;
    /// The runner itself failed (for example it could not write stdout).
    pub const INTERNAL: i32 = 5;
}

/// Where the script source comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum ScriptSource {
    /// Inline Lua source text.
    Source(String),
    /// Path of a Lua source file, read by the runner (relative paths are
    /// resolved against the runner's working directory).
    Path(String),
}

/// Filesystem access granted to the script through the `fs` global.
///
/// Directories are canonicalised by the runner (relative entries are
/// resolved against the request `cwd`). An empty grant means the `fs`
/// global is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct FilesystemPermissions {
    /// Directories the script may read from (`fs.read`, `fs.list`, `fs.exists`).
    #[serde(default)]
    pub read: Vec<String>,
    /// Directories the script may write into (`fs.write`); also readable.
    #[serde(default)]
    pub write: Vec<String>,
}

impl FilesystemPermissions {
    /// `true` when no directory is granted.
    pub fn is_empty(&self) -> bool {
        self.read.is_empty() && self.write.is_empty()
    }
}

/// What the script is allowed to do beyond pure computation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Permissions {
    /// Populate the `env` global from the request `env` map. When `false`
    /// the request `env` map must be empty and `env` is an empty table.
    /// The runner never exposes its own process environment.
    #[serde(default)]
    pub env: bool,
    /// Directory-confined file access.
    #[serde(default)]
    pub filesystem: FilesystemPermissions,
    /// Network access. Not implemented by this runner: `true` is rejected
    /// with [`ErrorKind::UnsupportedPermission`].
    #[serde(default)]
    pub network: bool,
    /// Process execution. Not implemented by this runner: `true` is rejected
    /// with [`ErrorKind::UnsupportedPermission`].
    #[serde(default)]
    pub process: bool,
}

/// Resource limits for one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Limits {
    /// Wall-clock timeout in milliseconds (1 ..= [`MAX_TIMEOUT_MS`]).
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    /// Memory limit of the Lua state in bytes (at least [`MIN_MEMORY_BYTES`]).
    #[serde(default = "default_memory_bytes")]
    pub memory_bytes: u64,
    /// Maximum bytes of captured `print` output; also caps the size of the
    /// JSON-encoded return value.
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: u64,
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

fn default_memory_bytes() -> u64 {
    DEFAULT_MEMORY_BYTES
}

fn default_max_output_bytes() -> u64 {
    DEFAULT_MAX_OUTPUT_BYTES
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout_ms: DEFAULT_TIMEOUT_MS,
            memory_bytes: DEFAULT_MEMORY_BYTES,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

fn default_script_name() -> String {
    "script".to_string()
}

/// One script run, as sent by the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Request {
    /// Must equal [`PROTOCOL_VERSION`].
    pub protocol_version: u32,
    /// Name used in error messages and tracebacks.
    #[serde(default = "default_script_name")]
    pub script_name: String,
    /// The script to run.
    pub script: ScriptSource,
    /// Script arguments, exposed as the 1-based `args` table.
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment entries exposed as the `env` table (requires
    /// `permissions.env`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Working directory string exposed as the `cwd` global; also the base
    /// for relative filesystem grants and `fs` paths.
    #[serde(default = "default_cwd")]
    pub cwd: String,
    /// Permissions.
    #[serde(default)]
    pub permissions: Permissions,
    /// Limits.
    #[serde(default)]
    pub limits: Limits,
}

fn default_cwd() -> String {
    ".".to_string()
}

impl Request {
    /// A request for inline `source` with default permissions and limits.
    pub fn from_source(source: impl Into<String>) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            script_name: default_script_name(),
            script: ScriptSource::Source(source.into()),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: default_cwd(),
            permissions: Permissions::default(),
            limits: Limits::default(),
        }
    }
}

/// Kind of a failed run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorKind {
    /// The script does not compile.
    Syntax,
    /// The script raised an error while running.
    Runtime,
    /// A host function refused access (for example a path outside the
    /// granted directories).
    PermissionDenied,
    /// The returned value cannot be represented as JSON.
    ReturnValue,
    /// The wall-clock timeout elapsed.
    Timeout,
    /// The Lua state hit its memory limit.
    MemoryLimit,
    /// Captured output (or the encoded return value) exceeded its cap.
    OutputLimit,
    /// The request is malformed or violates a constraint.
    InvalidRequest,
    /// The request names a protocol version this runner does not speak.
    UnsupportedProtocolVersion,
    /// The request asks for a permission this runner does not implement.
    UnsupportedPermission,
    /// The runner could not read the script or request.
    Io,
    /// The runner failed internally.
    Internal,
}

impl ErrorKind {
    /// Exit code of the `legalis-lua` binary for this error kind.
    pub fn exit_code(self) -> i32 {
        match self {
            Self::Syntax | Self::Runtime | Self::PermissionDenied | Self::ReturnValue => {
                exit_code::SCRIPT_ERROR
            }
            Self::Timeout | Self::MemoryLimit | Self::OutputLimit => exit_code::LIMIT_EXCEEDED,
            Self::InvalidRequest
            | Self::UnsupportedProtocolVersion
            | Self::UnsupportedPermission
            | Self::Io => exit_code::PROTOCOL_ERROR,
            Self::Internal => exit_code::INTERNAL,
        }
    }

    /// `true` for resource-limit kinds.
    pub fn is_limit(self) -> bool {
        matches!(self, Self::Timeout | Self::MemoryLimit | Self::OutputLimit)
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Syntax => "syntax",
            Self::Runtime => "runtime",
            Self::PermissionDenied => "permission_denied",
            Self::ReturnValue => "return_value",
            Self::Timeout => "timeout",
            Self::MemoryLimit => "memory_limit",
            Self::OutputLimit => "output_limit",
            Self::InvalidRequest => "invalid_request",
            Self::UnsupportedProtocolVersion => "unsupported_protocol_version",
            Self::UnsupportedPermission => "unsupported_permission",
            Self::Io => "io",
            Self::Internal => "internal",
        };
        f.write_str(name)
    }
}

/// Structured error of a failed run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ErrorInfo {
    /// Machine-readable kind.
    pub kind: ErrorKind,
    /// Human-readable message (may include a Lua traceback).
    pub message: String,
}

impl ErrorInfo {
    /// Build an error.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for ErrorInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for ErrorInfo {}

/// Result of one run, as returned to the host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Response {
    /// Always [`PROTOCOL_VERSION`].
    pub protocol_version: u32,
    /// `true` when the script ran to completion within its limits.
    pub success: bool,
    /// Captured `print` output (each call: values joined by tabs, then `\n`).
    pub output: String,
    /// `true` when `output` was cut at `max_output_bytes`.
    pub output_truncated: bool,
    /// The script's return value as JSON: `null` for no value, the value
    /// itself for one, an array for several.
    pub value: serde_json::Value,
    /// Set when `success` is `false`.
    pub error: Option<ErrorInfo>,
    /// Wall-clock duration of the run in milliseconds.
    pub duration_ms: u64,
}

impl Response {
    /// A failed response without output (request-level errors).
    pub fn failure(error: ErrorInfo, duration_ms: u64) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            success: false,
            output: String::new(),
            output_truncated: false,
            value: serde_json::Value::Null,
            error: Some(error),
            duration_ms,
        }
    }

    /// Exit code of the `legalis-lua` binary for this response.
    pub fn exit_code(&self) -> i32 {
        match &self.error {
            None if self.success => exit_code::SUCCESS,
            None => exit_code::INTERNAL,
            Some(error) => error.kind.exit_code(),
        }
    }
}

/// Read `protocol_version` from a JSON object: `Ok(None)` when absent.
fn probe_version(json: &str, what: &str) -> Result<Option<serde_json::Value>, ErrorInfo> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| {
        ErrorInfo::new(
            ErrorKind::InvalidRequest,
            format!("{what} is not valid JSON: {e}"),
        )
    })?;
    match value {
        serde_json::Value::Object(mut map) => Ok(map.remove("protocol_version")),
        _ => Err(ErrorInfo::new(
            ErrorKind::InvalidRequest,
            format!("{what} is not a JSON object"),
        )),
    }
}

fn is_supported(version: &serde_json::Value) -> bool {
    matches!(version, serde_json::Value::Number(n) if n.as_u64() == Some(u64::from(PROTOCOL_VERSION)))
}

/// Parse a request, checking the protocol version before the rest of the
/// message so that a request from a newer host gets a clear error.
pub fn parse_request(json: &str) -> Result<Request, ErrorInfo> {
    match probe_version(json, "request")? {
        None => {
            return Err(ErrorInfo::new(
                ErrorKind::InvalidRequest,
                "request has no protocol_version field",
            ));
        }
        Some(version) if is_supported(&version) => {}
        Some(other) => {
            return Err(ErrorInfo::new(
                ErrorKind::UnsupportedProtocolVersion,
                format!(
                    "unsupported protocol_version {other}; this runner speaks version {PROTOCOL_VERSION}"
                ),
            ));
        }
    }
    serde_json::from_str(json)
        .map_err(|e| ErrorInfo::new(ErrorKind::InvalidRequest, format!("malformed request: {e}")))
}

/// Check a response's protocol version (for hosts reading runner output).
pub fn parse_response(json: &str) -> Result<Response, ErrorInfo> {
    match probe_version(json, "response")? {
        Some(version) if is_supported(&version) => {}
        other => {
            return Err(ErrorInfo::new(
                ErrorKind::UnsupportedProtocolVersion,
                format!(
                    "unsupported response protocol_version {}; expected {PROTOCOL_VERSION}",
                    other.map_or_else(|| "(missing)".to_string(), |v| v.to_string())
                ),
            ));
        }
    }
    serde_json::from_str(json).map_err(|e| {
        ErrorInfo::new(
            ErrorKind::InvalidRequest,
            format!("malformed response: {e}"),
        )
    })
}
