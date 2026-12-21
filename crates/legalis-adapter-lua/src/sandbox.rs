//! Construction of the whitelisted script environment.
//!
//! Scripts run with a fresh environment table as `_ENV` (and `_G`). It holds
//! only what the script API promises:
//!
//! * base functions: `assert error ipairs next pairs rawequal rawget rawlen
//!   rawset select tonumber tostring type getmetatable _VERSION` plus
//!   wrapped `pcall` / `xpcall` / `setmetatable` (refusing `__gc`, because
//!   Lua runs finalizers with hooks disabled, beyond the timeout's reach);
//! * libraries: `string` (without `dump`), `table`, `math`, `utf8`,
//!   `coroutine` (with wrapped `resume` / `close`), and `os` reduced to
//!   `date time clock difftime`;
//! * host values added by the engine: `print`, `args`, `env`, `cwd`, and
//!   `fs` when a filesystem grant exists.
//!
//! Not present: `require package io debug dofile loadfile load loadstring
//! collectgarbage warn string.dump` and every other `os` function. The string
//! metatable and the environment table carry `__metatable = false`, so
//! `getmetatable` cannot hand out the real `string` table or replace the
//! environment's metatable.

use crate::limits::LimitState;
use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value};
use std::sync::Arc;

/// Base-library globals copied into the sandbox as they are.
const SAFE_BASE: &[&str] = &[
    "assert",
    "error",
    "ipairs",
    "next",
    "pairs",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "tonumber",
    "tostring",
    "type",
    "getmetatable",
    "_VERSION",
];

/// `coroutine` functions copied as they are (`resume` / `close` are wrapped).
const SAFE_COROUTINE: &[&str] = &[
    "create",
    "isyieldable",
    "running",
    "status",
    "wrap",
    "yield",
];

/// `os` functions kept.
const SAFE_OS: &[&str] = &["clock", "date", "difftime", "time"];

/// Globals removed from the real global table as defence in depth (the
/// script never sees the real globals, but nothing should be left there
/// that a future mistake could expose).
const STRIPPED_GLOBALS: &[&str] = &[
    "collectgarbage",
    "dofile",
    "load",
    "loadfile",
    "loadstring",
    "require",
    "warn",
];

/// Wrappers that re-check sticky limits after every protected call, so a
/// limit error caught by `pcall` & co. is raised again immediately. Written
/// in Lua so that yields across them keep working.
const WRAPPERS: &str = r#"
local raw_pcall, raw_xpcall, raw_resume, raw_close, guard,
      raw_setmetatable, raw_rawget, raw_type, raw_error = ...
local function pass(ok, ...)
  guard(ok, (...))
  return ok, ...
end
local function pcall(f, ...) return pass(raw_pcall(f, ...)) end
local function xpcall(f, handler, ...)
  -- Lua runs a message handler for an error raised by the instruction hook
  -- with hooks disabled, so the handler must re-check the limits itself.
  local function checked_handler(...)
    guard(true, nil)
    return handler(...)
  end
  return pass(raw_xpcall(f, checked_handler, ...))
end
local function resume(co, ...) return pass(raw_resume(co, ...)) end
local function close(co) return pass(raw_close(co)) end
local function setmetatable(t, mt)
  -- Finalizers run with hooks disabled (no timeout), so they are refused.
  if raw_type(mt) == "table" and raw_rawget(mt, "__gc") ~= nil then
    raw_error("__gc metamethods are not available in the sandbox", 2)
  end
  return raw_setmetatable(t, mt)
end
return pcall, xpcall, resume, close, setmetatable
"#;

/// `pcall`, `xpcall`, `coroutine.resume`, `coroutine.close`, `setmetatable`.
type Wrappers = (Function, Function, Function, Function, Function);

/// Libraries loaded into the state (the base library is always loaded).
pub(crate) fn libraries() -> StdLib {
    StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE | StdLib::OS
}

/// Create a Lua state with only the safe libraries.
pub(crate) fn new_state() -> mlua::Result<Lua> {
    Lua::new_with(libraries(), LuaOptions::default())
}

/// Build the sandbox environment table. The caller adds host values.
pub(crate) fn build_environment(lua: &Lua, limits: &Arc<LimitState>) -> mlua::Result<Table> {
    let globals = lua.globals();

    // The string metatable's __index is the real `string` table, reachable
    // through method calls; sanitise that table itself.
    let string_lib: Table = globals.raw_get("string")?;
    string_lib.raw_set("dump", Value::Nil)?;
    lua.load("getmetatable('').__metatable = false")
        .set_name("=legalis-sandbox")
        .exec()?;

    let env = lua.create_table()?;
    for name in SAFE_BASE {
        let value: Value = globals.raw_get(*name)?;
        env.raw_set(*name, value)?;
    }
    for name in ["string", "table", "math", "utf8"] {
        let value: Value = globals.raw_get(name)?;
        env.raw_set(name, value)?;
    }

    let raw_coroutine: Table = globals.raw_get("coroutine")?;
    let raw_os: Table = globals.raw_get("os")?;
    let raw_pcall: Function = globals.raw_get("pcall")?;
    let raw_xpcall: Function = globals.raw_get("xpcall")?;
    let raw_resume: Function = raw_coroutine.raw_get("resume")?;
    let raw_close: Function = raw_coroutine.raw_get("close")?;
    let raw_setmetatable: Function = globals.raw_get("setmetatable")?;
    let raw_rawget: Function = globals.raw_get("rawget")?;
    let raw_type: Function = globals.raw_get("type")?;
    let raw_error: Function = globals.raw_get("error")?;
    let guard = limits.guard_function(lua)?;
    let (pcall, xpcall, resume, close, setmetatable): Wrappers =
        lua.load(WRAPPERS).set_name("=legalis-sandbox").call((
            raw_pcall,
            raw_xpcall,
            raw_resume,
            raw_close,
            guard,
            raw_setmetatable,
            raw_rawget,
            raw_type,
            raw_error,
        ))?;
    env.raw_set("pcall", pcall)?;
    env.raw_set("xpcall", xpcall)?;
    env.raw_set("setmetatable", setmetatable)?;

    let coroutine = lua.create_table()?;
    for name in SAFE_COROUTINE {
        let value: Value = raw_coroutine.raw_get(*name)?;
        coroutine.raw_set(*name, value)?;
    }
    coroutine.raw_set("resume", resume)?;
    coroutine.raw_set("close", close)?;
    env.raw_set("coroutine", coroutine)?;

    let os = lua.create_table()?;
    for name in SAFE_OS {
        let value: Value = raw_os.raw_get(*name)?;
        os.raw_set(*name, value)?;
    }
    env.raw_set("os", os)?;

    env.raw_set("_G", env.clone())?;
    let protect = lua.create_table()?;
    protect.raw_set("__metatable", false)?;
    env.set_metatable(Some(protect))?;

    for name in STRIPPED_GLOBALS {
        globals.raw_set(*name, Value::Nil)?;
    }
    globals.raw_set("os", Value::Nil)?;

    Ok(env)
}
