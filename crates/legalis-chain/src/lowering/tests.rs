//! The lowering against the evaluator of legalis-core, on generated statutes
//! and facts.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, NaiveDate};
use legalis_core::applicability::assess;
use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, DurationUnit, Effect, EffectType, RegionType,
    RelationshipType, Statute, StatuteException, TemporalValidity,
};
use proptest::prelude::*;

use super::*;

/// The facts about one entity. Everything a check can read has a value,
/// except the attributes, which may be absent.
#[derive(Debug, Clone)]
pub(crate) struct Facts {
    pub(crate) age: u64,
    pub(crate) income: u64,
    pub(crate) time: u64,
    /// Attributes `t0`, `t1` (texts) and `n0`, `n1` (numbers).
    pub(crate) attributes: BTreeMap<String, String>,
    pub(crate) small: [u64; 6],
    pub(crate) country: String,
    pub(crate) married: bool,
}

/// The value of an input.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Number(u64),
    Flag(bool),
    Text(String),
}

impl Facts {
    pub(crate) fn context(&self) -> AttributeBasedContext {
        let mut map: HashMap<String, String> = self
            .attributes
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let at = DateTime::from_timestamp(i64::try_from(self.time).unwrap(), 0).unwrap();
        let [months, days, weeks, m, years, pct] = self.small;
        for (key, value) in [
            ("age", self.age.to_string()),
            ("income", self.income.to_string()),
            ("current_date", at.format("%Y-%m-%d").to_string()),
            ("current_timestamp", self.time.to_string()),
            ("residency_months", months.to_string()),
            ("duration_days", days.to_string()),
            ("duration_weeks", weeks.to_string()),
            ("duration_months", m.to_string()),
            ("duration_years", years.to_string()),
            ("percentage_ownership", pct.to_string()),
            ("region.country", self.country.clone()),
            (
                "relationship.spouse",
                if self.married { "alice" } else { "" }.to_string(),
            ),
        ] {
            map.insert(key.to_string(), value);
        }
        AttributeBasedContext::new(map)
    }

    /// The value of the input, `None` when a caller has none to pass.
    pub(crate) fn value(&self, name: &str) -> Option<Value> {
        let [months, days, weeks, m, years, pct] = self.small;
        let number = |n: u64| Some(Value::Number(n));
        match name {
            "age" => return number(self.age),
            "income" => return number(self.income),
            "current_time" | "block.timestamp" => return number(self.time),
            "residency_months" => return number(months),
            "duration_days" => return number(days),
            "duration_weeks" => return number(weeks),
            "duration_months" => return number(m),
            "duration_years" => return number(years),
            "pct_ownership" => return number(pct),
            "rel_spouse" | "rel_spouse_to_alice" => return Some(Value::Flag(self.married)),
            "rel_spouse_to_bob" => return Some(Value::Flag(false)),
            _ => {}
        }
        if let Some(region) = name.strip_prefix("in_country_") {
            return Some(Value::Flag(self.country == region));
        }
        if let Some(key) = name.strip_prefix("has_") {
            let own = ["age", "income"].contains(&key);
            return Some(Value::Flag(own || self.attributes.contains_key(key)));
        }
        if let Some(key) = name.strip_prefix("attr_") {
            // A caller passes the empty string for an absent attribute.
            return Some(Value::Text(
                self.attributes.get(key).cloned().unwrap_or_default(),
            ));
        }
        let key = name.strip_prefix("num_").expect("an input of these tests");
        self.attributes
            .get(key)
            .map(|v| Value::Number(v.parse().unwrap()))
    }

    /// Whether every input can be passed. A number that is absent is passed
    /// as 0 when the check also asks whether it is present.
    pub(crate) fn inputs(&self, inputs: &[Input]) -> Option<BTreeMap<String, Value>> {
        inputs
            .iter()
            .map(|input| {
                let value = self.value(&input.name).or_else(|| {
                    let has = input.name.replacen("num_", "has_", 1);
                    inputs
                        .iter()
                        .any(|i| i.name == has)
                        .then_some(Value::Number(0))
                })?;
                Some((input.name.clone(), value))
            })
            .collect()
    }
}

