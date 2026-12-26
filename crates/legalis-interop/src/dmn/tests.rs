use super::*;
use crate::LegalConverter;
use legalis_core::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, RegionType, StatuteException,
    TemporalValidity,
};
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn statute(id: &str) -> Statute {
    Statute::new(id, "Rule", Effect::new(EffectType::Grant, "aid"))
}

fn round_trip(statutes: &[Statute]) -> InteropResult<(Vec<Statute>, ConversionReport)> {
    let (output, exported) = DmnExporter::new().export(statutes)?;
    let (back, _) = DmnImporter::new().import(&output)?;
    Ok((back, exported))
}

fn threshold(attributes: &[(&str, f64)], operator: ComparisonOp, value: f64) -> Condition {
    Condition::Threshold {
        attributes: attributes
            .iter()
            .map(|(k, f)| (k.to_string(), *f))
            .collect(),
        operator,
        value,
    }
}

fn day(text: &str) -> Option<chrono::NaiveDate> {
    text.parse().ok()
}

#[test]
fn test_dmn_import_export() {
    let importer = DmnImporter::new();
    let exporter = DmnExporter::new();

    let dmn = r#"<definitions><decision id="test" name="Test"/></definitions>"#;
    let (statutes, report) = importer.import(dmn).unwrap();
    assert_eq!(statutes.len(), 1);
    // It is not known what this decides.
    assert!(!report.is_lossless() && statutes[0].preconditions.len() == 1);

    let (output, _) = exporter.export(&statutes).unwrap();
    assert!(output.contains("decision"));
}

/// Every condition that FEEL can say comes back as it was.
#[test]
fn conditions_come_back() -> TestResult {
    use ComparisonOp::*;
    let set = |values: &[&str], negated| Condition::SetMembership {
        attribute: "country".into(),
        values: values.iter().map(|v| v.to_string()).collect(),
        negated,
    };
    let duration = |value, unit| Condition::Duration {
        operator: LessThan,
        value,
        unit,
    };
    let pattern = |negated| Condition::Pattern {
        attribute: "code".into(),
        pattern: "^[A-Z]{2}\\d+$".into(),
        negated,
    };
    let atoms = [
        Condition::age(GreaterOrEqual, 18),
        Condition::age(NotEqual, 18),
        Condition::income(LessThan, 50_000),
        Condition::ResidencyDuration {
            operator: GreaterThan,
            months: 6,
        },
        duration(5, DurationUnit::Years),
        duration(18, DurationUnit::Months),
        duration(10, DurationUnit::Days),
        Condition::Percentage {
            operator: GreaterOrEqual,
            value: 25,
            context: "voting shares".into(),
        },
        Condition::attribute_equals("season", "Fall \"x\" \\ <&>\n\té"),
        Condition::attribute_equals("season", "18"),
        Condition::attribute_equals("season", "true"),
        Condition::attribute_equals("season", "false"),
        Condition::attribute_equals("season", ""),
        Condition::attribute_equals("eu-member state", "x"),
        Condition::attribute_equals("applicant.role", "x"),
        Condition::has_attribute("permit"),
        set(&["FR", "DE"], false),
        set(&["FR", "a, b"], true),
        set(&["FR"], false),
        set(&["FR"], true),
        pattern(false),
        pattern(true),
        Condition::DateRange {
            start: day("2026-01-01"),
            end: day("2026-12-31"),
        },
        Condition::DateRange {
            start: day("2026-01-01"),
            end: None,
        },
        Condition::DateRange {
            start: None,
            end: day("2026-12-31"),
        },
        threshold(&[("ratio", 1.0)], GreaterThan, 0.25),
        threshold(&[("ratio", 1.0)], Equal, -3.0),
        threshold(
            &[("debt", 0.3), ("assets", -0.5), ("x", 1.0)],
            LessOrEqual,
            10.0,
        ),
        Condition::custom("the applicant is \"in need\" and not\nabroad"),
        Condition::custom(""),
        // Names that are no names in FEEL.
        Condition::attribute_equals("2nd income", "x"),
    ];
    for (n, atom) in atoms.iter().enumerate() {
        let other = Condition::has_attribute("other");
        let forms = [
            atom.clone(),
            Condition::And(Box::new(atom.clone()), Box::new(other.clone())),
            Condition::And(
                Box::new(Condition::Or(
                    Box::new(other.clone()),
                    Box::new(atom.clone()),
                )),
                Box::new(Condition::Not(Box::new(Condition::And(
                    Box::new(Condition::And(
                        Box::new(other.clone()),
                        Box::new(atom.clone()),
                    )),
                    Box::new(other.clone()),
                )))),
            ),
        ];
        for form in forms {
            let original = statute("s").with_precondition(form.clone());
            let (back, report) = round_trip(&[original])?;
            if n + 1 == atoms.len() {
                assert!(!report.is_lossless());
                continue;
            }
            assert_eq!(back[0].preconditions, [form], "{atom}");
            assert!(report.is_lossless(), "{atom} {report:?}");
        }
    }
    Ok(())
}

