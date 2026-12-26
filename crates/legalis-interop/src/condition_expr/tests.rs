use super::*;
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn read(source: &str) -> Result<Condition, Box<dyn std::error::Error>> {
    let parsed = parse(source)?;
    assert_eq!(parsed.not_understood, Vec::<String>::new(), "{source}");
    parsed.condition.ok_or_else(|| "always true".into())
}

fn and(a: Condition, b: Condition) -> Condition {
    Condition::And(Box::new(a), Box::new(b))
}

fn or(a: Condition, b: Condition) -> Condition {
    Condition::Or(Box::new(a), Box::new(b))
}

fn not(a: Condition) -> Condition {
    Condition::Not(Box::new(a))
}

fn flag(key: &str) -> Condition {
    Condition::attribute_equals(key, "true")
}

#[test]
fn precedence_is_not_and_or() -> TestResult {
    let (a, b, c) = (flag("a"), flag("b"), flag("c"));
    assert_eq!(
        read("a OR b AND NOT c")?,
        or(a.clone(), and(b.clone(), not(c.clone())))
    );
    assert_eq!(
        read("not a and b or c")?,
        or(and(not(a.clone()), b.clone()), c.clone())
    );
    assert_eq!(
        read("(a || b) && !c")?,
        and(or(a.clone(), b.clone()), not(c.clone()))
    );
    assert_eq!(read("a AND b AND c")?, and(a.clone(), and(b.clone(), c)));
    // Two groups: the outer parentheses do not belong together.
    assert_eq!(read("(a) OR (b)")?, or(a, b));
    Ok(())
}

#[test]
fn atoms_are_read_as_what_they_are() -> TestResult {
    use ComparisonOp as Op;
    let threshold = |key: &str, operator, value| Condition::Threshold {
        attributes: vec![(key.to_string(), 1.0)],
        operator,
        value,
    };
    for (source, expected) in [
        ("age >= 18", Condition::age(Op::GreaterOrEqual, 18)),
        ("input.age ≥ 18", Condition::age(Op::GreaterOrEqual, 18)),
        ("age IS 18", Condition::age(Op::Equal, 18)),
        ("age IS NOT 18", Condition::age(Op::NotEqual, 18)),
        ("income<50,000", Condition::income(Op::LessThan, 50_000)),
        ("wage > 7.25", threshold("wage", Op::GreaterThan, 7.25)),
        ("debt <= -5", threshold("debt", Op::LessOrEqual, -5.0)),
        (
            "role IS managing director",
            Condition::attribute_equals("role", "managing director"),
        ),
        (
            "role = \"IS NOT\"",
            Condition::attribute_equals("role", "IS NOT"),
        ),
        ("role != x", not(Condition::attribute_equals("role", "x"))),
        ("age IS \"18\"", Condition::attribute_equals("age", "18")),
        ("licence EXISTS", Condition::has_attribute("licence")),
        (
            "ownership >= 25%",
            Condition::Percentage {
                operator: Op::GreaterOrEqual,
                value: 25,
                context: "ownership".into(),
            },
        ),
        (
            "duration >= 5 years",
            Condition::Duration {
                operator: Op::GreaterOrEqual,
                value: 5,
                unit: DurationUnit::Years,
            },
        ),
        (
            "status NOT IN {active, \"on hold\"}",
            Condition::SetMembership {
                attribute: "status".into(),
                values: vec!["active".into(), "on hold".into()],
                negated: true,
            },
        ),
        (
            "status in {a,b}",
            Condition::SetMembership {
                attribute: "status".into(),
                values: vec!["a".into(), "b".into()],
                negated: false,
            },
        ),
    ] {
        assert_eq!(read(source)?, expected, "{source}");
    }
    Ok(())
}

#[test]
fn what_is_not_understood_is_kept_and_named() -> TestResult {
    for source in [
        "the applicant looks trustworthy",
        "price > cheap",
        "f(x) > 3",
        "a IN {b",
        "1 < x < 5",
        // One digit more than an f64 holds.
        "debt > 12345678901234567891",
        "income > 1,00",
        "`a sentence`",
    ] {
        let parsed = parse(&format!("a AND {source}"))?;
        assert_eq!(parsed.not_understood.len(), 1, "{source}");
        let text = source.trim_matches('`');
        assert_eq!(
            parsed.condition,
            Some(and(flag("a"), Condition::custom(text))),
            "{source}"
        );
    }
    Ok(())
}

