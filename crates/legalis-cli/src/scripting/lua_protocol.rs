//! The host side of the `legalis-lua` JSON protocol (version 1).
//!
//! The CLI deliberately does not depend on the `legalis-adapter-lua` crate
//! (it links C Lua). These types mirror its documented protocol instead and
//! are pinned by tests against JSON literals identical to the adapter's
//! `tests/fixtures/request.json` and `tests/fixtures/response.json`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The protocol version spoken by this host.
pub const PROTOCOL_VERSION: u32 = 1;

/// Exit codes of the `legalis-lua` binary.
pub mod exit_code {
    /// Success (`validate`: no syntax error).
    pub const SUCCESS: i32 = 0;
    /// Script error: syntax, runtime, permission_denied, return_value.
    pub const SCRIPT_ERROR: i32 = 1;
    /// Command-line usage error.
    pub const USAGE: i32 = 2;
    /// Limit exceeded: timeout, memory_limit, output_limit.
    pub const LIMIT_EXCEEDED: i32 = 3;
    /// Protocol error: invalid_request, unsupported_protocol_version,
    /// unsupported_permission, io.
    pub const PROTOCOL_ERROR: i32 = 4;
    /// Internal error of the runner.
    pub const INTERNAL: i32 = 5;
}

/// Where the script source comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LuaScriptSource {
    /// Inline source text.
    Source(String),
    /// A file read by the runner (relative to its working directory).
    Path(String),
}

/// Directory grants for the script's `fs` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LuaFilesystemPermissions {
    /// Readable directories.
    #[serde(default)]
    pub read: Vec<String>,
    /// Writable (and readable) directories.
    #[serde(default)]
    pub write: Vec<String>,
}

/// Permissions of one run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LuaPermissions {
    /// Expose the request `env` map as the `env` table.
    #[serde(default)]
    pub env: bool,
    /// Directory-confined file access.
    #[serde(default)]
    pub filesystem: LuaFilesystemPermissions,
    /// Not implemented by the runner: must be `false`.
    #[serde(default)]
    pub network: bool,
    /// Not implemented by the runner: must be `false`.
    #[serde(default)]
    pub process: bool,
}

/// Limits of one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LuaLimits {
    /// Wall-clock timeout in milliseconds.
    pub timeout_ms: u64,
    /// Memory limit of the Lua state in bytes.
    pub memory_bytes: u64,
    /// Cap on captured output and on the encoded return value.
    pub max_output_bytes: u64,
}

/// One request, written as JSON to the runner's stdin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LuaRequest {
    /// Always [`PROTOCOL_VERSION`].
    pub protocol_version: u32,
    /// Name used in error messages.
    pub script_name: String,
    /// The script.
    pub script: LuaScriptSource,
    /// The 1-based `args` table.
    pub args: Vec<String>,
    /// The `env` table (must be empty unless `permissions.env`).
    pub env: BTreeMap<String, String>,
    /// The `cwd` global and base for relative grants.
    pub cwd: String,
    /// Permissions.
    pub permissions: LuaPermissions,
    /// Limits.
    pub limits: LuaLimits,
}

/// The `error` object of a response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LuaErrorInfo {
    /// The error kind (`syntax`, `runtime`, `timeout`, ...). Kept as a
    /// string so that a newer runner's kinds are reported, not rejected.
    pub kind: String,
    /// Human-readable message.
    pub message: String,
}

/// One response, read as JSON from the runner's stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LuaResponse {
    /// Must equal [`PROTOCOL_VERSION`].
    pub protocol_version: u32,
    /// The script finished within its limits.
    pub success: bool,
    /// Captured `print` output.
    pub output: String,
    /// `output` was cut at `max_output_bytes`.
    pub output_truncated: bool,
    /// The return value.
    pub value: serde_json::Value,
    /// Set when `success` is `false`.
    pub error: Option<LuaErrorInfo>,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
}