#[test]
fn a_whole_statute_comes_back() -> TestResult {
    let mut one = statute("Art. 1 § 2")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
        .with_discretion("the \"office\" decides")
        .with_version(3);
    one.effect.parameters.insert("effect".into(), "both".into());
    one.effect
        .parameters
        .insert("amount & unit".into(), "5 <EUR>".into());
    one.exceptions = vec![
        StatuteException::new(
            "e1",
            "not for pupils",
            Condition::attribute_equals("role", "pupil"),
        ),
        StatuteException::new("e2", "", Condition::custom("an emergency")),
    ];
    one.jurisdiction = Some("JP".into());
    one.derives_from = vec!["constitution".into()];
    one.applies_to = vec!["person".into(), "company".into()];
    one.temporal_validity = TemporalValidity::new()
        .with_effective_date(day("2026-04-01").ok_or("date")?)
        .with_expiry_date(day("2030-04-01").ok_or("date")?);
    one.temporal_validity.enacted_at = Some("2026-01-01T10:00:00Z".parse()?);
    let two = Statute::new("s2", "Rule", Effect::new(EffectType::Revoke, "aid"));
    let statutes = [one, two];
    let (back, report) = round_trip(&statutes)?;
    assert_eq!(
        serde_json::to_value(&back)?,
        serde_json::to_value(&statutes)?
    );
    // Other tools do not see these.
    let said = report.unsupported_features.join("\n");
    assert_eq!(report.unsupported_features.len(), 2, "{said}");
    assert!(
        said.contains("validity dates") && said.contains("discretion"),
        "{said}"
    );
    Ok(())
}

#[test]
fn what_feel_cannot_say_is_written_as_text_and_reported() -> TestResult {
    let region = Condition::Geographic {
        region_type: RegionType::Country,
        region_id: "JP".into(),
    };
    let original = statute("s").with_precondition(region.clone());
    let exporter = DmnExporter::new();
    let (output, report) = exporter.export(std::slice::from_ref(&original))?;
    assert!(
        output.contains(&format!("<description>{region}</description>")),
        "{output}"
    );
    assert_eq!(report.unsupported_features.len(), 1);
    assert_eq!(
        exporter.can_represent(&original),
        report.unsupported_features
    );
    let (_, report) = LegalConverter::new().export(&[original], LegalFormat::Dmn)?;
    assert_eq!(report.unsupported_features.len(), 1, "{report:?}");

    let control = statute("s").with_precondition(Condition::custom("a\u{1}"));
    assert!(exporter.export(&[control]).is_err());
    Ok(())
}

fn table(attributes: &str, input: &str, rules: &[&str]) -> String {
    let rules: String = rules
        .iter()
        .map(|cell| {
            format!(
                "<rule><inputEntry><text>{cell}</text></inputEntry>\
                 <outputEntry><text>1 + 1</text></outputEntry></rule>"
            )
        })
        .collect();
    format!(
        "<d:definitions xmlns:d='x' name='n'><d:inputData id='g' name='guest count'/>\
         <decision id='d' name='D'><decisionTable {attributes}><input><inputExpression><text>\
         {input}</text></inputExpression></input><output name='o'/>{rules}</decisionTable>\
         </decision></d:definitions>"
    )
}

