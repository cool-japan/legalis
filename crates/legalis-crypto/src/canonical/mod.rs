//! RFC 8785 JSON Canonicalization Scheme (JCS) and canonical digests.
//!
//! JCS gives every JSON value exactly one byte representation:
//!
//! * no whitespace;
//! * object members sorted by their names compared as arrays of UTF-16
//!   code units (so `"\u{1F600}"` sorts *before* `"\u{FB33}"`);
//! * strings escaped exactly as ECMAScript `JSON.stringify` does (`\b \t \n
//!   \f \r \" \\`, other control characters as lowercase `\u00xx`,
//!   everything else, including U+007F and U+2028, written as is);
//! * numbers written as ECMAScript writes IEEE 754 doubles (`1e+30`,
//!   `0.000001`, `1e-7`, `-0` as `0`).
//!
//! This is the encoding every Legalis crate uses for content hashes of
//! statutes and records, through [`canonical_digest`].
//!
//! # Strictness
//!
//! These inputs are rejected with [`CryptoError::Malformed`] instead of
//! being altered silently:
//!
//! * NaN and infinities (RFC 8785 §3.2.2.3);
//! * integers that canonicalisation would alter: beyond 2^53
//!   ([`MAX_SAFE_INTEGER`]) an integer is accepted only if its decimal text
//!   is already the JCS form of the nearest double (`1534507684522213000`);
//!   `9007199254740993` or `u64::MAX` would be rounded, so two different
//!   identifiers could canonicalise to the same number. Encode such values
//!   (64-bit IDs, nanosecond timestamps, money in minor units) as strings.
//!   For JSON *text* ([`canonicalize_str`], [`parse_strict`]) the rule is
//!   applied to the literal token, so integers beyond the 64-bit range
//!   (`18446744073709551616`, `-9223372036854775809`, 30-digit literals)
//!   are rejected too instead of being rounded through a double;
//! * duplicate object members: in JSON text at any depth (RFC 8785 takes
//!   I-JSON input, and RFC 7493 §2.3 forbids duplicate names; `"\u0061"`
//!   and `"a"` are the same name), and duplicate keys produced by a custom
//!   `Serialize` impl;
//! * map keys that are not strings, chars, integers or booleans;
//! * nesting deeper than [`MAX_DEPTH`] (reported as
//!   [`CryptoError::LimitExceeded`]).
//!
//! A `serde_json::Value` cannot hold a duplicate member or an integer
//! beyond 64 bits: `serde_json::from_str` has already resolved them (last
//! member wins, big integers rounded) before [`canonicalize_value`] sees the
//! value. **Parse untrusted JSON text with [`parse_strict`]** (or hash it
//! with [`canonicalize_str`]), never with `serde_json::from_str`, when the
//! result feeds a digest or a signature.
//!
//! `f32` values are widened exactly to `f64`, so `0.1_f32` is written as
//! `0.10000000149011612`: JCS numbers are doubles.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::canonical::{canonical_digest, to_canonical_string};
//!
//! let v = serde_json::json!({"b": [1e30, 4.50], "a": "\u{20ac}\n"});
//! assert_eq!(to_canonical_string(&v)?, r#"{"a":"€\n","b":[1e+30,4.5]}"#);
//!
//! // Key order and number spelling do not change the digest.
//! let w: serde_json::Value = serde_json::from_str(r#"{ "a": "€\n", "b": [1E30, 4.5] }"#).unwrap();
//! assert_eq!(canonical_digest("legalis/example/v1", &v)?, canonical_digest("legalis/example/v1", &w)?);
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod number;
mod serializer;

use serde::Serialize;
use serde_json::Value;

pub use number::MAX_SAFE_INTEGER;

use crate::error::{CryptoError, Result};
use crate::hash::{Digest, HashAlgorithm, PrefixedDigest, Transcript};

/// Maximum nesting depth of arrays and objects.
pub const MAX_DEPTH: usize = 128;

/// Label of the single transcript field written by [`canonical_digest`].
pub const CANONICAL_FIELD_LABEL: &str = "jcs";

/// Canonicalises a `serde_json::Value` to its RFC 8785 text.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for integers beyond 2^53;
/// [`CryptoError::LimitExceeded`] beyond [`MAX_DEPTH`].
pub fn canonicalize_value(value: &Value) -> Result<String> {
    let mut out = String::new();
    write_value(&mut out, value, 0)?;
    Ok(out)
}

/// Canonicalises any `Serialize` value to its RFC 8785 text.
///
/// # Errors
///
/// See the [module documentation](self#strictness).
pub fn to_canonical_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    let v = serializer::to_value(value)?;
    canonicalize_value(&v)
}

/// Canonicalises any `Serialize` value to its RFC 8785 UTF-8 bytes.
///
/// # Errors
///
/// See the [module documentation](self#strictness).
pub fn to_canonical_bytes<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    to_canonical_string(value).map(String::into_bytes)
}

/// Serializes `value` to a `serde_json::Value` under the strictness rules.
pub(crate) fn serialize_strict<T: Serialize + ?Sized>(value: &T) -> Result<Value> {
    serializer::to_value(value)
}

