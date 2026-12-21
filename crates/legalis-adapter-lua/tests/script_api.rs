//! The script-facing API that existing user scripts rely on.

mod common;

use common::{expect_error, expect_ok, run_src, test_limits};
use legalis_adapter_lua::protocol::{ErrorKind, Request};
use serde_json::json;

fn request(source: &str) -> Request {
    let mut request = Request::from_source(source);
    request.limits = test_limits();
    request
}

#[test]
fn args_are_a_one_based_table() {
    let mut req =
        request("return { first = args[1], second = args[2], n = #args, zero = args[0] }");
    req.args = vec!["a".into(), "b".into()];
    let value = expect_ok(&common::run_request(req.clone()));
    assert_eq!(value, json!({ "first": "a", "second": "b", "n": 2 }));
}

#[test]
fn table_concat_ipairs_and_length_work_on_args() {
    let mut req = request(
        "local seen = {}\nfor i, a in ipairs(args) do seen[#seen + 1] = i .. '=' .. a end\nprint('Arguments:', table.concat(args, ', '))\nreturn table.concat(seen, ';')",
    );
    req.args = vec!["x".into(), "y".into(), "z".into()];
    let response = common::run_request(req.clone());
    assert_eq!(expect_ok(&response), json!("1=x;2=y;3=z"));
    assert_eq!(response.output, "Arguments:\tx, y, z\n");
}

#[test]
fn env_table_reflects_request_when_permitted() {
    let mut req = request("return env.LANG");
    req.env.insert("LANG".into(), "ja".into());
    req.permissions.env = true;
    assert_eq!(expect_ok(&common::run_request(req.clone())), json!("ja"));
}

#[test]
fn env_table_is_empty_without_permission() {
    let req = request("local n = 0 for _ in pairs(env) do n = n + 1 end return n");
    assert_eq!(expect_ok(&common::run_request(req.clone())), json!(0));
}

#[test]
fn env_entries_without_permission_are_rejected() {
    let mut req = request("return 1");
    req.env.insert("SECRET".into(), "x".into());
    expect_error(&common::run_request(req.clone()), ErrorKind::InvalidRequest);
}

#[test]
fn env_never_exposes_the_runner_process_environment() {
    // PATH is set in every test process; it must not leak into `env`.
    let mut req = request("return env.PATH == nil and env.HOME == nil");
    req.permissions.env = true;
    assert_eq!(expect_ok(&common::run_request(req.clone())), json!(true));
}

#[test]
fn cwd_is_a_string_global() {
    let mut req = request("return cwd");
    req.cwd = "some/dir".into();
    assert_eq!(
        expect_ok(&common::run_request(req.clone())),
        json!("some/dir")
    );
}

#[test]
fn print_uses_tostring_semantics_with_tabs_and_newline() {
    let response = run_src(
        "print('a', 1, 2.5, true, nil)\nprint()\nprint(setmetatable({}, { __tostring = function() return 'T' end }))",
    );
    expect_ok(&response);
    assert_eq!(response.output, "a\t1\t2.5\ttrue\tnil\n\nT\n");
    assert!(!response.output_truncated);
}

#[test]
fn templates_from_the_cli_still_run() {
    // Report template (uses os.date) and batch template, verbatim in spirit.
    let mut req = request(
        "print('=== Legalis Report ===')\nprint('Generated at:', os.date())\nprint('Working directory:', cwd)\nprint()\nprint('Arguments provided:', #args)\nfor i, arg in ipairs(args) do\n  print('  ' .. i .. '. ' .. arg)\nend\nprint('Hello from', args[1] or 'Legalis')",
    );
    req.args = vec!["one".into()];
    let response = common::run_request(req.clone());
    expect_ok(&response);
    assert!(
        response
            .output
            .contains("Arguments provided:\t1\n  1. one\n")
    );
    assert!(response.output.contains("Generated at:\t"));
}

#[test]
fn os_is_reduced_to_date_time_clock() {
    let value = expect_ok(&run_src(
        "local names = {} for k in pairs(os) do names[#names + 1] = k end table.sort(names) return { names = names, t = type(os.time()), c = type(os.clock()), d = type(os.date('%Y')) }",
    ));
    assert_eq!(
        value,
        json!({ "names": ["clock", "date", "difftime", "time"], "t": "number", "c": "number", "d": "string" })
    );
}

#[test]
fn string_methods_and_libraries_work() {
    let value = expect_ok(&run_src(
        "return { ('abc'):upper(), string.format('%05.1f', 3.14159), string.rep('ab', 3, '-'), math.max(1, 9, 3), utf8.char(0x3042), select('#', 1, 2, 3) }",
    ));
    assert_eq!(value, json!(["ABC", "003.1", "ab-ab-ab", 9, "あ", 3]));
}

