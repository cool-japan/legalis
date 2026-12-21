//! ECMAScript `Number::toString` for finite doubles (ECMA-262 §7.1.12.1,
//! with the "Note 2" round-half-even rule), as RFC 8785 §3.2.2.3 requires.

use crate::error::{CryptoError, Result};

/// Every integer up to this magnitude (2^53) is exactly an IEEE 754 double
/// and is always accepted.
///
/// A larger integer is accepted only when its decimal text is already the
/// RFC 8785 serialisation of the nearest double (for example
/// `1534507684522213000`, which is how JCS writes the double
/// `1.534507684522213e18`); otherwise canonicalisation would change its
/// value (`9007199254740993` would become `9007199254740992`), so it is
/// rejected and must be carried as a JSON string (RFC 8785 §3.2.2.3). This
/// keeps two rules at once: no input is silently altered, and canonical
/// output is always valid input.
pub const MAX_SAFE_INTEGER: u64 = 1 << 53;

/// The RFC 8785 text of an integer if canonicalisation preserves its value.
pub(crate) fn integer_text_if_exact(value: i128) -> Option<String> {
    let text = value.to_string();
    if value.unsigned_abs() <= u128::from(MAX_SAFE_INTEGER) {
        return Some(text);
    }
    let mut ecma = String::new();
    // `as` rounds to the nearest double; i128 magnitudes are finite.
    write_f64(&mut ecma, value as f64).ok()?;
    (ecma == text).then_some(text)
}

/// The error for an integer that canonicalisation would alter.
pub(crate) fn inexact_integer() -> CryptoError {
    CryptoError::malformed(
        "canonical JSON",
        "integer is not exactly representable as an IEEE 754 double; encode it as a string (RFC 8785 §3.2.2.3)",
    )
}

/// Writes the ECMAScript serialisation of `value` to `out`.
pub(crate) fn write_f64(out: &mut String, value: f64) -> Result<()> {
    if !value.is_finite() {
        return Err(CryptoError::malformed(
            "canonical JSON",
            "NaN and Infinity are not representable in JSON (RFC 8785 §3.2.2.3)",
        ));
    }
    if value == 0.0 {
        // Covers -0.0 as well.
        out.push('0');
        return Ok(());
    }
    // ryu-js implements ECMA-262 Number::toString: the shortest digit string
    // that round-trips, the closest such string, and between two equally
    // close strings the even one ("Note 2"), laid out with ECMAScript's
    // decimal / exponent thresholds. (Rust's own `{:e}` breaks such ties
    // upwards and so disagrees on values like 1424953923781206.25.)
    let mut buffer = ryu_js::Buffer::new();
    out.push_str(buffer.format_finite(value));
    Ok(())
}

/// Writes an integer, checking that it is exactly representable as a double.
pub(crate) fn write_i128(out: &mut String, value: i128) -> Result<()> {
    let text = integer_text_if_exact(value).ok_or_else(inexact_integer)?;
    out.push_str(&text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(v: f64) -> String {
        let mut s = String::new();
        write_f64(&mut s, v).unwrap();
        s
    }

    /// RFC 8785 Appendix B, every row.
    #[test]
    fn rfc8785_appendix_b() {
        let table: &[(u64, Option<&str>)] = &[
            (0x0000000000000000, Some("0")),
            (0x8000000000000000, Some("0")),
            (0x0000000000000001, Some("5e-324")),
            (0x8000000000000001, Some("-5e-324")),
            (0x7fefffffffffffff, Some("1.7976931348623157e+308")),
            (0xffefffffffffffff, Some("-1.7976931348623157e+308")),
            (0x4340000000000000, Some("9007199254740992")),
            (0xc340000000000000, Some("-9007199254740992")),
            (0x4430000000000000, Some("295147905179352830000")),
            (0x7fffffffffffffff, None),
            (0x7ff0000000000000, None),
            (0x44b52d02c7e14af5, Some("9.999999999999997e+22")),
            (0x44b52d02c7e14af6, Some("1e+23")),
            (0x44b52d02c7e14af7, Some("1.0000000000000001e+23")),
            (0x444b1ae4d6e2ef4e, Some("999999999999999700000")),
            (0x444b1ae4d6e2ef4f, Some("999999999999999900000")),
            (0x444b1ae4d6e2ef50, Some("1e+21")),
            (0x3eb0c6f7a0b5ed8c, Some("9.999999999999997e-7")),
            (0x3eb0c6f7a0b5ed8d, Some("0.000001")),
            (0x41b3de4355555553, Some("333333333.3333332")),
            (0x41b3de4355555554, Some("333333333.33333325")),
            (0x41b3de4355555555, Some("333333333.3333333")),
            (0x41b3de4355555556, Some("333333333.3333334")),
            (0x41b3de4355555557, Some("333333333.33333343")),
            (0xbecbf647612f3696, Some("-0.0000033333333333333333")),
            (0x43143ff3c1cb0959, Some("1424953923781206.2")),
        ];
        for (bits, expected) in table {
            let v = f64::from_bits(*bits);
            let mut s = String::new();
            match expected {
                Some(e) => {
                    write_f64(&mut s, v).unwrap();
                    assert_eq!(s, *e, "bits {bits:016x}");
                }
                None => assert!(write_f64(&mut s, v).unwrap_err().is_malformed()),
            }
        }
        let mut s = String::new();
        assert!(write_f64(&mut s, f64::NEG_INFINITY).is_err());
    }

    #[test]
    fn format_boundaries() {
        assert_eq!(fmt(1e21), "1e+21");
        assert_eq!(fmt(1e20), "100000000000000000000");
        assert_eq!(fmt(123e18), "123000000000000000000");
        assert_eq!(fmt(1.5e21), "1.5e+21");
        assert_eq!(fmt(1e-6), "0.000001");
        assert_eq!(fmt(1e-7), "1e-7");
        assert_eq!(fmt(1.25e-7), "1.25e-7");
        assert_eq!(fmt(0.5), "0.5");
        assert_eq!(fmt(4.5), "4.5");
        assert_eq!(fmt(2e-3), "0.002");
        assert_eq!(fmt(1e30), "1e+30");
        assert_eq!(fmt(-1.0), "-1");
        assert_eq!(fmt(f64::MIN_POSITIVE), "2.2250738585072014e-308");
    }

    #[test]
    fn integers_are_range_checked() {
        let mut s = String::new();
        write_i128(&mut s, 9_007_199_254_740_992).unwrap();
        assert_eq!(s, "9007199254740992");
        assert!(write_i128(&mut s, 9_007_199_254_740_993).is_err());
        assert!(write_i128(&mut s, -9_007_199_254_740_993).is_err());
        assert!(write_i128(&mut s, 1 << 60).is_err()); // JCS would write ...847000
        assert!(write_i128(&mut s, i128::from(u64::MAX)).is_err());
        let mut s = String::new();
        write_i128(&mut s, 1_534_507_684_522_213_000).unwrap();
        assert_eq!(s, "1534507684522213000");
        let mut s = String::new();
        write_i128(&mut s, 100_000_000_000_000_000_000).unwrap();
        assert_eq!(s, "100000000000000000000");
        let mut s = String::new();
        write_i128(&mut s, -42).unwrap();
        assert_eq!(s, "-42");
    }
}