fn conditions(source: &str) -> InteropResult<(Vec<Vec<Condition>>, ConversionReport)> {
    let (statutes, report) = DmnImporter::new().import(source)?;
    Ok((
        statutes.into_iter().map(|s| s.preconditions).collect(),
        report,
    ))
}

#[test]
fn cells_of_other_tools_are_read() -> TestResult {
    use ComparisonOp::*;
    let guests = |operator, value| threshold(&[("guest count", 1.0)], operator, value);
    let and = |a: Condition, b: Condition| Condition::And(Box::new(a), Box::new(b));
    let or = |a: Condition, b: Condition| Condition::Or(Box::new(a), Box::new(b));
    let cases = [
        (
            "[1..5)",
            vec![and(guests(GreaterOrEqual, 1.0), guests(LessThan, 5.0))],
        ),
        (
            "]1..5]",
            vec![and(guests(GreaterThan, 1.0), guests(LessOrEqual, 5.0))],
        ),
        (
            "1, &gt; 7",
            vec![or(guests(Equal, 1.0), guests(GreaterThan, 7.0))],
        ),
        ("not(3)", vec![guests(NotEqual, 3.0)]),
        ("-", vec![]),
        ("", vec![]),
        ("-2", vec![guests(Equal, -2.0)]),
        (
            "null",
            vec![Condition::Not(Box::new(Condition::has_attribute(
                "guest count",
            )))],
        ),
    ];
    for (cell, expected) in cases {
        let (found, _) = conditions(&table("", "guest count", &[cell, "&lt; 0"]))?;
        assert_eq!(found[0], expected, "{cell}");
    }
    // Not understood: the text is there, and the report says so.
    let cells = [
        "count(orders) &gt; 3",
        "date(\"2026-01-01\")",
        "&gt; \"a\"",
        "1 2",
        "\"open",
        "(",
    ];
    for cell in cells {
        let (found, report) = conditions(&table("", "guest count", &[cell]))?;
        assert!(
            matches!(&found[0][..], [Condition::Custom { .. }]),
            "{cell}: {found:?}"
        );
        assert_eq!(report.unsupported_features.len(), 1, "{cell}");
    }
    let (found, _) = conditions(&table(
        "",
        "18 &lt;= age and wage between 1 and 2",
        &["true"],
    ))?;
    let wage = |operator, value| threshold(&[("wage", 1.0)], operator, value);
    let expected = and(
        Condition::age(GreaterOrEqual, 18),
        and(wage(GreaterOrEqual, 1.0), wage(LessOrEqual, 2.0)),
    );
    assert_eq!(found[0], [expected]);
    let juel = table("expressionLanguage='juel'", "x", &["${x > 1}"]).replace("> 1", "&gt; 1");
    let (found, report) = conditions(&juel)?;
    assert_eq!(found[0], [Condition::custom("x: ${x > 1}")]);
    assert_eq!(report.unsupported_features.len(), 1);
    Ok(())
}