#[test]
fn return_values_are_converted_to_json() {
    assert_eq!(expect_ok(&run_src("return")), json!(null));
    assert_eq!(expect_ok(&run_src("return nil")), json!(null));
    assert_eq!(expect_ok(&run_src("return 42")), json!(42));
    assert_eq!(expect_ok(&run_src("return 0.5")), json!(0.5));
    assert_eq!(expect_ok(&run_src("return 'x'")), json!("x"));
    assert_eq!(
        expect_ok(&run_src("return 1, 'two', true")),
        json!([1, "two", true])
    );
    assert_eq!(expect_ok(&run_src("return {}")), json!({}));
    assert_eq!(
        expect_ok(&run_src(
            "return { name = 'n', list = { 1, 2, { deep = { 'x' } } }, map = { [10] = 'ten' }, flag = false }"
        )),
        json!({ "name": "n", "list": [1, 2, { "deep": ["x"] }], "map": { "10": "ten" }, "flag": false })
    );
}

#[test]
fn unrepresentable_return_values_are_typed_errors() {
    expect_error(&run_src("return function() end"), ErrorKind::ReturnValue);
    expect_error(&run_src("return 0/0"), ErrorKind::ReturnValue);
    expect_error(&run_src("return math.huge"), ErrorKind::ReturnValue);
    expect_error(
        &run_src("local t = {} t.self = t return t"),
        ErrorKind::ReturnValue,
    );
    expect_error(&run_src("return { [true] = 1 }"), ErrorKind::ReturnValue);
    expect_error(
        &run_src("return coroutine.create(function() end)"),
        ErrorKind::ReturnValue,
    );
    expect_error(&run_src("return '\\255\\254'"), ErrorKind::ReturnValue);
}

#[test]
fn shared_subtables_are_not_cycles() {
    assert_eq!(
        expect_ok(&run_src("local s = { 1 } return { a = s, b = s }")),
        json!({ "a": [1], "b": [1] })
    );
}

#[test]
fn syntax_and_runtime_errors_are_classified() {
    let message = expect_error(&run_src("return ("), ErrorKind::Syntax);
    assert!(message.contains("script"), "{message}");
    let message = expect_error(&run_src("error('boom')"), ErrorKind::Runtime);
    assert!(message.contains("boom"), "{message}");
    expect_error(&run_src("local x = nil; return x.y"), ErrorKind::Runtime);
}

#[test]
fn output_before_an_error_is_kept() {
    let response = run_src("print('before') error('after')");
    expect_error(&response, ErrorKind::Runtime);
    assert_eq!(response.output, "before\n");
}

#[test]
fn script_from_path_is_read() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let path = dir.path().join("main.lua");
    std::fs::write(&path, "return args[1]").unwrap_or_else(|e| panic!("write: {e}"));
    let mut req = request("");
    req.script = legalis_adapter_lua::protocol::ScriptSource::Path(path.display().to_string());
    req.args = vec!["p".into()];
    assert_eq!(expect_ok(&common::run_request(req.clone())), json!("p"));

    req.script = legalis_adapter_lua::protocol::ScriptSource::Path(
        dir.path().join("missing.lua").display().to_string(),
    );
    expect_error(&common::run_request(req.clone()), ErrorKind::Io);
}

#[test]
fn unsupported_permissions_are_rejected_not_ignored() {
    let mut req = request("return 1");
    req.permissions.network = true;
    expect_error(
        &common::run_request(req.clone()),
        ErrorKind::UnsupportedPermission,
    );
    let mut req = request("return 1");
    req.permissions.process = true;
    expect_error(
        &common::run_request(req.clone()),
        ErrorKind::UnsupportedPermission,
    );
}

#[test]
fn invalid_limits_are_rejected() {
    let mut req = request("return 1");
    req.limits.timeout_ms = 0;
    expect_error(&common::run_request(req.clone()), ErrorKind::InvalidRequest);
    let mut req = request("return 1");
    req.limits.memory_bytes = 1024;
    expect_error(&common::run_request(req.clone()), ErrorKind::InvalidRequest);
}

#[test]
fn validate_compiles_without_executing() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let marker = dir.path().join("marker");
    // If this ran in a full Lua it would create the marker; here it must not even run.
    let source = format!(
        "local f = io.open({:?}, 'w') f:write('ran') f:close() error('executed')",
        marker.display().to_string()
    );
    assert!(legalis_adapter_lua::validate_source(&source, "probe").is_ok());
    assert!(!marker.exists());
    let error = legalis_adapter_lua::validate_source("return (", "broken");
    assert!(
        matches!(error, Err(ref e) if e.kind == ErrorKind::Syntax),
        "{error:?}"
    );
    let error = legalis_adapter_lua::validate_source("\x1bLua\x54\x00", "bytecode");
    assert!(error.is_err());
}
