//! Every sandbox escape attempt must fail closed.

mod common;

use common::{expect_error, expect_ok, run_src};
use legalis_adapter_lua::protocol::ErrorKind;
use serde_json::json;

/// Each probe must raise (runtime error) rather than reach a capability.
fn assert_fails(source: &str) {
    let response = run_src(source);
    assert!(
        !response.success,
        "escape attempt succeeded: {source}\n{response:?}"
    );
    let kind = response.error.as_ref().map(|e| e.kind);
    assert_eq!(kind, Some(ErrorKind::Runtime), "{source}: {response:?}");
}

#[test]
fn removed_globals_are_nil() {
    let value = expect_ok(&run_src(
        "return { require = type(require), io = type(io), debug = type(debug), package = type(package), dofile = type(dofile), loadfile = type(loadfile), load = type(load), loadstring = type(loadstring), collectgarbage = type(collectgarbage), warn = type(warn), dump = type(string.dump), getenv = type(os.getenv), execute = type(os.execute), remove = type(os.remove), exit = type(os.exit) }",
    ));
    let expected = json!({
        "require": "nil", "io": "nil", "debug": "nil", "package": "nil", "dofile": "nil",
        "loadfile": "nil", "load": "nil", "loadstring": "nil", "collectgarbage": "nil",
        "warn": "nil", "dump": "nil", "getenv": "nil", "execute": "nil", "remove": "nil",
        "exit": "nil"
    });
    assert_eq!(value, expected);
}

#[test]
fn require_os_fails() {
    assert_fails("local os = require('os') return os.execute('true')");
}

#[test]
fn io_open_fails() {
    assert_fails("return io.open('/etc/passwd')");
}

#[test]
fn os_execute_fails() {
    assert_fails("return os.execute('echo pwned')");
}

#[test]
fn os_getenv_fails() {
    assert_fails("return os.getenv('PATH')");
}

#[test]
fn os_exit_and_remove_fail() {
    assert_fails("os.exit(0)");
    assert_fails("os.remove('x')");
}

#[test]
fn load_with_bytecode_fails() {
    assert_fails("return load('\\27Lua\\84\\0')()");
    assert_fails("return load(string.char(27, 76, 117, 97))");
}

#[test]
fn string_dump_fails_including_via_metatable_index() {
    assert_fails("return string.dump(print)");
    assert_fails("return ('x').dump(function() end)");
}

#[test]
fn debug_getregistry_fails() {
    assert_fails("return debug.getregistry()");
}

#[test]
fn string_metatable_is_protected() {
    // getmetatable('') must not hand out the real metatable / string table.
    let value = expect_ok(&run_src("return getmetatable('')"));
    assert_eq!(value, json!(false));
    assert_fails("return getmetatable('').__index.dump(print)");
    assert_fails("getmetatable('').__index = {}");
}

#[test]
fn global_table_metatable_cannot_be_replaced() {
    assert_fails("setmetatable(_G, { __index = function(_, k) return k end })");
    let value = expect_ok(&run_src("return getmetatable(_G)"));
    assert_eq!(value, json!(false));
}

#[test]
fn g_is_the_sandbox_environment() {
    let value = expect_ok(&run_src(
        "x_marker = 1 return { same = (_G == _ENV), via_g = _G.x_marker, io = rawget(_G, 'io') == nil }",
    ));
    assert_eq!(value, json!({ "same": true, "via_g": 1, "io": true }));
}

#[test]
fn host_function_errors_do_not_leak_metatables() {
    // Error values produced by host functions are userdata; their metatable
    // must be protected as well.
    let value = expect_ok(&run_src(
        "local ok, e = pcall(print, setmetatable({}, { __tostring = function() error('x') end })) return { ok = ok, mt = type(getmetatable(e)) }",
    ));
    assert_eq!(value["ok"], json!(false));
    assert_ne!(value["mt"], json!("table"));
}

#[test]
fn library_tables_do_not_expose_hidden_functions() {
    let value = expect_ok(&run_src(
        "local found = {} for _, lib in ipairs({ string, table, math, utf8, coroutine, os }) do for k, v in pairs(lib) do if k == 'dump' or k == 'execute' or k == 'getenv' or k == 'loadlib' then found[#found + 1] = k end end end return #found",
    ));
    assert_eq!(value, json!(0));
}

#[test]
fn rawget_on_string_metatable_is_not_possible() {
    // `rawget` needs a table; the protected metatable value is `false`.
    assert_fails("return rawget(getmetatable(''), '__index')");
}

