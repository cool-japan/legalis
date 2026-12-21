//! Tests of the return-value conversion budget.

use super::*;
use mlua::Lua;

fn eval(lua: &Lua, code: &str) -> Value {
    match lua.load(code).eval::<Value>() {
        Ok(value) => value,
        Err(e) => panic!("{code}: {e}"),
    }
}

fn convert(value: Value, budget: u64) -> Result<Json, ConvertError> {
    returned_values(&[value], budget)
}

/// A table with more entries than the output budget can hold is refused as
/// soon as the count passes what the budget allows, before any entry is
/// examined (so later invalid keys are never reached, and no list of all
/// pairs is built first).
#[test]
fn oversized_tables_stop_on_the_entry_count() {
    let lua = Lua::new();
    // 1000 entries whose keys are tables (invalid as JSON keys).
    let value = eval(
        &lua,
        "local t = {} for i = 1, 1000 do t[{}] = i end return t",
    );
    let error = convert(value, 100).expect_err("refused");
    assert!(
        matches!(error.kind, ErrorKind::OutputLimit),
        "{:?}: {}",
        error.kind,
        error.message
    );
    // The same for a large array.
    let value = eval(
        &lua,
        "local t = {} for i = 1, 100000 do t[i] = i end return t",
    );
    let error = convert(value, 1000).expect_err("refused");
    assert!(matches!(error.kind, ErrorKind::OutputLimit));
}

/// Values that fit keep converting as before.
#[test]
fn fitting_values_convert() {
    let lua = Lua::new();
    let value = eval(&lua, "return {1, 2, 3}");
    assert_eq!(
        convert(value, 1024).ok(),
        Some(serde_json::json!([1, 2, 3]))
    );
    let value = eval(&lua, "return {a = true, [2] = 'x'}");
    assert_eq!(
        convert(value, 1024).ok(),
        Some(serde_json::json!({"a": true, "2": "x"}))
    );
    let value = eval(&lua, "return {}");
    assert_eq!(convert(value, 1024).ok(), Some(serde_json::json!({})));
    let value = eval(&lua, "local t = {} t[{}] = 1 return t");
    let error = convert(value, 1024).expect_err("table key");
    assert!(matches!(error.kind, ErrorKind::ReturnValue));
    // A cycle is still found.
    let value = eval(&lua, "local t = {} t.self = t return t");
    let error = convert(value, 1024).expect_err("cycle");
    assert!(error.message.contains("cycle"), "{}", error.message);
    // Mixed keys (array part plus a string key) become an object.
    let value = eval(&lua, "return {10, 20, x = 1}");
    assert_eq!(
        convert(value, 1024).ok(),
        Some(serde_json::json!({"1": 10, "2": 20, "x": 1}))
    );
}

/// The budget still counts exactly as before for values near the cap: an
/// array of 50 integers costs 2 + 50 * 21 bytes.
#[test]
fn budget_accounting_is_unchanged() {
    let lua = Lua::new();
    let code = "local t = {} for i = 1, 50 do t[i] = i end return t";
    assert!(convert(eval(&lua, code), 2 + 50 * 21).is_ok());
    assert!(convert(eval(&lua, code), 2 + 50 * 21 - 1).is_err());
}
