//! Resource limits: timeout, memory, output.

mod common;

use common::{expect_error, expect_ok, run_src, run_with, test_limits, timed};
use legalis_adapter_lua::protocol::{ErrorKind, Limits};
use serde_json::json;
use std::time::Duration;

fn short_timeout() -> Limits {
    let mut limits = test_limits();
    limits.timeout_ms = 300;
    limits
}

#[test]
fn infinite_loop_times_out_within_the_deadline() {
    let (response, elapsed) = timed(|| run_with("while true do end", short_timeout()));
    let message = expect_error(&response, ErrorKind::Timeout);
    assert!(message.contains("300"), "{message}");
    assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}

#[test]
fn tail_recursion_times_out() {
    let (response, elapsed) = timed(|| {
        run_with(
            "local function f(n) return f(n + 1) end return f(0)",
            short_timeout(),
        )
    });
    expect_error(&response, ErrorKind::Timeout);
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}

#[test]
fn string_rep_memory_bomb_hits_the_memory_limit() {
    let response = run_with(
        "local s = string.rep('x', 1024 * 1024 * 1024) return #s",
        test_limits(),
    );
    expect_error(&response, ErrorKind::MemoryLimit);
}

#[test]
fn table_growth_hits_the_memory_limit() {
    let response = run_with(
        "local t = {} local i = 0 while true do i = i + 1 t[i] = string.rep('y', 1000) .. i end",
        test_limits(),
    );
    expect_error(&response, ErrorKind::MemoryLimit);
}

#[test]
fn pcall_cannot_swallow_the_memory_limit() {
    let response = run_with(
        "local ok = pcall(string.rep, 'x', 1024 * 1024 * 1024) return ok",
        test_limits(),
    );
    expect_error(&response, ErrorKind::MemoryLimit);
}

#[test]
fn process_survives_memory_errors() {
    for _ in 0..3 {
        let response = run_with("local s = string.rep('x', 1 << 30)", test_limits());
        expect_error(&response, ErrorKind::MemoryLimit);
    }
    assert_eq!(
        expect_ok(&run_with("return 1 + 1", test_limits())),
        json!(2)
    );
}

#[test]
fn output_flood_is_capped() {
    let mut limits = test_limits();
    limits.max_output_bytes = 1000;
    let response = run_with("while true do print(string.rep('z', 99)) end", limits);
    expect_error(&response, ErrorKind::OutputLimit);
    assert!(response.output_truncated);
    assert_eq!(response.output.len(), 1000);
}

#[test]
fn output_cap_cuts_at_a_char_boundary() {
    let mut limits = test_limits();
    limits.max_output_bytes = 4;
    let response = run_with("print('ああ')", limits);
    expect_error(&response, ErrorKind::OutputLimit);
    assert_eq!(response.output, "あ");
}

#[test]
fn pcall_cannot_swallow_the_output_limit() {
    let mut limits = test_limits();
    limits.max_output_bytes = 10;
    let response = run_with(
        "for i = 1, 100 do pcall(print, 'flood flood flood') end return 'done'",
        limits,
    );
    expect_error(&response, ErrorKind::OutputLimit);
}

#[test]
fn output_exactly_at_the_cap_is_fine() {
    let mut limits = test_limits();
    limits.max_output_bytes = 4;
    let response = run_with("print('abc')", limits);
    expect_ok(&response);
    assert_eq!(response.output, "abc\n");
    assert!(!response.output_truncated);
}

#[test]
fn oversized_return_value_hits_the_output_limit() {
    let mut limits = test_limits();
    limits.max_output_bytes = 100;
    let response = run_with("return string.rep('v', 500)", limits);
    expect_error(&response, ErrorKind::OutputLimit);
}

#[test]
fn deep_nesting_return_value_is_rejected() {
    let response = run_with(
        "local t = {} local cur = t for i = 1, 1000 do cur[1] = {} cur = cur[1] end return t",
        test_limits(),
    );
    expect_error(&response, ErrorKind::ReturnValue);
}

#[test]
fn huge_error_messages_are_capped() {
    let mut limits = test_limits();
    limits.max_output_bytes = 1000;
    let response = run_with("error(string.rep('e', 1000000))", limits);
    let message = expect_error(&response, ErrorKind::Runtime);
    assert!(
        message.len() <= 1000 + 64,
        "message is {} bytes",
        message.len()
    );
    assert!(message.contains("truncated"), "{message:.200}");
}

#[test]
fn huge_syntax_error_messages_are_capped_in_validate() {
    let source = format!("x = '{}", "q".repeat(1_000_000));
    let error = legalis_adapter_lua::validate_source(&source, "big").err();
    let error = error.unwrap_or_else(|| panic!("validate accepted an unterminated string"));
    assert!(
        error.message.len() <= 64 * 1024,
        "{} bytes",
        error.message.len()
    );
}

#[test]
fn print_inside_tostring_does_not_deadlock() {
    let response = run_src(
        "local v = setmetatable({}, { __tostring = function() print('inner') return 'outer' end }) \
         print('a', v)",
    );
    expect_ok(&response);
    // Like stock Lua 5.4: each argument is written as soon as it is converted.
    assert_eq!(response.output, "a\tinner\nouter\n");
}

#[test]
fn print_of_one_huge_string_is_capped_without_failing_the_process() {
    let mut limits = test_limits();
    limits.max_output_bytes = 10;
    let response = run_with(
        "local s = string.rep('x', 4 * 1024 * 1024) local t = {} \
         for i = 1, 1000 do t[i] = s end print(table.unpack(t))",
        limits,
    );
    expect_error(&response, ErrorKind::OutputLimit);
    assert_eq!(response.output, "xxxxxxxxxx");
    assert_eq!(
        expect_ok(&run_with("return 1 + 1", test_limits())),
        json!(2)
    );
}
