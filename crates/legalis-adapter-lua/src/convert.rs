//! Conversion of Lua return values to JSON.
//!
//! Rules (raw access only; no metamethod runs during conversion):
//!
//! * `nil` -> `null`, booleans -> booleans, integers -> integers, finite
//!   floats -> numbers; NaN and infinities are errors.
//! * strings must be valid UTF-8.
//! * a non-empty table whose keys are exactly `1..=n` -> array; any other
//!   table (including `{}`) -> object. Object keys must be strings or
//!   integers (integers become their decimal text); two keys mapping to the
//!   same text are an error.
//! * functions, coroutines and userdata are errors; so are cycles and nesting
//!   deeper than [`MAX_DEPTH`]. Shared (non-cyclic) subtables are copied.
//! * the encoded size is budgeted against the output cap while converting,
//!   so shared subtables cannot blow up exponentially. Tables are walked
//!   twice without collecting their pairs (a counting pass, then the
//!   conversion), and the counting pass stops as soon as the number of
//!   entries alone cannot fit in the remaining budget, so the adapter's own
//!   memory stays proportional to the output cap, not to the table.

use crate::protocol::ErrorKind;
use mlua::{Table, Value};
use serde_json::{Map, Number, Value as Json};
use std::ffi::c_void;

/// Maximum table nesting depth of a return value.
pub(crate) const MAX_DEPTH: usize = 128;

/// The least budget any table entry spends: one separator byte plus the
/// shortest encoded value (`""` or `{}`, two bytes).
const MIN_ENTRY_BYTES: u64 = 3;

/// Conversion failure.
#[derive(Debug, Clone)]
pub(crate) struct ConvertError {
    pub(crate) kind: ErrorKind,
    pub(crate) message: String,
}

impl ConvertError {
    fn value(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::ReturnValue,
            message: message.into(),
        }
    }
}

struct Converter {
    budget: u64,
    used: u64,
    path: Vec<*const c_void>,
}

impl Converter {
    fn spend(&mut self, bytes: usize) -> Result<(), ConvertError> {
        self.used = self
            .used
            .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
        if self.used > self.budget {
            return Err(self.limit_error());
        }
        Ok(())
    }

    fn string(&mut self, s: &mlua::LuaString) -> Result<String, ConvertError> {
        let text = s
            .to_str()
            .map_err(|_| ConvertError::value("returned string is not valid UTF-8"))?
            .to_string();
        self.spend(text.len() + 2)?;
        Ok(text)
    }

    fn value(&mut self, value: &Value) -> Result<Json, ConvertError> {
        match value {
            Value::Nil => {
                self.spend(4)?;
                Ok(Json::Null)
            }
            Value::Boolean(b) => {
                self.spend(5)?;
                Ok(Json::Bool(*b))
            }
            Value::Integer(i) => {
                self.spend(20)?;
                Ok(Json::Number(Number::from(*i)))
            }
            Value::Number(n) => {
                self.spend(24)?;
                Number::from_f64(*n).map(Json::Number).ok_or_else(|| {
                    ConvertError::value(format!("returned number {n} is not finite"))
                })
            }
            Value::String(s) => Ok(Json::String(self.string(s)?)),
            Value::Table(t) => self.table(t),
            other => Err(ConvertError::value(format!(
                "a {} cannot be returned as JSON",
                other.type_name()
            ))),
        }
    }

    fn table(&mut self, table: &Table) -> Result<Json, ConvertError> {
        let pointer = table.to_pointer();
        if self.path.contains(&pointer) {
            return Err(ConvertError::value("returned table contains a cycle"));
        }
        if self.path.len() >= MAX_DEPTH {
            return Err(ConvertError::value(format!(
                "returned table is nested deeper than {MAX_DEPTH} levels"
            )));
        }
        self.path.push(pointer);
        let result = self.table_body(table);
        self.path.pop();
        result
    }

    /// Count the entries of `table` without storing them, and tell whether
    /// its keys are exactly `1..=raw_len`. Stops with an output-limit error
    /// as soon as the count alone proves the encoded table cannot fit: every
    /// entry costs at least [`MIN_ENTRY_BYTES`] (one separator plus the
    /// shortest encoded value), so no value that fits is refused.
    fn scan(&mut self, table: &Table) -> Result<bool, ConvertError> {
        let len = table.raw_len();
        let remaining = self.budget.saturating_sub(self.used);
        let mut count: u64 = 0;
        let mut keys_in_range = true;
        for pair in table.pairs::<Value, Value>() {
            let (key, _) = pair.map_err(|e| ConvertError::value(e.to_string()))?;
            count += 1;
            if count.saturating_mul(MIN_ENTRY_BYTES) > remaining {
                return Err(self.limit_error());
            }
            if keys_in_range {
                keys_in_range = matches!(key, Value::Integer(i) if i >= 1 && usize::try_from(i).is_ok_and(|i| i <= len));
            }
        }
        Ok(len > 0 && keys_in_range && usize::try_from(count).is_ok_and(|count| count == len))
    }

    fn limit_error(&self) -> ConvertError {
        ConvertError {
            kind: ErrorKind::OutputLimit,
            message: format!(
                "returned value exceeds the output cap of {} bytes",
                self.budget
            ),
        }
    }

    fn table_body(&mut self, table: &Table) -> Result<Json, ConvertError> {
        self.spend(2)?;
        let len = table.raw_len();
        let is_array = self.scan(table)?;
        if is_array {
            let mut items = Vec::with_capacity(len);
            for index in 1..=len {
                let item: Value = table
                    .raw_get(index)
                    .map_err(|e| ConvertError::value(e.to_string()))?;
                self.spend(1)?;
                items.push(self.value(&item)?);
            }
            return Ok(Json::Array(items));
        }
        let mut map = Map::new();
        for pair in table.pairs::<Value, Value>() {
            let (key, item) = pair.map_err(|e| ConvertError::value(e.to_string()))?;
            let key = match &key {
                Value::String(s) => self.string(s)?,
                Value::Integer(i) => {
                    self.spend(22)?;
                    i.to_string()
                }
                other => {
                    return Err(ConvertError::value(format!(
                        "a table key of type {} cannot be a JSON object key",
                        other.type_name()
                    )));
                }
            };
            self.spend(1)?;
            let item = self.value(&item)?;
            if map.insert(key.clone(), item).is_some() {
                return Err(ConvertError::value(format!(
                    "returned table has two keys that both become \"{key}\""
                )));
            }
        }
        Ok(Json::Object(map))
    }
}

/// Convert the values returned by a chunk: none -> `null`, one -> itself,
/// several -> array.
pub(crate) fn returned_values(values: &[Value], budget: u64) -> Result<Json, ConvertError> {
    let mut converter = Converter {
        budget,
        used: 0,
        path: Vec::new(),
    };
    match values {
        [] => Ok(Json::Null),
        [single] => converter.value(single),
        many => many
            .iter()
            .map(|v| converter.value(v))
            .collect::<Result<Vec<_>, _>>()
            .map(Json::Array),
    }
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