#[test]
fn coroutine_wrapped_infinite_loop_times_out() {
    let (response, elapsed) = common::timed(|| {
        run_src("local co = coroutine.wrap(function() while true do end end) co()")
    });
    expect_error(&response, ErrorKind::Timeout);
    assert!(elapsed.as_secs() < 10, "took {elapsed:?}");
}

#[test]
fn coroutine_resume_cannot_swallow_the_timeout() {
    let (response, elapsed) = common::timed(|| {
        run_src(
            "while true do local co = coroutine.create(function() while true do end end) coroutine.resume(co) end",
        )
    });
    expect_error(&response, ErrorKind::Timeout);
    assert!(elapsed.as_secs() < 10, "took {elapsed:?}");
}

#[test]
fn pcall_cannot_swallow_the_timeout() {
    let (response, elapsed) =
        common::timed(|| run_src("while true do pcall(function() while true do end end) end"));
    expect_error(&response, ErrorKind::Timeout);
    assert!(elapsed.as_secs() < 10, "took {elapsed:?}");
}

#[test]
fn xpcall_with_looping_handler_cannot_swallow_the_timeout() {
    let (response, elapsed) = common::timed(|| {
        run_src(
            "while true do xpcall(function() while true do end end, function(e) while true do end end) end",
        )
    });
    expect_error(&response, ErrorKind::Timeout);
    assert!(elapsed.as_secs() < 10, "took {elapsed:?}");
}

#[test]
fn shadowed_pcall_reference_still_cannot_swallow() {
    // Saving pcall in a local before the loop must not bypass the check.
    let (response, _) = common::timed(|| {
        run_src(
            "local p = pcall local r = coroutine.resume while true do p(function() while true do end end) end",
        )
    });
    expect_error(&response, ErrorKind::Timeout);
}

#[test]
fn gc_metamethods_are_refused() {
    // Lua runs finalizers with hooks disabled, so a looping __gc would be
    // beyond the timeout; setmetatable refuses __gc outright.
    let (response, elapsed) = common::timed(|| {
        run_src("setmetatable({}, { __gc = function() while true do end end }) return 1")
    });
    let message = expect_error(&response, ErrorKind::Runtime);
    assert!(message.contains("__gc"), "{message}");
    assert!(elapsed.as_secs() < 10, "took {elapsed:?}");
    assert_fails("setmetatable({}, { __gc = false })");
    // Adding __gc after setmetatable does not mark the table for finalization.
    let response = run_src(
        "local mt = {} setmetatable({}, mt) mt.__gc = function() while true do end end for i = 1, 100000 do local t = { i } end return 1",
    );
    assert_eq!(expect_ok(&response), json!(1));
}

#[test]
fn ordinary_metatables_still_work() {
    let value = expect_ok(&run_src(
        "local v = setmetatable({}, { __index = function(_, k) return k .. '!' end, __add = function() return 42 end }) return { v.x, v + v }",
    ));
    assert_eq!(value, json!(["x!", 42]));
}

// To-be-closed variables whose `__close` loops after a hook-raised timeout
// are covered by the binary's watchdog (see tests/binary.rs): mlua (0.11 and
// 0.12) truncates the interrupted frame from inside the hook, so Lua runs those
// `__close` handlers with hooks disabled, beyond the in-process timeout.

#[test]
fn close_metamethods_still_work_normally() {
    let value = expect_ok(&run_src(
        "local log = {} do local x <close> = setmetatable({}, { __close = function() log[#log + 1] = 'closed' end }) log[#log + 1] = 'body' end return log",
    ));
    assert_eq!(value, json!(["body", "closed"]));
}

#[test]
fn memory_error_inside_wrapped_coroutine_is_a_memory_limit() {
    let response = run_src("coroutine.wrap(function() return string.rep('x', 1 << 30) end)()");
    expect_error(&response, ErrorKind::MemoryLimit);
}

#[test]
fn coroutine_wrap_still_works() {
    let value = expect_ok(&run_src(
        "local gen = coroutine.wrap(function(a) local b = coroutine.yield(a + 1) coroutine.yield(b * 2) return 'end' end) return { gen(1), gen(10), gen(), type(gen) }",
    ));
    assert_eq!(value, json!([2, 20, "end", "function"]));
    let message = expect_error(
        &run_src("coroutine.wrap(function() error('inner', 0) end)()"),
        ErrorKind::Runtime,
    );
    assert!(message.contains("inner"), "{message}");
    expect_error(
        &run_src("local f = coroutine.wrap(function() end) f() f()"),
        ErrorKind::Runtime,
    );
}
