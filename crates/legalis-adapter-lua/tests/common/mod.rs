//! Shared helpers for the adapter test suites.
#![allow(dead_code)]

use legalis_adapter_lua::protocol::{ErrorKind, Limits, Request, Response};
use std::time::{Duration, Instant};

/// Hard deadline for any single in-process run in the test suites: a
/// sandbox bug must fail the test instead of hanging it.
pub const TEST_DEADLINE: Duration = Duration::from_secs(30);

/// Run a request on a worker thread and fail the test if it does not finish
/// within [`TEST_DEADLINE`].
pub fn run_request(request: Request) -> Response {
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(legalis_adapter_lua::run(&request));
    });
    match recv.recv_timeout(TEST_DEADLINE) {
        Ok(response) => response,
        Err(e) => panic!("run did not finish within {TEST_DEADLINE:?}: {e}"),
    }
}

/// Run `source` with default permissions and the given limits.
pub fn run_with(source: &str, limits: Limits) -> Response {
    let mut request = Request::from_source(source);
    request.limits = limits;
    run_request(request)
}

/// Run `source` with default permissions and short test limits.
pub fn run_src(source: &str) -> Response {
    run_with(source, test_limits())
}

/// Limits small enough that runaway scripts finish quickly in tests.
pub fn test_limits() -> Limits {
    let mut limits = Limits::default();
    limits.timeout_ms = 2_000;
    limits.memory_bytes = 16 * 1024 * 1024;
    limits.max_output_bytes = 64 * 1024;
    limits
}

/// Assert a failed response with the given kind; returns the message.
pub fn expect_error(response: &Response, kind: ErrorKind) -> String {
    assert!(!response.success, "expected failure, got {response:?}");
    let error = response
        .error
        .as_ref()
        .unwrap_or_else(|| panic!("failed response without error: {response:?}"));
    assert_eq!(error.kind, kind, "unexpected error: {error:?}");
    error.message.clone()
}

/// Assert success and return the value.
pub fn expect_ok(response: &Response) -> serde_json::Value {
    assert!(response.success, "expected success, got {response:?}");
    assert!(response.error.is_none());
    response.value.clone()
}

/// Time a closure.
pub fn timed<T>(f: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let out = f();
    (out, start.elapsed())
}