/// Parse a response, checking `protocol_version` before the rest so that a
/// newer runner gets a clear message.
pub fn parse_response(text: &str) -> Result<LuaResponse, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("response is not valid JSON: {e}"))?;
    let version = match &value {
        serde_json::Value::Object(map) => map.get("protocol_version").cloned(),
        _ => return Err("response is not a JSON object".to_string()),
    };
    match version {
        Some(serde_json::Value::Number(n)) if n.as_u64() == Some(u64::from(PROTOCOL_VERSION)) => {}
        Some(other) => {
            return Err(format!(
                "response protocol_version {other} is not supported (expected {PROTOCOL_VERSION})"
            ));
        }
        None => return Err("response has no protocol_version field".to_string()),
    }
    serde_json::from_value(value).map_err(|e| format!("malformed response: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Byte-for-byte copy of `legalis-adapter-lua/tests/fixtures/request.json`.
    const REQUEST_FIXTURE: &str = r#"{
  "protocol_version": 1,
  "script_name": "summary",
  "script": {
    "source": "print(\"items:\", #args)\nfor i, item in ipairs(args) do\n  print(i, item)\nend\nreturn { count = #args, items = args, lang = env.LANG, cwd = cwd }\n"
  },
  "args": ["statute-a.legalis", "statute-b.legalis"],
  "env": { "LANG": "en" },
  "cwd": ".",
  "permissions": {
    "env": true,
    "filesystem": { "read": [], "write": [] },
    "network": false,
    "process": false
  },
  "limits": {
    "timeout_ms": 5000,
    "memory_bytes": 16777216,
    "max_output_bytes": 65536
  }
}
"#;

    /// Byte-for-byte copy of `legalis-adapter-lua/tests/fixtures/response.json`.
    const RESPONSE_FIXTURE: &str = r#"{
  "protocol_version": 1,
  "success": true,
  "output": "items:\t2\n1\tstatute-a.legalis\n2\tstatute-b.legalis\n",
  "output_truncated": false,
  "value": {
    "count": 2,
    "cwd": ".",
    "items": ["statute-a.legalis", "statute-b.legalis"],
    "lang": "en"
  },
  "error": null,
  "duration_ms": 1
}
"#;

    fn fixture_request() -> LuaRequest {
        let mut env = BTreeMap::new();
        env.insert("LANG".to_string(), "en".to_string());
        LuaRequest {
            protocol_version: 1,
            script_name: "summary".to_string(),
            script: LuaScriptSource::Source(
                "print(\"items:\", #args)\nfor i, item in ipairs(args) do\n  print(i, item)\nend\nreturn { count = #args, items = args, lang = env.LANG, cwd = cwd }\n"
                    .to_string(),
            ),
            args: vec![
                "statute-a.legalis".to_string(),
                "statute-b.legalis".to_string(),
            ],
            env,
            cwd: ".".to_string(),
            permissions: LuaPermissions {
                env: true,
                filesystem: LuaFilesystemPermissions::default(),
                network: false,
                process: false,
            },
            limits: LuaLimits {
                timeout_ms: 5000,
                memory_bytes: 16_777_216,
                max_output_bytes: 65_536,
            },
        }
    }

    #[test]
    fn request_serializes_to_the_adapter_fixture() {
        let ours = serde_json::to_value(fixture_request()).expect("encode");
        let fixture: serde_json::Value = serde_json::from_str(REQUEST_FIXTURE).expect("fixture");
        assert_eq!(ours, fixture);
        let parsed: LuaRequest = serde_json::from_str(REQUEST_FIXTURE).expect("parse");
        assert_eq!(parsed, fixture_request());
    }

    #[test]
    fn response_fixture_parses() {
        let response = parse_response(RESPONSE_FIXTURE).expect("parse");
        assert!(response.success);
        assert_eq!(
            response.output,
            "items:\t2\n1\tstatute-a.legalis\n2\tstatute-b.legalis\n"
        );
        assert!(!response.output_truncated);
        assert_eq!(response.error, None);
        assert_eq!(response.duration_ms, 1);
        assert_eq!(response.value["count"], serde_json::json!(2));
        assert_eq!(response.value["lang"], serde_json::json!("en"));
        let back = serde_json::to_value(&response).expect("encode");
        let fixture: serde_json::Value = serde_json::from_str(RESPONSE_FIXTURE).expect("fixture");
        assert_eq!(back, fixture);
    }

    /// Guard against drift: when the adapter's sources sit next to this
    /// crate (a workspace checkout), the literals above must equal its
    /// fixture files byte for byte. In a packaged crate the files are absent
    /// and the check is skipped.
    #[test]
    fn literals_match_adapter_fixture_files_when_present() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("legalis-adapter-lua")
            .join("tests")
            .join("fixtures");
        for (file, literal) in [
            ("request.json", REQUEST_FIXTURE),
            ("response.json", RESPONSE_FIXTURE),
        ] {
            match std::fs::read_to_string(fixtures.join(file)) {
                Ok(text) => assert_eq!(text, literal, "{file} drifted from the adapter"),
                Err(_) => eprintln!("adapter fixture {file} not present; drift check skipped"),
            }
        }
    }

    #[test]
    fn response_errors_and_versions() {
        let error = r#"{"protocol_version":1,"success":false,"output":"","output_truncated":false,"value":null,"error":{"kind":"runtime","message":"boom"},"duration_ms":0}"#;
        let parsed = parse_response(error).expect("parse");
        assert_eq!(
            parsed.error,
            Some(LuaErrorInfo {
                kind: "runtime".to_string(),
                message: "boom".to_string()
            })
        );
        assert!(parse_response(r#"{"protocol_version":2,"success":true}"#).is_err());
        assert!(parse_response(r#"{"success":true}"#).is_err());
        assert!(parse_response("[1]").is_err());
        assert!(parse_response("not json").is_err());
        assert!(parse_response(r#"{"protocol_version":1,"success":true}"#).is_err());
    }

    #[test]
    fn request_rejects_unknown_fields() {
        let text = REQUEST_FIXTURE.replacen("\"cwd\": \".\",", "\"cwd\": \".\", \"extra\": 1,", 1);
        assert!(serde_json::from_str::<LuaRequest>(&text).is_err());
    }
}