pub(crate) fn facts() -> impl Strategy<Value = Facts> {
    let text = prop::sample::select(vec!["", "a", "b", "xay", "\"; }"]);
    (
        0_u64..90,
        prop_oneof![0_u64..200, Just(u64::MAX), Just(1 << 40)],
        1_400_000_000_u64..1_900_000_000,
        prop::option::of(text.clone()),
        prop::option::of(text),
        prop::option::of(0_u64..60),
        prop::option::of(0_u64..60),
        prop::array::uniform6(0_u64..40),
        prop::sample::select(vec!["JP", "DE", "FR"]),
        any::<bool>(),
    )
        .prop_map(
            |(age, income, time, t0, t1, n0, n1, small, country, married)| {
                let mut attributes = BTreeMap::new();
                for (key, value) in [
                    ("t0", t0.map(str::to_string)),
                    ("t1", t1.map(str::to_string)),
                    ("n0", n0.map(|n| n.to_string())),
                    ("n1", n1.map(|n| n.to_string())),
                ] {
                    if let Some(value) = value {
                        attributes.insert(key.to_string(), value);
                    }
                }
                Facts {
                    age,
                    income,
                    time,
                    attributes,
                    small,
                    country: country.to_string(),
                    married,
                }
            },
        )
}

fn operator() -> impl Strategy<Value = ComparisonOp> {
    prop::sample::select(vec![
        ComparisonOp::Equal,
        ComparisonOp::NotEqual,
        ComparisonOp::GreaterThan,
        ComparisonOp::GreaterOrEqual,
        ComparisonOp::LessThan,
        ComparisonOp::LessOrEqual,
    ])
}

fn day() -> impl Strategy<Value = Option<NaiveDate>> {
    prop::option::weighted(
        0.7,
        prop_oneof![
            4 => 16_000_i64..22_000,
            1 => -400_i64..3,
        ]
        .prop_map(|d| NaiveDate::default() + chrono::Duration::days(d)),
    )
}

/// Every variant but `Custom`; substring tests only with `patterns`.
pub(crate) fn condition(patterns: bool) -> impl Strategy<Value = Condition> {
    let text = prop::sample::select(vec!["", "a", "b", "xay", "\"; }"]);
    let any_key = || prop::sample::select(vec!["t0", "t1", "n0", "n1"]).prop_map(String::from);
    let text_key = || prop::sample::select(vec!["t0", "t1"]).prop_map(String::from);
    let number_key = || prop::sample::select(vec!["n0", "n1", "age"]).prop_map(String::from);
    let factor = || prop::sample::select(vec![1.0, 2.5, -1.0, 0.1, -0.25, 0.0, 3.0]);
    let compare = (operator(), 0_u32..60).boxed();
    let leaf = prop_oneof![
        compare
            .clone()
            .prop_map(|(operator, value)| Condition::Age { operator, value }),
        (operator(), prop_oneof![0_u64..200, Just(u64::MAX)])
            .prop_map(|(operator, value)| Condition::Income { operator, value }),
        compare
            .clone()
            .prop_map(|(operator, months)| Condition::ResidencyDuration { operator, months }),
        (
            compare.clone(),
            prop::sample::select(vec![
                DurationUnit::Days,
                DurationUnit::Weeks,
                DurationUnit::Months,
                DurationUnit::Years
            ])
        )
            .prop_map(|((operator, value), unit)| Condition::Duration {
                operator,
                value,
                unit
            }),
        compare
            .clone()
            .prop_map(|(operator, value)| Condition::Percentage {
                operator,
                value,
                context: "ownership".to_string()
            }),
        any_key().prop_map(|key| Condition::HasAttribute { key }),
        (text_key(), text.clone()).prop_map(|(key, value)| Condition::AttributeEquals {
            key,
            value: value.to_string()
        }),
        (
            text_key(),
            prop::collection::vec(text.clone().prop_map(String::from), 0..4),
            any::<bool>()
        )
            .prop_map(|(attribute, values, negated)| Condition::SetMembership {
                attribute,
                values,
                negated
            }),
        (day(), day()).prop_map(|(start, end)| Condition::DateRange { start, end }),
        prop::sample::select(vec!["JP", "DE"]).prop_map(|c| Condition::Geographic {
            region_type: RegionType::Country,
            region_id: c.to_string()
        }),
        prop::sample::select(vec![None, Some("alice"), Some("bob")]).prop_map(|t| {
            Condition::EntityRelationship {
                relationship_type: RelationshipType::Spouse,
                target_entity_id: t.map(str::to_string),
            }
        }),
        (
            prop::collection::vec((number_key(), factor()), 0..4),
            operator(),
            prop::sample::select(vec![0.0, 1.5, 20.0, -3.0, 42.0])
        )
            .prop_map(|(attributes, operator, value)| Condition::Threshold {
                attributes,
                operator,
                value
            }),
        (
            prop::sample::select(vec![
                "n0 * 2 + 1",
                "(n0 - n1) / 4",
                "0.2 * (age - 10)",
                "n1 - n1 + 3",
                "7",
            ]),
            operator(),
            prop::sample::select(vec![0.0, 1.5, 3.0, 7.0, 2.2, -3.0])
        )
            .prop_map(|(formula, operator, value)| Condition::Calculation {
                formula: formula.to_string(),
                operator,
                value
            }),
        (number_key(), 0.0_f64..=1.0).prop_map(|(attribute, min_membership)| Condition::Fuzzy {
            attribute,
            membership_points: vec![(5.0, 0.0), (20.5, 1.0), (40.0, 0.3)],
            min_membership
        }),
        (operator(), -0.5_f64..0.5, 50.0_f64..200.0).prop_map(|(operator, rate, target_value)| {
            Condition::Temporal {
                base_value: 100.0,
                reference_time: 1_500_000_000,
                rate,
                operator,
                target_value,
            }
        }),
    ];
    let pattern = (text_key(), text, any::<bool>()).prop_filter_map(
        "a literal",
        |(attribute, pattern, negated)| {
            legalis_core::pattern::is_literal(pattern).then(|| Condition::Pattern {
                attribute,
                pattern: pattern.to_string(),
                negated,
            })
        },
    );
    let leaf = if patterns {
        prop_oneof![15 => leaf, 1 => pattern].boxed()
    } else {
        leaf.boxed()
    };
    leaf.prop_recursive(4, 12, 3, |inner| {
        let boxed = || inner.clone().prop_map(Box::new);
        let part = || prop::sample::select(vec![0.0, 0.2, 0.3, 0.5, 0.75, 1.0]);
        prop_oneof![
            3 => (boxed(), boxed()).prop_map(|(a, b)| Condition::And(a, b)),
            3 => (boxed(), boxed()).prop_map(|(a, b)| Condition::Or(a, b)),
            3 => boxed().prop_map(Condition::Not),
            1 => (prop::collection::vec((part(), boxed()), 1..4), part())
                .prop_map(|(conditions, threshold)| Condition::Composite { conditions, threshold }),
            1 => (boxed(), part(), part()).prop_map(|(condition, probability, threshold)| {
                Condition::Probabilistic { condition, probability, threshold }
            }),
        ]
    })
}

