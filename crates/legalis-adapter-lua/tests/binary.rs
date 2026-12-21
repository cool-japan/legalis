//! End-to-end tests of the `legalis-lua` binary.

use assert_cmd::Command;
use legalis_adapter_lua::protocol::{self, ErrorKind, Response, exit_code};
use predicates::prelude::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn bin() -> Command {
    let mut cmd = Command::cargo_bin("legalis-lua").unwrap_or_else(|e| panic!("binary: {e}"));
    cmd.env_clear();
    cmd.timeout(Duration::from_secs(60));
    cmd
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn response_of(output: &std::process::Output) -> Response {
    let stdout = String::from_utf8_lossy(&output.stdout);
    protocol::parse_response(&stdout).unwrap_or_else(|e| panic!("{e}; stdout={stdout}"))
}

fn request_json(source: &str, timeout_ms: u64) -> String {
    serde_json::json!({
        "protocol_version": 1,
        "script": { "source": source },
        "limits": { "timeout_ms": timeout_ms, "memory_bytes": 16_777_216, "max_output_bytes": 4096 }
    })
    .to_string()
}

#[test]
fn run_fixture_from_stdin() {
    let request =
        std::fs::read_to_string(fixture("request.json")).unwrap_or_else(|e| panic!("{e}"));
    let output = bin()
        .arg("run")
        .write_stdin(request)
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(output.status.code(), Some(exit_code::SUCCESS));
    let mut actual = response_of(&output);
    let expected = protocol::parse_response(
        &std::fs::read_to_string(fixture("response.json")).unwrap_or_else(|e| panic!("{e}")),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    actual.duration_ms = expected.duration_ms;
    assert_eq!(actual, expected);
}

#[test]
fn run_request_from_file() {
    let output = bin()
        .args(["run", "--request"])
        .arg(fixture("request.json"))
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(output.status.code(), Some(exit_code::SUCCESS));
    assert!(response_of(&output).success);
}

#[test]
fn script_error_exit_code() {
    let output = bin()
        .arg("run")
        .write_stdin(request_json("error('nope')", 2000))
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(output.status.code(), Some(exit_code::SCRIPT_ERROR));
    let response = response_of(&output);
    assert_eq!(response.error.map(|e| e.kind), Some(ErrorKind::Runtime));
}

#[test]
fn timeout_exit_code() {
    let output = bin()
        .arg("run")
        .write_stdin(request_json("while true do end", 300))
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(output.status.code(), Some(exit_code::LIMIT_EXCEEDED));
    assert_eq!(
        response_of(&output).error.map(|e| e.kind),
        Some(ErrorKind::Timeout)
    );
}

#[test]
fn watchdog_stops_a_runaway_c_call() {
    // A pathological pattern backtracks inside one C call, where the
    // instruction hook never fires; the binary's watchdog must still stop it.
    let source = "return string.find(string.rep('a', 40), string.rep('a*', 40) .. 'b')";
    let start = Instant::now();
    let output = bin()
        .arg("run")
        .write_stdin(request_json(source, 300))
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    let elapsed = start.elapsed();
    assert_eq!(
        output.status.code(),
        Some(exit_code::LIMIT_EXCEEDED),
        "{output:?}"
    );
    assert_eq!(
        response_of(&output).error.map(|e| e.kind),
        Some(ErrorKind::Timeout)
    );
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
}

/// Run `source` through the binary with a 300 ms timeout and expect the
/// watchdog-or-hook timeout well within the test deadline.
fn expect_binary_timeout(source: &str) {
    let start = Instant::now();
    let output = bin()
        .arg("run")
        .write_stdin(request_json(source, 300))
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    let elapsed = start.elapsed();
    assert_eq!(
        output.status.code(),
        Some(exit_code::LIMIT_EXCEEDED),
        "{source}: {output:?}"
    );
    assert_eq!(
        response_of(&output).error.map(|e| e.kind),
        Some(ErrorKind::Timeout),
        "{source}"
    );
    assert!(elapsed < Duration::from_secs(10), "{source}: {elapsed:?}");
}

#[test]
fn looping_close_handlers_are_stopped() {
    // A hook-raised timeout makes Lua run pending `__close` handlers with
    // hooks disabled; the watchdog is what stops these.
    let closable = "setmetatable({}, { __close = function() while true do end end })";
    expect_binary_timeout(&format!("local x <close> = {closable} while true do end"));
    expect_binary_timeout(&format!(
        "coroutine.wrap(function() local x <close> = {closable} while true do end end)()"
    ));
    expect_binary_timeout(&format!(
        "local co = coroutine.create(function() local x <close> = {closable} while true do end end) coroutine.resume(co) coroutine.close(co)"
    ));
    expect_binary_timeout(&format!(
        "for _ in next, {{1}}, nil, {closable} do while true do end end"
    ));
    expect_binary_timeout(
        "local mt = {} local t = setmetatable({}, mt) mt.__close = function() while true do end end local x <close> = t while true do end",
    );
}

#[test]
fn memory_limit_exit_code() {
    let output = bin()
        .arg("run")
        .write_stdin(request_json("local s = string.rep('x', 1 << 30)", 5000))
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(output.status.code(), Some(exit_code::LIMIT_EXCEEDED));
    assert_eq!(
        response_of(&output).error.map(|e| e.kind),
        Some(ErrorKind::MemoryLimit)
    );
}

#[test]
fn protocol_error_exit_code_for_unknown_version() {
    let output = bin()
        .arg("run")
        .write_stdin("{\"protocol_version\": 99}")
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(output.status.code(), Some(exit_code::PROTOCOL_ERROR));
    let response = response_of(&output);
    assert_eq!(
        response.error.map(|e| e.kind),
        Some(ErrorKind::UnsupportedProtocolVersion)
    );
    assert!(!output.stderr.is_empty(), "diagnostic expected on stderr");
}

#[test]
fn protocol_error_exit_code_for_garbage() {
    bin()
        .arg("run")
        .write_stdin("garbage")
        .assert()
        .code(exit_code::PROTOCOL_ERROR);
}

#[test]
fn script_output_never_goes_to_the_process_stdout_directly() {
    // stdout must be exactly one JSON document even when the script prints.
    let output = bin()
        .arg("run")
        .write_stdin(request_json("print('{not json') return 1", 2000))
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    let response = response_of(&output);
    assert_eq!(response.output, "{not json\n");
}

#[test]
fn validate_does_not_execute() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let marker = dir.path().join("marker");
    let script = dir.path().join("probe.lua");
    std::fs::write(
        &script,
        format!(
            "local f = io.open({:?}, 'w') f:write('ran') f:close() os.exit(7)",
            marker.display().to_string()
        ),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    bin()
        .arg("validate")
        .arg(&script)
        .assert()
        .code(exit_code::SUCCESS);
    assert!(!marker.exists(), "validate executed the script");
}

#[test]
fn validate_reports_syntax_errors() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let script = dir.path().join("broken.lua");
    std::fs::write(&script, "if then").unwrap_or_else(|e| panic!("{e}"));
    bin()
        .arg("validate")
        .arg(&script)
        .assert()
        .code(exit_code::SCRIPT_ERROR)
        .stderr(predicate::str::contains("broken.lua"));
}

#[test]
fn validate_missing_file_is_a_protocol_error() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    bin()
        .arg("validate")
        .arg(dir.path().join("absent.lua"))
        .assert()
        .code(exit_code::PROTOCOL_ERROR);
}

#[test]
fn protocol_version_command() {
    bin()
        .arg("protocol-version")
        .assert()
        .success()
        .stdout(format!("{}\n", protocol::PROTOCOL_VERSION));
}

#[test]
fn version_and_help() {
    bin()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
    bin()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("run").and(predicate::str::contains("validate")));
}

#[test]
fn usage_error_exit_code() {
    bin().arg("frobnicate").assert().code(exit_code::USAGE);
}
