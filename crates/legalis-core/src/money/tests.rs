//! Expected values were computed independently with Python's `decimal`
//! (`Decimal.quantize` with `ROUND_HALF_UP` / `ROUND_HALF_EVEN` /
//! `ROUND_DOWN`, precision 60) and `fractions.Fraction`.

use proptest::prelude::*;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn dec(text: &str) -> Result<Decimal, MoneyError> {
    text.parse()
}

#[test]
fn f64_money_drifts_but_decimal_does_not() -> TestResult {
    // The pretence this module replaces: f64 comparison of amounts.
    assert_ne!(0.1_f64 + 0.2_f64, 0.3_f64);
    assert_eq!(dec("0.1")?.checked_add(dec("0.2")?)?, dec("0.3")?);
    assert_eq!(Decimal::from_f64_shortest(0.1)?, dec("0.1")?);
    assert_eq!(
        Decimal::from_f64_shortest(1_100_000.0 * 1.1)?.round(0, RoundingMode::HalfUp)?,
        dec("1210000")?
    );
    assert!(matches!(
        Decimal::from_f64_shortest(f64::NAN),
        Err(MoneyError::NotFinite(_))
    ));
    Ok(())
}

#[test]
fn euro_conversion_regulation_1103_97() -> TestResult {
    let rate = dec("1.95583")?;
    assert_eq!(
        dec("100")?
            .div_rounded(rate, 2, RoundingMode::EURO_CONVERSION)?
            .to_string(),
        "51.13"
    );
    assert_eq!(
        dec("1234.5678")?
            .div_rounded(rate, 2, RoundingMode::EURO_CONVERSION)?
            .to_string(),
        "631.22"
    );
    Ok(())
}

#[test]
fn rounding_modes() -> TestResult {
    let cases = [
        ("2.5", RoundingMode::HalfEven, "2"),
        ("3.5", RoundingMode::HalfEven, "4"),
        ("-2.5", RoundingMode::HalfUp, "-3"),
        ("-2.5", RoundingMode::HalfDown, "-2"),
        ("2.4", RoundingMode::Up, "3"),
        ("-2.4", RoundingMode::Up, "-3"),
        ("-2.4", RoundingMode::Down, "-2"),
        ("-2.4", RoundingMode::Floor, "-3"),
        ("-2.4", RoundingMode::Ceiling, "-2"),
        ("2.6", RoundingMode::HalfDown, "3"),
    ];
    for (input, mode, expected) in cases {
        assert_eq!(
            dec(input)?.round(0, mode)?.to_string(),
            expected,
            "{input} {mode:?}"
        );
    }
    assert_eq!(
        dec("1000")?
            .div_rounded(dec("3")?, 2, RoundingMode::HalfUp)?
            .to_string(),
        "333.33"
    );
    assert_eq!(
        dec("1.5")?.round(3, RoundingMode::Down)?.to_string(),
        "1.500"
    );
    Ok(())
}

#[test]
fn japanese_truncation_rules() -> TestResult {
    // 国税通則法 art. 118(1): tax base truncated to 1,000 yen.
    assert_eq!(
        dec("987654")?.round_to_increment(dec("1000")?, RoundingMode::JP_NATIONAL_CLAIMS)?,
        dec("987000")?
    );
    // 10% of 19,800 yen is exactly 1,980; 8% of 1,234 yen is 98.72 -> 98.
    assert_eq!(
        dec("19800")?.mul_rounded(dec("0.1")?, 0, RoundingMode::Down)?,
        dec("1980")?
    );
    assert_eq!(dec("1234")?.checked_mul(dec("1.08")?)?, dec("1332.72")?);
    assert_eq!(
        Money::new(dec("1234")?.checked_mul(dec("0.08")?)?, Currency::JPY)
            .round_to_minor_unit(RoundingMode::JP_NATIONAL_CLAIMS)?
            .amount(),
        dec("98")?
    );
    // Cash payment: 50 sen or more counts as one yen.
    let cash = Money::new(dec("100.50")?, Currency::JPY)
        .round_to_minor_unit(RoundingMode::JP_CASH_PAYMENT)?;
    assert_eq!(cash.amount(), dec("101")?);
    Ok(())
}