/// Parses JSON text strictly: duplicate object members (at any depth) and
/// integer literals that a double cannot hold exactly are rejected instead
/// of being resolved silently.
///
/// Use this instead of `serde_json::from_str` for any text whose value
/// feeds [`canonical_digest`] or a signature: with `serde_json`,
/// `{"a":1,"a":2}` and `{"a":2}` parse to the same value, and so do
/// `18446744073709551616` and `18446744073709551617`.
///
/// # Example
///
/// ```
/// use legalis_crypto::canonical::{canonical_digest, parse_strict};
///
/// let v = parse_strict(r#"{"statute":"A-1","rev":3}"#)?;
/// let _digest = canonical_digest("legalis/example/v1", &v)?;
/// assert!(parse_strict(r#"{"a":1,"a":2}"#).unwrap_err().is_malformed());
/// assert!(parse_strict("[18446744073709551617]").unwrap_err().is_malformed());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
///
/// # Errors
///
/// [`CryptoError::Malformed`] for invalid JSON, a duplicate member, or an
/// integer literal beyond 2^53 ([`MAX_SAFE_INTEGER`]) whose text is not the
/// RFC 8785 form of the nearest double.
pub fn parse_strict(json: &str) -> Result<Value> {
    let value = crate::json_strict::parse_value("JSON", json.as_bytes())?;
    crate::json_strict::for_each_number_token(json, check_integer_token)?;
    Ok(value)
}

/// Applies the integer exactness rule to one raw number token.
///
/// Tokens with a fraction or exponent are doubles by definition and always
/// pass. An integer token passes when a double holds it exactly, or when its
/// text is already the RFC 8785 form of the nearest double. The rule is
/// applied to the literal text because `serde_json` has already rounded an
/// integer beyond 64 bits to a double by the time a visitor sees it.
fn check_integer_token(token: &str) -> Result<()> {
    if !is_integer_text(token) {
        return Ok(());
    }
    if let Ok(value) = token.parse::<i128>() {
        // Compares values, so `-0` (the integer zero) is accepted.
        return number::integer_text_if_exact(value)
            .map(|_| ())
            .ok_or_else(number::inexact_integer);
    }
    // Beyond i128: `str::parse::<f64>` rounds correctly to the nearest
    // double, whose JCS text must equal the token.
    let nearest: f64 = token.parse().map_err(|_| number::inexact_integer())?;
    let mut ecma = String::new();
    number::write_f64(&mut ecma, nearest)?;
    if ecma == token {
        Ok(())
    } else {
        Err(number::inexact_integer())
    }
}

/// Parses JSON text (see [`parse_strict`]) and returns its canonical form.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `json` is not valid JSON or violates the
/// strictness rules.
pub fn canonicalize_str(json: &str) -> Result<String> {
    canonicalize_value(&parse_strict(json)?)
}

/// The SHA-256 content digest of a value under a domain tag.
///
/// Computed as a [`Transcript`] under `domain` with one field labelled
/// [`CANONICAL_FIELD_LABEL`] (`"jcs"`) holding the RFC 8785 bytes:
///
/// ```text
/// SHA-256( F("legalis-crypto/transcript/v1") || F(domain) || F("jcs") || F(jcs_bytes) )
/// where F(x) = u64be(len(x)) || x
/// ```
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a bad domain tag or a value that cannot be
/// canonicalised.
pub fn canonical_digest<T: Serialize + ?Sized>(domain: &str, value: &T) -> Result<Digest<32>> {
    canonical_digest_with(HashAlgorithm::Sha256, domain, value)?.to_digest::<32>()
}

/// [`canonical_digest`] with a chosen algorithm, returning a tagged digest.
///
/// # Errors
///
/// As for [`canonical_digest`].
pub fn canonical_digest_with<T: Serialize + ?Sized>(
    algorithm: HashAlgorithm,
    domain: &str,
    value: &T,
) -> Result<PrefixedDigest> {
    let mut t = Transcript::with_algorithm(algorithm, domain)?;
    let bytes = to_canonical_bytes(value)?;
    t.append(CANONICAL_FIELD_LABEL, &bytes);
    t.finalize()
}

fn write_value(out: &mut String, value: &Value, depth: usize) -> Result<()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                number::write_i128(out, i128::from(i))?;
            } else if let Some(u) = n.as_u64() {
                number::write_i128(out, i128::from(u))?;
            } else if is_integer_text(&n.to_string()) {
                let text = n.to_string();
                // Only reachable with serde_json's `arbitrary_precision`: an
                // integer too large for 64 bits. Accept it only if its text
                // is already the JCS form of the nearest double.
                let f = n.as_f64().ok_or_else(number::inexact_integer)?;
                let mut ecma = String::new();
                number::write_f64(&mut ecma, f)?;
                if ecma != text {
                    return Err(number::inexact_integer());
                }
                out.push_str(&ecma);
            } else if let Some(f) = n.as_f64() {
                number::write_f64(out, f)?;
            } else {
                return Err(CryptoError::malformed(
                    "canonical JSON",
                    "number is not representable as an IEEE 754 double",
                ));
            }
        }
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            let depth = enter(depth)?;
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, item, depth)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            let depth = enter(depth)?;
            let mut entries: Vec<(Vec<u16>, &String, &Value)> = map
                .iter()
                .map(|(k, v)| (k.encode_utf16().collect(), k, v))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            out.push('{');
            for (i, (_, k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(out, k);
                out.push(':');
                write_value(out, v, depth)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

/// `true` for JSON number text without a fraction or exponent.
fn is_integer_text(text: &str) -> bool {
    !text.contains(['.', 'e', 'E'])
}

fn enter(depth: usize) -> Result<usize> {
    let next = depth + 1;
    if next > MAX_DEPTH {
        return Err(CryptoError::limit(format!(
            "canonical JSON nesting deeper than {MAX_DEPTH}"
        )));
    }
    Ok(next)
}

fn write_string(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{0c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => {
                let b = c as u32;
                out.push_str("\\u00");
                out.push(char::from(HEX[(b >> 4) as usize]));
                out.push(char::from(HEX[(b & 0xf) as usize]));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests;
