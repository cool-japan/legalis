//! Exact parsing of Kubernetes resource quantities
//! (`k8s.io/apimachinery/pkg/api/resource`): a decimal number with an
//! optional decimal SI suffix (`n u m k M G T P E`), binary suffix
//! (`Ki Mi Gi Ti Pi Ei`) or exponent (`e3`, `E-2`).
//!
//! Values are converted to an integer count of a base unit scaled by a
//! power of ten (nanocores for CPU, bytes for memory), rounding up like
//! `Quantity.ScaledValue`. Overflow and malformed input are errors.

use super::error::KubeError;

fn invalid(text: &str, reason: &str) -> KubeError {
    KubeError::InvalidQuantity {
        quantity: text.chars().take(64).collect(),
        reason: reason.to_string(),
    }
}

/// `text` in units of `10^unit_exponent` (CPU: `-9` gives nanocores;
/// memory: `0` gives bytes), rounded up.
pub(crate) fn parse_scaled(text: &str, unit_exponent: i32) -> Result<u64, KubeError> {
    let (sign_ok, rest) = match text.as_bytes().first() {
        Some(b'+') => (true, &text[1..]),
        Some(b'-') => (false, &text[1..]),
        _ => (true, text),
    };
    let number_end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let (number, suffix) = rest.split_at(number_end);
    let (int_part, frac_part) = match number.split_once('.') {
        Some((i, f)) => (i, f),
        None => (number, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return Err(invalid(text, "no digits"));
    }
    if frac_part.contains('.') {
        return Err(invalid(text, "two decimal points"));
    }
    let (mut decimal_exponent, binary_shift): (i32, u32) = match suffix {
        "" => (0, 0),
        "n" => (-9, 0),
        "u" => (-6, 0),
        "m" => (-3, 0),
        "k" => (3, 0),
        "M" => (6, 0),
        "G" => (9, 0),
        "T" => (12, 0),
        "P" => (15, 0),
        "E" => (18, 0),
        "Ki" => (0, 10),
        "Mi" => (0, 20),
        "Gi" => (0, 30),
        "Ti" => (0, 40),
        "Pi" => (0, 50),
        "Ei" => (0, 60),
        other => match other.strip_prefix(['e', 'E']) {
            Some(exponent) if !exponent.is_empty() => {
                let value: i32 = exponent
                    .parse()
                    .map_err(|_| invalid(text, "bad exponent"))?;
                if !(-100..=100).contains(&value) {
                    return Err(invalid(text, "exponent out of range"));
                }
                (value, 0)
            }
            _ => return Err(invalid(text, "unknown suffix")),
        },
    };
    // mantissa = int_part frac_part, as an integer, times 10^-len(frac).
    let digits = format!("{int_part}{frac_part}");
    let digits = digits.trim_start_matches('0');
    if digits.len() > 38 {
        return Err(invalid(text, "too many digits"));
    }
    let mantissa: u128 = if digits.is_empty() {
        0
    } else {
        digits.parse().map_err(|_| invalid(text, "not a number"))?
    };
    if mantissa != 0 && !sign_ok {
        return Err(invalid(text, "negative quantity"));
    }
    let frac_len = i32::try_from(frac_part.len()).map_err(|_| invalid(text, "too long"))?;
    decimal_exponent = decimal_exponent - frac_len - unit_exponent;
    let overflow = || invalid(text, "too large");
    let shifted = mantissa
        .checked_mul(1u128 << binary_shift)
        .ok_or_else(overflow)?;
    let scaled = if decimal_exponent >= 0 {
        let factor = 10u128
            .checked_pow(decimal_exponent.unsigned_abs())
            .ok_or_else(overflow)?;
        shifted.checked_mul(factor).ok_or_else(overflow)?
    } else {
        match 10u128.checked_pow(decimal_exponent.unsigned_abs()) {
            Some(divisor) => shifted.div_ceil(divisor),
            // 10^39 and beyond exceed every u128 mantissa: any non-zero
            // value rounds up to one unit.
            None => u128::from(shifted != 0),
        }
    };
    u64::try_from(scaled).map_err(|_| overflow())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_and_memory_quantities() {
        let cpu = |s| parse_scaled(s, -9);
        let mem = |s| parse_scaled(s, 0);
        assert_eq!(cpu("250m").ok(), Some(250_000_000));
        assert_eq!(cpu("123456n").ok(), Some(123_456));
        assert_eq!(cpu("2").ok(), Some(2_000_000_000));
        assert_eq!(cpu("1.5").ok(), Some(1_500_000_000));
        assert_eq!(cpu("100u").ok(), Some(100_000));
        assert_eq!(cpu("0").ok(), Some(0));
        assert_eq!(mem("4Gi").ok(), Some(4 << 30));
        assert_eq!(mem("1G").ok(), Some(1_000_000_000));
        assert_eq!(mem("1e3").ok(), Some(1000));
        assert_eq!(mem("1.5Ki").ok(), Some(1536));
        // Rounded up, like Quantity.ScaledValue.
        assert_eq!(mem("1m").ok(), Some(1));
        assert_eq!(mem("128974848").ok(), Some(128_974_848));
        for bad in ["", "m", "12parsecs", "1..2", "-1", "1e", "1Zi", "1e999"] {
            assert!(parse_scaled(bad, 0).is_err(), "{bad}");
        }
        assert!(mem("16Ei").is_err(), "overflow");
        assert!(mem("99999999999999999999").is_err(), "overflow");
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    use proptest::prelude::*;

    const SAMPLES: [&str; 8] = [
        "250m", "1.5Gi", "123456n", "1e3", "+0.5k", "4Ei", "100u", "-0",
    ];

    fn parse(data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        for unit in [-9, 0] {
            let _ = parse_scaled(&text, unit);
        }
    }

    /// Every truncation, bit flip and digit-run edit of valid quantities
    /// (exponents, fractions and digit counts at their limits) returns.
    #[test]
    fn every_mutation_of_valid_quantities_returns() {
        for sample in SAMPLES {
            let bytes = sample.as_bytes();
            for cut in crate::fuzz_support::every_truncation(bytes) {
                parse(cut);
            }
            for flipped in crate::fuzz_support::every_bit_flip(bytes) {
                parse(&flipped);
            }
            for edited in crate::fuzz_support::every_field_edit(bytes, true) {
                parse(&edited);
            }
        }
        parse(format!("0.{}1", "0".repeat(100_000)).as_bytes());
        parse(format!("{}e-100", "9".repeat(38)).as_bytes());
    }

    proptest! {

        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..512)) {
            parse(&data);
        }
        #[test]
        fn structurally_mutated_quantities_never_panic(
            data in crate::fuzz_support::one_mutated_text(
                SAMPLES.iter().map(|s| s.as_bytes().to_vec()).collect()
            ),
        ) {
            parse(&data);
        }
    }
}