#[test]
fn constants_are_folded() -> TestResult {
    for always in ["TRUE", "a OR TRUE", "NOT FALSE", "TRUE AND (TRUE)"] {
        assert!(parse(always)?.condition.is_none(), "{always}");
    }
    assert_eq!(read("a AND TRUE")?, flag("a"));
    assert_eq!(read("FALSE OR a")?, flag("a"));
    let never = parse("a AND FALSE")?;
    assert_eq!(never.condition, Some(Condition::custom("FALSE")));
    assert_eq!(never.not_understood, ["FALSE"]);
    Ok(())
}

#[test]
fn text_that_is_no_expression_is_an_error() {
    for source in [
        "",
        "a AND",
        "OR b",
        "NOT",
        "(a",
        "a)",
        "()",
        "a AND \"b",
        "a AND f(b",
        "(a) b",
    ] {
        assert!(parse(source).is_err(), "{source}");
    }
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z_]{1,8}",
        "[a-zA-Z年齢ßİ0-9 \"`\\\\\n(){}<>=!&|,.%#@/-]{0,12}",
        Just("NOT".to_string()),
        Just("age".to_string()),
        Just("5%".to_string()),
        Just("true".to_string()),
    ]
}

fn operator() -> impl Strategy<Value = ComparisonOp> {
    prop_oneof![
        Just(ComparisonOp::Equal),
        Just(ComparisonOp::NotEqual),
        Just(ComparisonOp::GreaterThan),
        Just(ComparisonOp::GreaterOrEqual),
        Just(ComparisonOp::LessThan),
        Just(ComparisonOp::LessOrEqual),
    ]
}

fn condition() -> impl Strategy<Value = Condition> {
    let leaf = prop_oneof![
        (operator(), any::<u32>()).prop_map(|(o, v)| Condition::age(o, v)),
        (operator(), any::<u64>()).prop_map(|(o, v)| Condition::income(o, v)),
        (operator(), any::<u32>())
            .prop_map(|(operator, months)| Condition::ResidencyDuration { operator, months }),
        (operator(), any::<u32>(), text()).prop_map(|(operator, value, context)| {
            Condition::Percentage {
                operator,
                value,
                context,
            }
        }),
        (text(), text()).prop_map(|(k, v)| Condition::attribute_equals(k, v)),
        text().prop_map(Condition::has_attribute),
        text().prop_map(Condition::custom),
        (operator(), any::<f64>(), text()).prop_map(|(operator, value, key)| {
            Condition::Threshold {
                attributes: vec![(key, 1.0)],
                operator,
                value,
            }
        }),
        (
            text(),
            proptest::collection::vec(text(), 0..4),
            any::<bool>()
        )
            .prop_map(|(attribute, values, negated)| Condition::SetMembership {
                attribute,
                values,
                negated
            }),
    ];
    leaf.prop_recursive(5, 24, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| and(a, b)),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| or(a, b)),
            inner.prop_map(not),
        ]
    })
}

/// `condition` as [`parse`] gives it back: what was written as text only is
/// that text.
fn as_read(condition: &Condition, as_text: &mut std::vec::IntoIter<String>) -> Condition {
    let mut own = Written {
        text: String::new(),
        as_text: Vec::new(),
    };
    match condition {
        Condition::And(a, b) => {
            let a = as_read(a, as_text);
            and(a, as_read(b, as_text))
        }
        Condition::Or(a, b) => {
            let a = as_read(a, as_text);
            or(a, as_read(b, as_text))
        }
        Condition::Not(a) => not(as_read(a, as_text)),
        atom => {
            write_atom(atom, &mut own);
            if own.as_text.is_empty() {
                atom.clone()
            } else {
                as_text
                    .next()
                    .map_or_else(|| atom.clone(), Condition::custom)
            }
        }
    }
}

proptest! {
    #[test]
    fn what_is_written_is_read_back(condition in condition()) {
        let written = write(&condition).expect("not deep");
        let expected = as_read(&condition, &mut written.as_text.clone().into_iter());
        let parsed = parse(&written.text).expect("own output");
        // `NOT (x IS y)` and `x IS NOT y` are the same condition.
        prop_assert_eq!(parsed.condition, Some(expected), "{}", written.text);
    }

    #[test]
    fn no_text_makes_the_parser_panic(
        source in "(AND|OR|NOT|IS|IN|EXISTS|age|[(){}<>=!,\"`\\\\ %.年ßŉİ|&-]|[a-z0-9]{1,3}| ){0,40}",
    ) {
        if let Ok(parsed) = parse(&source)
            && let Some(condition) = parsed.condition
        {
            prop_assert!(condition.check_nesting().is_ok());
        }
    }
}