#[test]
fn the_hit_policy_is_respected() -> TestResult {
    let rules = ["\"a\"", "\"a\", \"b\"", "-", "\"c\""];
    let (first, report) = conditions(&table("hitPolicy='FIRST'", "x", &rules))?;
    // The third always applies, so the fourth never does.
    assert_eq!(first.len(), 3);
    assert_eq!(report.warnings.len(), 1);
    let a = Condition::attribute_equals("x", "a");
    assert_eq!(first[0], std::slice::from_ref(&a));
    assert!(first[1].contains(&Condition::Not(Box::new(a.clone()))));
    assert_eq!(first[2].len(), 2);
    let (unique, report) = conditions(&table("hitPolicy='ANY'", "x", &rules))?;
    assert_eq!(unique[1].len(), 1);
    assert!(report.is_lossless());
    for (policy, conditions_of_rule) in [
        ("hitPolicy='PRIORITY'", 2),
        ("hitPolicy='RULE ORDER'", 1),
        ("hitPolicy='COLLECT' aggregation='SUM'", 1),
        ("hitPolicy='WHAT'", 1),
    ] {
        let (found, report) = conditions(&table(policy, "x", &rules[..2]))?;
        assert_eq!(found[0].len(), conditions_of_rule, "{policy}");
        assert!(!report.unsupported_features.is_empty(), "{policy}");
    }
    let many = vec!["\"a\""; 70];
    let (found, report) = conditions(&table("hitPolicy='FIRST'", "x", &many))?;
    assert_eq!((found[63].len(), found[69].len()), (64, 2));
    assert!(!report.is_lossless());
    Ok(())
}

#[test]
fn what_is_not_dmn_is_an_error() {
    let mut sources = vec![
        String::new(),
        "<definitions/>".to_string(),
        "<bpmn><decision id='a'/></bpmn>".to_string(),
        "<definitions><decision id='a'></definitions>".to_string(),
    ];
    // A rule with too few cells.
    let short = table("", "x", &["1"]).replace("<inputEntry><text>1</text></inputEntry>", "");
    sources.push(short);
    for source in sources {
        assert!(DmnImporter::new().import(&source).is_err(), "{source}");
    }
}

#[test]
fn ids_are_unique_in_both_directions() -> TestResult {
    let statutes = [
        statute("a"),
        statute("a"),
        statute("1 2"),
        statute("_input_1"),
    ];
    let (output, _) = DmnExporter::new().export(&statutes)?;
    let mut ids: Vec<&str> = output
        .split(" id=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    ids.retain(|id| id.starts_with('_') || *id == "a");
    let all = ids.len();
    ids.sort_unstable();
    ids.dedup();
    // The original ids `a` and `_input_1` are in the extension once more.
    assert!(all - ids.len() <= 3, "{output}");
    let (back, report) = DmnImporter::new().import(&output)?;
    let ids: Vec<&str> = back.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["a", "a-2", "1 2", "_input_1"]);
    assert_eq!(report.warnings.len(), 1);
    Ok(())
}

fn any_condition() -> impl Strategy<Value = Condition> {
    let text = "[a-z<&\"\\\\ .()\\[\\]é0-9-]{0,8}";
    let leaf = prop_oneof![
        (any::<u32>()).prop_map(|n| Condition::age(ComparisonOp::LessThan, n)),
        (text, text).prop_map(|(k, v)| Condition::attribute_equals(k, v)),
        text.prop_map(Condition::has_attribute),
        text.prop_map(Condition::custom),
        (text, any::<f64>()).prop_map(|(k, v)| threshold(
            &[(k.as_str(), 1.0)],
            ComparisonOp::GreaterThan,
            v
        )),
    ];
    leaf.prop_recursive(4, 16, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Condition::And(a.into(), b.into())),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Condition::Or(a.into(), b.into())),
            inner.prop_map(|a| Condition::Not(a.into())),
        ]
    })
}

proptest! {
    /// A condition comes back as it was, or the report says that it did not.
    #[test]
    fn nothing_changes_silently(condition in any_condition()) {
        let original = statute("s").with_precondition(condition.clone());
        let (back, report) = round_trip(&[original])
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        if report.is_lossless() {
            prop_assert_eq!(&back[0].preconditions, &vec![condition]);
        } else {
            prop_assert_eq!(back[0].preconditions.len(), 1);
        }
    }

    #[test]
    fn no_cell_panics(input in "[a-c0-9 <>=()\\[\\].,\"\\\\+*-]{0,20}", cell in "(not|in|and|or|between|[a-c0-9 <>=()\\[\\].,\"\\\\+*é-]){0,20}") {
        let _ = feel::read_cell(&input, &cell, &feel::Scope::default());
        let _ = feel::read_expression(&cell, &feel::Scope::default());
    }
}
