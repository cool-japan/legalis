//! `legalis-lua` refuses script and request paths that are not regular
//! files (FIFOs, devices, directories) instead of blocking on them, and caps
//! how much of a regular file it reads.

use assert_cmd::Command;
use legalis_adapter_lua::protocol::{self, ErrorKind, ScriptSource, exit_code};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Far below the watchdog-free hang these tests guard against.
const DEADLINE: Duration = Duration::from_secs(10);

fn bin() -> Command {
    let mut cmd = Command::cargo_bin("legalis-lua").unwrap_or_else(|e| panic!("binary: {e}"));
    cmd.env_clear();
    cmd.timeout(DEADLINE);
    cmd
}

fn temp_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("legalis-lua-special-")
        .tempdir_in(std::env::temp_dir())
        .unwrap_or_else(|e| panic!("tempdir: {e}"))
}

#[cfg(unix)]
fn make_fifo(dir: &Path) -> PathBuf {
    let fifo = dir.join("pipe.lua");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap_or_else(|e| panic!("mkfifo: {e}"));
    assert!(status.success(), "mkfifo failed: {status}");
    fifo
}

/// Run `cmd`, require it to exit on its own (not be killed at the deadline)
/// with `expected`, and return its stderr.
fn exits_with(cmd: &mut Command, expected: i32) -> String {
    let start = Instant::now();
    let output = cmd.output().unwrap_or_else(|e| panic!("run: {e}"));
    assert!(
        start.elapsed() < DEADLINE,
        "legalis-lua blocked until the deadline"
    );
    assert_eq!(
        output.status.code(),
        Some(expected),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[cfg(unix)]
#[test]
fn validate_refuses_a_fifo_without_blocking() {
    let dir = temp_dir();
    let fifo = make_fifo(dir.path());
    let stderr = exits_with(
        bin().arg("validate").arg("--").arg(&fifo),
        exit_code::PROTOCOL_ERROR,
    );
    assert!(stderr.contains("not a regular file"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn validate_refuses_a_device() {
    let stderr = exits_with(
        bin().arg("validate").arg("/dev/null"),
        exit_code::PROTOCOL_ERROR,
    );
    assert!(stderr.contains("not a regular file"), "{stderr}");
}

#[test]
fn validate_refuses_a_directory() {
    let dir = temp_dir();
    let stderr = exits_with(
        bin().arg("validate").arg(dir.path()),
        exit_code::PROTOCOL_ERROR,
    );
    assert!(stderr.contains("not a regular file"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn run_request_refuses_a_fifo_without_blocking() {
    let dir = temp_dir();
    let fifo = make_fifo(dir.path());
    let start = Instant::now();
    let output = bin()
        .args(["run", "--request"])
        .arg(&fifo)
        .output()
        .unwrap_or_else(|e| panic!("run: {e}"));
    assert!(start.elapsed() < DEADLINE, "run --request blocked");
    assert_eq!(output.status.code(), Some(exit_code::PROTOCOL_ERROR));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let response = protocol::parse_response(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    let error = response
        .error
        .unwrap_or_else(|| panic!("expected an error response: {stdout}"));
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert!(
        error.message.contains("not a regular file"),
        "{}",
        error.message
    );
}

#[cfg(unix)]
#[test]
fn run_request_refuses_a_device() {
    let output = bin()
        .args(["run", "--request", "/dev/zero"])
        .output()
        .unwrap_or_else(|e| panic!("run: {e}"));
    assert_eq!(output.status.code(), Some(exit_code::PROTOCOL_ERROR));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("not a regular file"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn script_path_that_is_a_fifo_is_refused_in_process() {
    let dir = temp_dir();
    let fifo = make_fifo(dir.path());
    let (tx, rx) = std::sync::mpsc::channel();
    let path = fifo.display().to_string();
    std::thread::spawn(move || {
        let _ = tx.send(legalis_adapter_lua::load_source(&ScriptSource::Path(path)));
    });
    let result = rx
        .recv_timeout(DEADLINE)
        .unwrap_or_else(|_| panic!("load_source blocked on a FIFO"));
    let error = match result {
        Ok(_) => panic!("a FIFO must not load as a script"),
        Err(error) => error,
    };
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert!(
        error.message.contains("not a regular file"),
        "{}",
        error.message
    );
}

#[test]
fn validate_refuses_a_file_over_the_source_cap() {
    let dir = temp_dir();
    let big = dir.path().join("big.lua");
    let file = std::fs::File::create(&big).unwrap_or_else(|e| panic!("create: {e}"));
    // Sparse on most file systems: cheap to create, MAX + 1 bytes to read.
    file.set_len(legalis_adapter_lua::MAX_SOURCE_BYTES + 1)
        .unwrap_or_else(|e| panic!("set_len: {e}"));
    drop(file);
    let stderr = exits_with(bin().arg("validate").arg(&big), exit_code::PROTOCOL_ERROR);
    assert!(stderr.contains("larger than"), "{stderr}");
}

#[test]
fn regular_files_still_validate() {
    let dir = temp_dir();
    let ok = dir.path().join("ok.lua");
    std::fs::write(&ok, "return 1").unwrap_or_else(|e| panic!("write: {e}"));
    exits_with(bin().arg("validate").arg(&ok), exit_code::SUCCESS);
}
