//! A JSON parser that rejects duplicate object members, shared by the
//! canonical-JSON and JWT code.
//!
//! `serde_json` silently keeps the last value of a duplicated member, so two
//! different texts parse to one value. That is a parser differential:
//! RFC 7515 §5.2 and RFC 7519 §4 require JOSE headers and JWT claims sets
//! with duplicate members to be rejected, and RFC 8785 takes I-JSON input,
//! which forbids them (RFC 7493 §2.3). This parser builds a
//! [`serde_json::Value`] but fails on the first duplicate, at any depth and
//! under any top-level value. Escaped and literal spellings of a name
//! (`"\u0061"` and `"a"`) are the same member.
//!
//! [`for_each_number_token`] exposes the raw number tokens of a text, which
//! the canonical-JSON parser needs because `serde_json` (without its
//! workspace-wide `arbitrary_precision` feature) turns integers beyond 64
//! bits into rounded doubles before any visitor sees them.

use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

use crate::canonical::MAX_DEPTH;
use crate::error::{CryptoError, Result};

struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Strict;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::Bool(v)))
    }

    fn visit_i64<E>(self, v: i64) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::from(v)))
    }

    fn visit_u64<E>(self, v: u64) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::from(v)))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Strict, E> {
        serde_json::Number::from_f64(v)
            .map(|n| Strict(Value::Number(n)))
            .ok_or_else(|| E::custom("non-finite number"))
    }

    fn visit_str<E>(self, v: &str) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::String(v.to_owned())))
    }

    fn visit_string<E>(self, v: String) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::String(v)))
    }

    fn visit_unit<E>(self) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_none<E>(self) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Strict, A::Error> {
        let mut out = Vec::new();
        while let Some(Strict(v)) = seq.next_element()? {
            out.push(v);
        }
        Ok(Strict(Value::Array(out)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Strict, A::Error> {
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if out.contains_key(&key) {
                return Err(de::Error::custom(format!("duplicate member {key:?}")));
            }
            let Strict(v) = map.next_value()?;
            out.insert(key, v);
        }
        Ok(Strict(Value::Object(out)))
    }
}

/// Parses `bytes` as one JSON value, rejecting duplicate members anywhere.
pub(crate) fn parse_value(what: &'static str, bytes: &[u8]) -> Result<Value> {
    check_depth(bytes)?;
    let invalid = |e: serde_json::Error| CryptoError::malformed(what, format!("invalid JSON: {e}"));
    let mut de = serde_json::Deserializer::from_slice(bytes);
    // The depth is bounded by `check_depth` above (`MAX_DEPTH` levels, the
    // same limit as for values), so serde_json's own, lower limit is off.
    de.disable_recursion_limit();
    let Strict(value) = Strict::deserialize(&mut de).map_err(invalid)?;
    de.end().map_err(invalid)?;
    Ok(value)
}

/// Refuses JSON text nested deeper than [`MAX_DEPTH`], counting `[` and `{`
/// outside strings, before any recursive parsing.
fn check_depth(bytes: &[u8]) -> Result<()> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(CryptoError::limit(format!(
                        "JSON nesting deeper than {MAX_DEPTH}"
                    )));
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

/// Parses `bytes` as one JSON object, rejecting duplicate members anywhere.
pub(crate) fn parse_object(what: &'static str, bytes: &[u8]) -> Result<Map<String, Value>> {
    match parse_value(what, bytes)? {
        Value::Object(m) => Ok(m),
        _ => Err(CryptoError::malformed(what, "not a JSON object")),
    }
}

/// Calls `f` with the raw text of every number token of `json`, in order.
///
/// `json` must already be known to be valid JSON (parse it first): the scan
/// only tracks string boundaries, and outside strings a `-` or a digit can
/// only start a number in valid JSON.
pub(crate) fn for_each_number_token(
    json: &str,
    mut f: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let bytes = json.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    while let Some(&b) = bytes.get(i) {
        if in_string {
            match b {
                b'\\' => i += 2,
                b'"' => {
                    in_string = false;
                    i += 1;
                }
                _ => i += 1,
            }
            continue;
        }
        match b {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                while bytes
                    .get(i)
                    .is_some_and(|c| matches!(c, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
                {
                    i += 1;
                }
                // Token bytes are ASCII, so these are char boundaries.
                let token = json.get(start..i).ok_or(CryptoError::Internal {
                    context: "JSON number token is not on a char boundary",
                })?;
                f(token)?;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(json: &str) -> Vec<String> {
        let mut out = Vec::new();
        for_each_number_token(json, |t| {
            out.push(t.to_owned());
            Ok(())
        })
        .unwrap();
        out
    }

    #[test]
    fn number_tokens_skip_strings_and_escapes() {
        assert_eq!(
            numbers(r#"{"a1":[-1.5e+3,0],"b\"2":"3\\","c":true,"d":18446744073709551616}"#),
            ["-1.5e+3", "0", "18446744073709551616"]
        );
        assert_eq!(numbers("7"), ["7"]);
        assert!(numbers(r#""\u0031""#).is_empty());
    }

    #[test]
    fn top_level_values_of_any_kind() {
        assert!(parse_value("t", b"[1,{\"a\":1,\"a\":2}]").is_err());
        assert_eq!(parse_value("t", b" 3 ").unwrap(), Value::from(3));
        assert!(parse_value("t", b"\"x\"").is_ok());
    }

    #[test]
    fn duplicates_rejected_at_any_depth() {
        assert!(parse_object("t", br#"{"a":1,"b":[1,{"c":null}]}"#).is_ok());
        assert!(
            parse_object("t", br#"{"a":1,"a":2}"#)
                .unwrap_err()
                .is_malformed()
        );
        assert!(parse_object("t", br#"{"x":{"a":1,"a":1}}"#).is_err());
        assert!(parse_object("t", br#"[1]"#).is_err());
        assert!(parse_object("t", br#"{"a":1} x"#).is_err());
        assert!(parse_object("t", b"{\"a\":\"\xff\"}").is_err());
        // Escaped and literal forms of one name are the same member.
        assert!(parse_object("t", br#"{"alg":1,"\u0061lg":2}"#).is_err());
    }
}
