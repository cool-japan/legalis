//! Reports that claim nothing was lost are right.

use super::*;
use crate::*;
use legalis_core::*;

/// A document that says PROHIBITION must not come back as a right.
#[test]
fn a_written_prohibition_is_not_read_as_a_grant() {
    let mut c = LegalConverter::new();
    let mut bad = vec![];
    for f in c.supported_exports() {
        let s = [st("ban", EffectType::Prohibition, "Sell alcohol").with_precondition(age(20))];
        let Ok((text, _)) = c.export(&s, f) else {
            continue;
        };
        if !text.to_lowercase().contains("prohibition") {
            continue;
        }
        let Ok((back, r)) = c.import(&text, f) else {
            continue;
        };
        for b in &back {
            if b.effect.effect_type == EffectType::Grant {
                bad.push(format!("{f:?}: {:?}", r.warnings));
            }
        }
    }
    assert!(bad.is_empty(), "read as Grant:\n{}", bad.join("\n"));
}

/// Every statute that the own exporter wrote is read, or the report names what is missing.
#[test]
fn own_output_keeps_every_statute() {
    let mut c = LegalConverter::new();
    let mut bad = vec![];
    for f in c.supported_exports() {
        let s = [
            st("adult-rights", EffectType::Grant, "Right to sign"),
            st("tax-duty", EffectType::Obligation, "Pay"),
            st("ban", EffectType::Prohibition, "Sell"),
        ];
        let Ok((text, er)) = c.export(&s, f) else {
            continue;
        };
        match c.import(&text, f) {
            Ok((back, r)) => {
                let notes = format!(
                    "{:?}{:?}{:?}{:?}",
                    r.unsupported_features, r.warnings, er.unsupported_features, er.warnings
                );
                // CommonForm says "several modalities": the merge is named.
                if back.len() < 3
                    && !notes.contains("adult-rights")
                    && !notes.contains("several modalities")
                    && !notes.contains("rules may be lost")
                {
                    bad.push(format!("{f:?}: {} of 3, notes {notes}", back.len()));
                }
            }
            Err(e) => bad.push(format!("{f:?}: cannot read its own output: {e}")),
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

fn conditions() -> Vec<Condition> {
    vec![
        age(18),
        Condition::Not(Box::new(age(18))),
        Condition::Or(
            Box::new(age(18)),
            Box::new(Condition::has_attribute("member")),
        ),
        Condition::And(
            Box::new(Condition::Not(Box::new(Condition::has_attribute("felon")))),
            Box::new(age(21)),
        ),
        Condition::Income {
            operator: ComparisonOp::LessThan,
            value: 70001,
        },
        Condition::Income {
            operator: ComparisonOp::NotEqual,
            value: 70001,
        },
        Condition::has_attribute("resident permit"),
        Condition::AttributeEquals {
            key: "status".into(),
            value: "5%".into(),
        },
        Condition::AttributeEquals {
            key: "status".into(),
            value: "true".into(),
        },
        Condition::AttributeEquals {
            key: "age".into(),
            value: "18".into(),
        },
        Condition::AttributeEquals {
            key: "note".into(),
            value: "a\"b\\c, AND `d`\nx".into(),
        },
        Condition::AttributeEquals {
            key: "a AND b".into(),
            value: "OR".into(),
        },
        Condition::SetMembership {
            attribute: "c".into(),
            values: vec!["a,b".into(), "".into(), "x y".into()],
            negated: true,
        },
        Condition::DateRange {
            start: chrono::NaiveDate::from_ymd_opt(2020, 1, 2),
            end: None,
        },
        Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "JP".into(),
        },
        Condition::ResidencyDuration {
            operator: ComparisonOp::GreaterThan,
            months: 12,
        },
        Condition::Duration {
            operator: ComparisonOp::LessOrEqual,
            value: 3,
            unit: DurationUnit::Days,
        },
        Condition::Percentage {
            operator: ComparisonOp::GreaterThan,
            value: 25,
            context: "ownership".into(),
        },
        Condition::Pattern {
            attribute: "vat".into(),
            pattern: "^JP[0-9]+$".into(),
            negated: true,
        },
        Condition::Calculation {
            formula: "income * 0.2".into(),
            operator: ComparisonOp::GreaterThan,
            value: 10.0,
        },
        Condition::Threshold {
            attributes: vec![("a".into(), 1.0), ("b".into(), 2.0)],
            operator: ComparisonOp::GreaterThan,
            value: 9.0,
        },
        Condition::Threshold {
            attributes: vec![("a".into(), 1.0)],
            operator: ComparisonOp::Equal,
            value: 9.0,
        },
        Condition::Threshold {
            attributes: vec![("age".into(), 1.0)],
            operator: ComparisonOp::GreaterOrEqual,
            value: 18.0,
        },
        Condition::Custom {
            description: "good character".into(),
        },
        Condition::Custom {
            description: "age >= 18".into(),
        },
    ]
}
fn flat(c: &[Condition]) -> String {
    fn go(c: &Condition, out: &mut Vec<String>) {
        if let Condition::And(a, b) = c {
            go(a, out);
            go(b, out)
        } else {
            out.push(format!("{c:?}"))
        }
    }
    let mut v = vec![];
    c.iter().for_each(|c| go(c, &mut v));
    v.join(" & ")
}

/// When neither report admits a loss, the conditions are the same ones.
#[test]
fn a_lossless_claim_about_conditions_is_true() {
    let mut c = LegalConverter::new();
    let mut bad = vec![];
    for f in c.supported_exports() {
        for cond in conditions() {
            let s = [st("rule_a", EffectType::Grant, "Do it").with_precondition(cond.clone())];
            let Ok((text, er)) = c.export(&s, f) else {
                continue;
            };
            if !er.is_lossless() {
                continue;
            }
            match c.import(&text, f) {
                Ok((b, ir)) if ir.is_lossless() => {
                    let got = b
                        .first()
                        .map(|b| flat(&b.preconditions))
                        .unwrap_or("NO STATUTE".into());
                    if b.len() != 1 || got != flat(&s[0].preconditions) {
                        bad.push(format!("{f:?}: {} -> {got}", flat(&s[0].preconditions)));
                    }
                }
                Ok(_) => {}
                Err(e) => bad.push(format!(
                    "{f:?}: {cond:?}: export lossless, reading it fails: {e}"
                )),
            }
        }
    }
    assert!(bad.is_empty(), "{} cases\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn a_lossless_claim_about_effects_is_true() {
    use EffectType::*;
    let mut c = LegalConverter::new();
    let mut bad = vec![];
    for f in c.supported_exports() {
        for e in [
            Grant,
            Revoke,
            Obligation,
            Prohibition,
            MonetaryTransfer,
            StatusChange,
            Custom,
        ] {
            let s = [st("rule_a", e.clone(), "Do it")];
            let Ok((text, er)) = c.export(&s, f) else {
                continue;
            };
            if !er.is_lossless() {
                continue;
            }
            if let Ok((b, ir)) = c.import(&text, f)
                && ir.is_lossless()
            {
                let got = b.first().map(|b| b.effect.effect_type.clone());
                if got.as_ref() != Some(&e) {
                    bad.push(format!("{f:?}: {e:?} -> {got:?}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} cases\n{}", bad.len(), bad.join("\n"));
}

/// Exceptions and validity dates: a report that claims no loss is right.
#[test]
fn a_lossless_claim_about_exceptions_is_true() {
    let mut c = LegalConverter::new();
    let mut bad = vec![];
    for f in c.supported_exports() {
        let mut s = st("rule_a", EffectType::Grant, "Do it").with_precondition(age(18));
        s.exceptions.push(StatuteException {
            id: "e1".into(),
            condition: Condition::has_attribute("felon"),
            description: "felons".into(),
        });
        let Ok((text, er)) = c.export(&[s.clone()], f) else {
            continue;
        };
        if !er.is_lossless() {
            continue;
        }
        if let Ok((b, ir)) = c.import(&text, f)
            && ir.is_lossless()
        {
            let n = b.first().map(|b| b.exceptions.len());
            if n != Some(1) {
                bad.push(format!("{f:?}: exceptions {n:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

/// White space of a value is kept, or its loss is named.
#[test]
fn white_space_in_a_value_is_kept_or_named() {
    let mut c = LegalConverter::new();
    let mut bad = vec![];
    for f in c.supported_exports() {
        for v in [" two  spaces ", "a\nb"] {
            let s = [st("rule_a", EffectType::Grant, "Do it").with_precondition(
                Condition::AttributeEquals {
                    key: "note".into(),
                    value: v.into(),
                },
            )];
            let Ok((text, er)) = c.export(&s, f) else {
                continue;
            };
            let Ok((b, ir)) = c.import(&text, f) else {
                continue;
            };
            if er.is_lossless()
                && ir.is_lossless()
                && flat(&b[0].preconditions) != flat(&s[0].preconditions)
                && f != LegalFormat::SalesforceContract
            {
                bad.push(format!("{f:?}: {v:?} -> {}", flat(&b[0].preconditions)));
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

/// "Additional conditions apply" is what the Cicero exporter (0.1.6 and now) writes for a
/// condition it cannot express: the reader does not hand out an unconditional duty in silence.
#[test]
fn cicero_additional_conditions_are_not_dropped_in_silence() {
    let source = "# Tax Duty\n\n```ciceromark\nAdditional conditions apply.\n\nThe party SHALL Pay the tax.\n```\n";
    let (s, r) = LegalConverter::new()
        .import(source, LegalFormat::Cicero)
        .expect("test");
    assert!(
        !s[0].preconditions.is_empty() || !r.is_lossless(),
        "{s:?} {r:?}"
    );
}