pub(crate) fn statute(patterns: bool) -> impl Strategy<Value = Statute> {
    (
        prop::collection::vec(condition(patterns), 0..3),
        prop::collection::vec(condition(patterns), 0..2),
        prop::option::weighted(0.3, (day(), day())),
    )
        .prop_map(|(preconditions, exceptions, validity)| {
            let mut statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "Aid"));
            statute.preconditions = preconditions;
            statute.exceptions = exceptions
                .into_iter()
                .map(|c| StatuteException::new("e", "", c))
                .collect();
            if let Some((effective_date, expiry_date)) = validity {
                let mut period = TemporalValidity::new();
                period.effective_date = effective_date;
                period.expiry_date = expiry_date;
                statute.temporal_validity = period;
            }
            statute
        })
}

fn sum_of(sum: &Sum, rule: &Rule, values: &BTreeMap<String, Value>) -> u128 {
    let terms =
        sum.terms.iter().map(
            |(coefficient, index)| match &values[&rule.inputs[*index].name] {
                Value::Number(n) => u128::from(*coefficient) * u128::from(*n),
                other => panic!("{other:?} is not a number"),
            },
        );
    terms.sum::<u128>() + u128::from(sum.constant)
}

fn holds(expr: &Expr, rule: &Rule, values: &BTreeMap<String, Value>) -> bool {
    let value = |index: &usize| &values[&rule.inputs[*index].name];
    match expr {
        Expr::Const(value) => *value,
        Expr::Fact { input, wanted } => value(input) == &Value::Flag(*wanted),
        Expr::Text {
            input,
            values: known,
            member,
        } => match value(input) {
            Value::Text(text) => known.contains(text) == *member,
            other => panic!("{other:?} is not a text"),
        },
        Expr::Contains {
            input,
            needle,
            wanted,
        } => match value(input) {
            Value::Text(text) => text.contains(needle) == *wanted,
            other => panic!("{other:?} is not a text"),
        },
        Expr::Compare {
            left,
            operator,
            right,
        } => {
            let (a, b) = (sum_of(left, rule, values), sum_of(right, rule, values));
            match operator {
                ComparisonOp::Equal => a == b,
                ComparisonOp::NotEqual => a != b,
                ComparisonOp::GreaterThan => a > b,
                ComparisonOp::GreaterOrEqual => a >= b,
                ComparisonOp::LessThan => a < b,
                ComparisonOp::LessOrEqual => a <= b,
            }
        }
        Expr::Score {
            terms,
            threshold,
            reached,
        } => {
            let score: u64 = terms
                .iter()
                .filter(|(_, test)| holds(test, rule, values))
                .map(|(weight, _)| *weight)
                .sum();
            (score >= *threshold) == *reached
        }
        Expr::All(parts) => parts.iter().all(|part| holds(part, rule, values)),
        Expr::Any(parts) => parts.iter().any(|part| holds(part, rule, values)),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4000, failure_persistence: None, rng_seed: proptest::test_runner::RngSeed::Fixed(17), ..ProptestConfig::default() })]

    /// The checks hold exactly when the statute applies: exceptions, dates,
    /// absent attributes and the order of evaluation included.
    #[test]
    fn the_checks_agree_with_the_evaluator(statute in statute(true), facts in facts()) {
        let rule = match lower(&statute, "test") {
            Ok(rule) => rule.with_age_and_income().sorted(),
            Err(e) => {
                prop_assert!(e.to_string().contains("a contract takes at most"), "{e}");
                return Ok(());
            }
        };
        let applies = assess(&statute, &facts.context()).applies();
        // Without values, nothing can be passed for a number that does not exist.
        if let Some(values) = facts.inputs(&rule.inputs) {
            prop_assert_eq!(holds(&rule.expr(), &rule, &values), applies, "{:?}", rule);
        }
    }
}