#[test]
fn statutory_shares_of_an_estate() -> TestResult {
    // Civil Code art. 900: spouse with children 1/2, children share 1/2;
    // spouse with parents 2/3; spouse with siblings 3/4.
    let spouse = Ratio::new(1, 2)?;
    let child = Ratio::new(1, 2)?.checked_div(Ratio::from_int(3))?;
    assert_eq!(Ratio::sum(&[spouse, child, child, child])?, Ratio::ONE);
    assert_eq!(
        Ratio::sum(&[Ratio::new(2, 3)?, Ratio::new(1, 6)?, Ratio::new(1, 6)?])?,
        Ratio::ONE
    );
    assert_eq!(
        Ratio::new(3, 4)?.checked_add(Ratio::new(1, 4)?)?,
        Ratio::ONE
    );
    // 10,000,001 yen: the three leftover yen go to the children, whose
    // remainders (5/6) are larger than the spouse's (1/2).
    let estate = Money::new(dec("10000001")?, Currency::JPY);
    let parts = estate.allocate_by_shares(&[spouse, child, child, child])?;
    let amounts: Vec<String> = parts.iter().map(|p| p.amount().to_string()).collect();
    assert_eq!(amounts, ["5000000", "1666667", "1666667", "1666667"]);
    assert_eq!(
        child.of(dec("10000001")?, 0, RoundingMode::Down)?,
        dec("1666666")?
    );
    Ok(())
}

#[test]
fn allocation_and_currencies() -> TestResult {
    let hundred = Money::new(dec("100.00")?, Currency::EUR);
    let parts = hundred.allocate(&[1, 1, 1])?;
    let amounts: Vec<String> = parts.iter().map(|p| p.amount().to_string()).collect();
    assert_eq!(amounts, ["33.34", "33.33", "33.33"]);
    assert!(matches!(
        Money::new(dec("1.005")?, Currency::EUR).allocate(&[1]),
        Err(MoneyError::NotInMinorUnits { .. })
    ));
    assert!(matches!(
        hundred.allocate(&[0, 0]),
        Err(MoneyError::InvalidWeights(_))
    ));
    assert!(matches!(
        hundred.checked_add(Money::new(dec("1")?, Currency::USD)),
        Err(MoneyError::CurrencyMismatch { .. })
    ));
    assert_eq!(
        Money::new(dec("-1.00")?, Currency::EUR)
            .allocate(&[1, 1, 1])?
            .iter()
            .map(|m| m.minor_units())
            .collect::<Result<Vec<_>, _>>()?,
        [-34, -33, -33]
    );
    assert!(Currency::new("eur", 2).is_err());
    assert!(Currency::new("EURO", 2).is_err());
    assert_eq!(Currency::new("BHD", 3)?, Currency::BHD);
    assert_eq!(
        Money::from_minor_units(12345, Currency::KWD)?.to_string(),
        "12.345 KWD"
    );
    Ok(())
}

#[test]
fn parsing_and_display() -> TestResult {
    for text in ["0", "-0.05", "123.4500", "+7", ".5", "1."] {
        let value = dec(text)?;
        assert_eq!(dec(&value.to_string())?, value);
    }
    assert_eq!(dec("-0.05")?.to_string(), "-0.05");
    assert_eq!(dec(".5")?.to_string(), "0.5");
    for bad in ["", "-", ".", "1e5", "1,000", "1.2.3", "--1", " 1"] {
        assert!(dec(bad).is_err(), "{bad:?}");
    }
    assert!(matches!(
        dec("1.0000000000000000000000000000001"),
        Err(MoneyError::ScaleTooLarge(31))
    ));
    assert!(matches!(
        dec("1000000000000000000000000000000000000000"),
        Err(MoneyError::Overflow(_))
    ));
    assert_eq!(dec("1.50")?, dec("1.5")?);
    assert!(dec("1.49")? < dec("1.5")?);
    assert_eq!("2/4".parse::<Ratio>()?, Ratio::new(1, 2)?);
    assert_eq!(Ratio::new(3, -6)?.to_string(), "-1/2");
    assert!(Ratio::new(1, 0).is_err());
    Ok(())
}

