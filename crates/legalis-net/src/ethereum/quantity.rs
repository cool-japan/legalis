//! JSON-RPC value encodings: hex quantities (`0x1a`) and byte strings
//! (`0xdeadbeef`), following the Ethereum execution API specification.
//!
//! Quantities are written without leading zeros (`0x0` for zero). When
//! reading, a quantity with leading zeros is accepted (it is unambiguous
//! and some nodes produce it); `0x` alone, missing prefixes, non-hex digits
//! and overflow are rejected.

use serde_json::Value;

use super::error::invalid_value;
use crate::error::NetError;

/// Encode `value` as a quantity.
pub(crate) fn encode_quantity(value: u128) -> String {
    format!("0x{value:x}")
}

/// Encode bytes as `0x`-prefixed lower-case hex.
pub(crate) fn encode_data(bytes: &[u8]) -> String {
    format!("0x{}", hex::encode(bytes))
}

pub(crate) fn parse_quantity_u128(what: &str, text: &str) -> Result<u128, NetError> {
    let digits = text
        .strip_prefix("0x")
        .ok_or_else(|| invalid_value(what, "missing 0x prefix"))?;
    if digits.is_empty() {
        return Err(invalid_value(what, "empty quantity"));
    }
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid_value(what, "not a hex quantity"));
    }
    let significant = digits.trim_start_matches('0');
    if significant.len() > 32 {
        return Err(invalid_value(what, "quantity wider than 128 bits"));
    }
    if significant.is_empty() {
        return Ok(0);
    }
    u128::from_str_radix(significant, 16).map_err(|e| invalid_value(what, e.to_string()))
}

pub(crate) fn parse_quantity_u64(what: &str, text: &str) -> Result<u64, NetError> {
    u64::try_from(parse_quantity_u128(what, text)?)
        .map_err(|_| invalid_value(what, "quantity wider than 64 bits"))
}

pub(crate) fn parse_data(what: &str, text: &str) -> Result<Vec<u8>, NetError> {
    let digits = text
        .strip_prefix("0x")
        .ok_or_else(|| invalid_value(what, "missing 0x prefix"))?;
    hex::decode(digits).map_err(|e| invalid_value(what, e.to_string()))
}

pub(crate) fn parse_fixed<const N: usize>(what: &str, text: &str) -> Result<[u8; N], NetError> {
    let bytes = parse_data(what, text)?;
    bytes
        .try_into()
        .map_err(|_| invalid_value(what, format!("expected {N} bytes")))
}

/// The string member `name` of a JSON object.
pub(crate) fn str_field<'a>(object: &'a Value, name: &str) -> Result<&'a str, NetError> {
    object
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_value(name, "missing or not a string"))
}

/// The string member `name`, or `None` when absent or `null`.
pub(crate) fn opt_str_field<'a>(
    object: &'a Value,
    name: &str,
) -> Result<Option<&'a str>, NetError> {
    match object.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(invalid_value(name, "not a string")),
    }
}

pub(crate) fn u64_field(object: &Value, name: &str) -> Result<u64, NetError> {
    parse_quantity_u64(name, str_field(object, name)?)
}

pub(crate) fn opt_u64_field(object: &Value, name: &str) -> Result<Option<u64>, NetError> {
    opt_str_field(object, name)?
        .map(|t| parse_quantity_u64(name, t))
        .transpose()
}

pub(crate) fn opt_u128_field(object: &Value, name: &str) -> Result<Option<u128>, NetError> {
    opt_str_field(object, name)?
        .map(|t| parse_quantity_u128(name, t))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantities_are_strict() {
        assert_eq!(encode_quantity(0), "0x0");
        assert_eq!(encode_quantity(1024), "0x400");
        assert!(matches!(parse_quantity_u64("q", "0x400"), Ok(1024)));
        assert!(matches!(parse_quantity_u64("q", "0x0"), Ok(0)));
        assert!(matches!(parse_quantity_u64("q", "0x0400"), Ok(1024)));
        for bad in ["", "0x", "400", "0xg", "0x10000000000000000"] {
            assert!(parse_quantity_u64("q", bad).is_err(), "{bad}");
        }
        assert!(parse_quantity_u128("q", &format!("0x1{}", "0".repeat(32))).is_err());
        assert!(parse_fixed::<2>("d", "0xabcd").is_ok());
        assert!(parse_fixed::<2>("d", "0xabcdef").is_err());
    }
}