fn number(key: &str) -> Condition {
    Condition::Calculation {
        formula: key.to_string(),
        operator: ComparisonOp::LessThan,
        value: 3.0,
    }
}

#[test]
fn what_has_no_translation_is_named() {
    let refused = [
        (
            Condition::Custom {
                description: "good faith".to_string(),
            },
            "Custom",
        ),
        (
            Condition::Pattern {
                attribute: "id".to_string(),
                pattern: "^[0-9]+$".to_string(),
                negated: false,
            },
            "Pattern",
        ),
        (number("a * b"), "Calculation"),
        (
            Condition::Temporal {
                base_value: 1.0,
                reference_time: 0,
                rate: -2.0,
                operator: ComparisonOp::Equal,
                target_value: 0.0,
            },
            "Temporal",
        ),
        (
            Condition::Probabilistic {
                condition: Box::new(number("a")),
                probability: 1.5,
                threshold: 0.5,
            },
            "Probabilistic",
        ),
        (
            Condition::Composite {
                conditions: vec![(f64::NAN, Box::new(number("a")))],
                threshold: 0.5,
            },
            "Composite",
        ),
        (
            Condition::Fuzzy {
                attribute: "a".to_string(),
                membership_points: vec![(1.0, 0.0), (1.0, 1.0)],
                min_membership: 0.5,
            },
            "Fuzzy",
        ),
    ];
    for (condition, name) in refused {
        // Nor does an operand that seems not to matter hide it.
        let within = Condition::Or(
            Box::new(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 0,
            }),
            Box::new(condition.clone()),
        );
        for condition in [condition, within] {
            match lower_condition(&condition, "Move") {
                Err(ChainError::UnsupportedCondition(message)) => {
                    assert!(
                        message.contains(name) && message.contains("Move"),
                        "{message}"
                    );
                }
                other => panic!("{name}: {other:?}"),
            }
        }
    }
}

#[test]
fn keys_that_look_alike_get_different_inputs() {
    let all = |a: &str, b: &str| {
        let has = |key: &str| {
            Box::new(Condition::HasAttribute {
                key: key.to_string(),
            })
        };
        lower_condition(&Condition::And(has(a), has(b)), "Move").map(|r| r.inputs.len())
    };
    assert_eq!(all("a-b", "a.b").unwrap(), 2);
    assert_eq!(all("a b", "a b").unwrap(), 1);
    // A key spelled like the digested name of another is a collision.
    let digested = lower_condition(
        &Condition::HasAttribute {
            key: "a-b".to_string(),
        },
        "Move",
    )
    .unwrap();
    let forged = digested.inputs[0].name.strip_prefix("has_").unwrap();
    assert!(all("a-b", forged).is_err());
}

#[test]
fn a_statute_with_too_many_facts_is_refused() {
    let mut statute = Statute::new("a", "A", Effect::new(EffectType::Grant, ""));
    statute.preconditions = (0..=MAX_INPUTS).map(|i| number(&format!("k{i}"))).collect();
    assert!(matches!(
        lower(&statute, "Move"),
        Err(ChainError::GenerationError(_))
    ));
}