#[cfg(feature = "serde")]
#[test]
fn serde_uses_exact_strings() -> TestResult {
    let money = Money::new(dec("12.30")?, Currency::EUR);
    let json = serde_json::to_string(&money)?;
    assert_eq!(
        json,
        r#"{"amount":"12.30","currency":{"code":"EUR","minor_unit":2}}"#
    );
    assert_eq!(serde_json::from_str::<Money>(&json)?, money);
    assert!(
        serde_json::from_str::<Money>(r#"{"amount":"x","currency":{"code":"EUR","minor_unit":2}}"#)
            .is_err()
    );
    assert_eq!(serde_json::to_string(&Ratio::new(1, 3)?)?, "\"1/3\"");
    Ok(())
}

fn decimal_strategy() -> impl Strategy<Value = Decimal> {
    (-1_000_000_000_000i64..1_000_000_000_000, 0u32..6)
        .prop_map(|(units, scale)| Decimal::new(i128::from(units), scale).unwrap_or(Decimal::ZERO))
}

proptest! {
    #[test]
    fn add_then_subtract_is_identity(a in decimal_strategy(), b in decimal_strategy()) {
        let sum = a.checked_add(b);
        prop_assert!(sum.is_ok());
        prop_assert_eq!(sum.and_then(|s| s.checked_sub(b)).ok(), Some(a));
    }

    #[test]
    fn display_parse_round_trip(a in decimal_strategy()) {
        prop_assert_eq!(a.to_string().parse::<Decimal>().ok(), Some(a));
    }

    #[test]
    fn rounding_error_is_bounded(a in decimal_strategy(), scale in 0u32..4) {
        let exact = Ratio::from_decimal(a).unwrap_or(Ratio::ZERO);
        let unit = Ratio::new(1, 10i128.pow(scale)).unwrap_or(Ratio::ONE);
        let half = unit.checked_div(Ratio::from_int(2)).unwrap_or(unit);
        for mode in [RoundingMode::HalfUp, RoundingMode::HalfEven, RoundingMode::HalfDown] {
            let rounded = a.round(scale, mode).and_then(Ratio::from_decimal);
            prop_assert!(rounded.is_ok());
            let diff = rounded.and_then(|r| r.checked_sub(exact)).unwrap_or(Ratio::ONE);
            let magnitude = if diff < Ratio::ZERO { Ratio::ZERO.checked_sub(diff).unwrap_or(diff) } else { diff };
            prop_assert!(magnitude <= half);
        }
        let down = a.round(scale, RoundingMode::Down).unwrap_or(a);
        prop_assert!(down.abs() <= a.abs());
        let floor = a.round(scale, RoundingMode::Floor).unwrap_or(a);
        let ceiling = a.round(scale, RoundingMode::Ceiling).unwrap_or(a);
        prop_assert!(floor <= a && a <= ceiling);
    }

    #[test]
    fn allocation_sums_exactly(total in -10_000_000i64..10_000_000, weights in proptest::collection::vec(0u64..1000, 1..8)) {
        prop_assume!(weights.iter().any(|w| *w > 0));
        let money = Money::from_minor_units(i128::from(total), Currency::EUR);
        prop_assert!(money.is_ok());
        let Ok(money) = money else { return Ok(()); };
        let parts = money.allocate(&weights);
        prop_assert!(parts.is_ok());
        let parts = parts.unwrap_or_default();
        let sum: i128 = parts.iter().map(|p| p.minor_units().unwrap_or(0)).sum();
        prop_assert_eq!(sum, i128::from(total));
        let weight_sum: i128 = weights.iter().map(|w| i128::from(*w)).sum();
        for (part, weight) in parts.iter().zip(&weights) {
            let exact_times_sum = i128::from(total) * i128::from(*weight);
            let got_times_sum = part.minor_units().unwrap_or(0) * weight_sum;
            prop_assert!((got_times_sum - exact_times_sum).abs() < weight_sum);
        }
    }

    #[test]
    fn ratio_order_matches_cross_multiplication(a in -1000i128..1000, b in 1i128..1000, c in -1000i128..1000, d in 1i128..1000) {
        let left = Ratio::new(a, b).unwrap_or(Ratio::ZERO);
        let right = Ratio::new(c, d).unwrap_or(Ratio::ZERO);
        prop_assert_eq!(left.cmp(&right), (a * d).cmp(&(c * b)));
    }

    #[test]
    fn parsing_mutated_numbers_never_panics(base in decimal_strategy(), position in 0usize..24, byte in any::<u8>()) {
        let mut text = base.to_string().into_bytes();
        let index = position.min(text.len());
        text.insert(index, byte);
        let mutated = String::from_utf8_lossy(&text).into_owned();
        let _ = mutated.parse::<Decimal>();
        let _ = mutated.parse::<Ratio>();
    }
}

#[test]
fn i128_min_units_are_rejected_everywhere() {
    // Review finding: Decimal::new accepted i128::MIN units and abs()
    // saturated, so round_to_increment returned -i128::MAX instead of an
    // error.
    assert!(matches!(
        Decimal::new(i128::MIN, 0),
        Err(MoneyError::Overflow(_))
    ));
    let max = Decimal::new(i128::MAX, 0).unwrap();
    let neg_max = Decimal::new(-i128::MAX, 0).unwrap();
    assert_eq!(neg_max.abs(), max);
    assert_eq!(neg_max.checked_neg(), Ok(max));
    // -i128::MAX - 1 would be i128::MIN.
    assert!(matches!(
        neg_max.checked_sub(Decimal::ONE),
        Err(MoneyError::Overflow(_))
    ));
    assert!(matches!(
        neg_max.checked_add(Decimal::new(-1, 0).unwrap()),
        Err(MoneyError::Overflow(_))
    ));
    assert!(matches!(
        neg_max.round(0, RoundingMode::Down),
        Ok(v) if v == neg_max
    ));
    // Rounding to an increment of the largest magnitude stays exact.
    assert_eq!(
        neg_max.round_to_increment(neg_max, RoundingMode::Down),
        Ok(neg_max)
    );
    assert!(matches!(
        "-170141183460469231731687303715884105728".parse::<Decimal>(),
        Err(MoneyError::Overflow(_))
    ));
}
