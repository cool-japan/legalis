//! The `legalis-api-server` binary reports start-up errors in readable form
//! and exits non-zero.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(60);

#[test]
fn bad_compression_level_is_reported_with_display_and_exit_1() {
    let mut child = match Command::new(env!("CARGO_BIN_EXE_legalis-api-server"))
        .env("LEGALIS_API_COMPRESSION_LEVEL", "99")
        // Never bind a real port even if the error check regressed.
        .env("LEGALIS_API_HOST", "127.0.0.1")
        .env("LEGALIS_API_PORT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => panic!("cannot start legalis-api-server: {e}"),
    };
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < DEADLINE => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("legalis-api-server did not exit on a bad compression level");
            }
            Err(e) => panic!("wait: {e}"),
        }
    };
    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(e) => panic!("output: {e}"),
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("legalis-api-server: "), "{stderr}");
    assert!(stderr.contains("LEGALIS_API_COMPRESSION_LEVEL"), "{stderr}");
    assert!(stderr.contains("99"), "{stderr}");
    // The Display form, not the Debug form of the error struct.
    assert!(!stderr.contains("CompressionConfigError {"), "{stderr}");
}
