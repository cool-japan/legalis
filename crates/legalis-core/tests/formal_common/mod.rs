//! Generators shared by the tests of `legalis_core::formal`: statutes
//! that reach every `Condition` variant, cases with missing, unparsable,
//! boundary, negative and fractional values, and a context whose
//! accessors are independent of one another.
#![allow(dead_code)]

use chrono::NaiveDate;
use legalis_core::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, EvaluationContext, RegionType,
    RelationshipType, Statute, StatuteException, TemporalValidity,
};
use proptest::prelude::*;
use std::collections::HashMap;

pub const KEYS: &[&str] = &[
    "age",
    "income",
    "status",
    "hours",
    "score",
    "a",
    "b",
    "region",
    "region.city",
    "relationship",
    "relationship.spouse",
    "current_date",
    "current_timestamp",
    "residency_months",
    "duration_days",
    "duration_weeks",
    "duration_months",
    "duration_years",
    "percentage_tax",
    "percentage_own",
];

pub const VALUES: &[&str] = &[
    "0",
    "-0",
    "1",
    "17",
    "18",
    "65",
    "-5",
    "37.5",
    "37.50000000000001",
    "-2.5",
    "0.5",
    "0.3",
    "0.30000000000000004",
    "100",
    "5000",
    "1e3",
    "1e15",
    "1e300",
    "-1e300",
    "1000000000000",
    "1000000000001",
    "4294967295",
    "4294967296",
    "18446744073709551615",
    "18446744073709551616",
    "NaN",
    "inf",
    "-inf",
    "1e999",
    "abc",
    "",
    " 18",
    "+18",
    "yes",
    "no",
    "employed",
    "tokyo, osaka",
    "osaka",
    "x-1, y-2",
    "2024-02-29",
    "2023-02-29",
    "2020-01-01",
    "1700000000",
    "-1",
];

pub const NUMBERS: &[f64] = &[
    0.0,
    -0.0,
    1.0,
    -1.0,
    0.5,
    0.3,
    0.1,
    2.0,
    18.0,
    37.5,
    100.0,
    5000.0,
    1e-13,
    1e12,
    1e15,
    9.1e15,
    1e300,
    f64::MAX,
    f64::MIN_POSITIVE,
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
];

pub const FORMULAS: &[&str] = &[
    "income * 0.2",
    "a + b",
    "hours",
    "a / b",
    "score - 0.1",
    "1 +",
    "missing * 2",
    "a * 1000000 * 1000000",
];

pub const PATTERNS: &[&str] = &["^yes$", "o", "[0-9]+", "(", "employed", ""];

pub fn op() -> impl Strategy<Value = ComparisonOp> {
    prop_oneof![
        Just(ComparisonOp::Equal),
        Just(ComparisonOp::NotEqual),
        Just(ComparisonOp::GreaterThan),
        Just(ComparisonOp::GreaterOrEqual),
        Just(ComparisonOp::LessThan),
        Just(ComparisonOp::LessOrEqual),
    ]
}

pub fn pick<T: Clone + std::fmt::Debug + 'static>(items: &'static [T]) -> impl Strategy<Value = T> {
    (0..items.len()).prop_map(move |i| items[i].clone())
}

pub fn key() -> impl Strategy<Value = String> {
    pick(KEYS).prop_map(str::to_string)
}

pub fn value() -> impl Strategy<Value = String> {
    pick(VALUES).prop_map(str::to_string)
}

pub fn number() -> impl Strategy<Value = f64> {
    pick(NUMBERS)
}

pub fn date() -> impl Strategy<Value = NaiveDate> {
    prop_oneof![
        Just((2020, 1, 1)),
        Just((2024, 2, 29)),
        Just((2024, 3, 1)),
        Just((1999, 12, 31)),
    ]
    .prop_map(|(y, m, d)| NaiveDate::from_ymd_opt(y, m, d).unwrap_or(NaiveDate::MIN))
}

pub fn small_u32() -> impl Strategy<Value = u32> {
    prop_oneof![
        Just(0u32),
        Just(1),
        Just(17),
        Just(18),
        Just(65),
        Just(u32::MAX)
    ]
}

pub fn leaf() -> BoxedStrategy<Condition> {
    let unit = prop_oneof![
        Just(DurationUnit::Days),
        Just(DurationUnit::Weeks),
        Just(DurationUnit::Months),
        Just(DurationUnit::Years),
    ];
    let region = prop_oneof![
        Just(RegionType::Country),
        Just(RegionType::City),
        Just(RegionType::Custom)
    ];
    let relation = prop_oneof![
        Just(RelationshipType::Spouse),
        Just(RelationshipType::ParentChild),
        Just(RelationshipType::Employment),
    ];
    prop_oneof![
        (op(), small_u32()).prop_map(|(operator, value)| Condition::Age { operator, value }),
        (
            op(),
            prop_oneof![
                Just(0u64),
                Just(5000),
                Just(u64::from(u32::MAX) + 1),
                Just(u64::MAX)
            ]
        )
            .prop_map(|(operator, value)| Condition::Income { operator, value }),
        key().prop_map(|key| Condition::HasAttribute { key }),
        (key(), value()).prop_map(|(key, value)| Condition::AttributeEquals { key, value }),
        (proptest::option::of(date()), proptest::option::of(date()))
            .prop_map(|(start, end)| Condition::DateRange { start, end }),
        (region, pick(&["tokyo", "osaka", "x-1", ""])).prop_map(|(region_type, id)| {
            Condition::Geographic {
                region_type,
                region_id: id.to_string(),
            }
        }),
        (relation, proptest::option::of(pick(&["tokyo", "x-1"]))).prop_map(|(t, id)| {
            Condition::EntityRelationship {
                relationship_type: t,
                target_entity_id: id.map(str::to_string),
            }
        }),
        (op(), small_u32())
            .prop_map(|(operator, months)| Condition::ResidencyDuration { operator, months }),
        (op(), small_u32(), unit).prop_map(|(operator, value, unit)| Condition::Duration {
            operator,
            value,
            unit
        }),
        (op(), small_u32(), pick(&["tax", "own", "none"])).prop_map(|(operator, value, c)| {
            Condition::Percentage {
                operator,
                value,
                context: c.to_string(),
            }
        }),
        (
            key(),
            proptest::collection::vec(value(), 0..3),
            any::<bool>()
        )
            .prop_map(|(attribute, values, negated)| Condition::SetMembership {
                attribute,
                values,
                negated
            }),
        (key(), pick(PATTERNS), any::<bool>()).prop_map(|(attribute, p, negated)| {
            Condition::Pattern {
                attribute,
                pattern: p.to_string(),
                negated,
            }
        }),
        (pick(FORMULAS), op(), number()).prop_map(|(f, operator, value)| {
            Condition::Calculation {
                formula: f.to_string(),
                operator,
                value,
            }
        }),
        (
            proptest::collection::vec((key(), number()), 0..3),
            op(),
            number()
        )
            .prop_map(|(attributes, operator, value)| Condition::Threshold {
                attributes,
                operator,
                value
            }),
        (
            key(),
            proptest::collection::vec((number(), number()), 0..4),
            number()
        )
            .prop_map(|(attribute, membership_points, min_membership)| {
                Condition::Fuzzy {
                    attribute,
                    membership_points,
                    min_membership,
                }
            }),
        (
            number(),
            prop_oneof![Just(0i64), Just(1_700_000_000), Just(i64::MIN)],
            prop_oneof![
                Just(0.0),
                Just(-0.0),
                Just(0.05),
                Just(1e-20),
                Just(f64::NAN)
            ],
            op(),
            number()
        )
            .prop_map(
                |(base_value, reference_time, rate, operator, target_value)| {
                    Condition::Temporal {
                        base_value,
                        reference_time,
                        rate,
                        operator,
                        target_value,
                    }
                }
            ),
        pick(&["judgment", "good cause"]).prop_map(|d| Condition::Custom {
            description: d.to_string()
        }),
    ]
    .boxed()
}

pub fn condition() -> BoxedStrategy<Condition> {
    leaf()
        .prop_recursive(4, 24, 4, |inner| {
            prop_oneof![
                (inner.clone(), inner.clone())
                    .prop_map(|(l, r)| Condition::And(Box::new(l), Box::new(r))),
                (inner.clone(), inner.clone())
                    .prop_map(|(l, r)| Condition::Or(Box::new(l), Box::new(r))),
                inner.clone().prop_map(|c| Condition::Not(Box::new(c))),
                (
                    proptest::collection::vec((number(), inner.clone()), 0..4),
                    number()
                )
                    .prop_map(|(ws, threshold)| Condition::Composite {
                        conditions: ws.into_iter().map(|(w, c)| (w, Box::new(c))).collect(),
                        threshold,
                    }),
                (
                    inner,
                    prop_oneof![Just(0.0), Just(0.3), Just(1.0), Just(1.5), Just(f64::NAN)],
                    prop_oneof![Just(0.0), Just(0.3), Just(0.5), Just(1.0), Just(-0.1)]
                )
                    .prop_map(|(c, probability, threshold)| {
                        Condition::Probabilistic {
                            condition: Box::new(c),
                            probability,
                            threshold,
                        }
                    }),
            ]
        })
        .boxed()
}

pub fn case() -> impl Strategy<Value = HashMap<String, String>> {
    proptest::collection::vec((key(), value()), 0..10).prop_map(|kv| kv.into_iter().collect())
}

pub fn statute() -> impl Strategy<Value = Statute> {
    (
        proptest::collection::vec(condition(), 0..3),
        proptest::collection::vec(condition(), 0..2),
        proptest::option::of(date()),
        proptest::option::of(date()),
        any::<u8>(),
    )
        .prop_map(|(pre, exc, effective, expiry, n)| {
            let mut s = Statute::new(
                format!("s-{n}"),
                "generated",
                Effect::new(EffectType::Grant, "benefit"),
            );
            s.preconditions = pre;
            s.exceptions = exc
                .into_iter()
                .enumerate()
                .map(|(i, condition)| StatuteException {
                    id: format!("e{i}"),
                    description: "generated".to_string(),
                    condition,
                })
                .collect();
            s.temporal_validity = TemporalValidity {
                effective_date: effective,
                expiry_date: expiry,
                enacted_at: None,
                amended_at: None,
            };
            s
        })
}

/// A context whose accessors are independent of one another: nothing ties
/// `get_age` to the attribute `age`.
pub struct FreeContext {
    pub seed: u64,
    pub attributes: HashMap<String, String>,
}

impl FreeContext {
    fn roll(&self, what: &str) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ self.seed;
        for b in what.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^ (h >> 29)
    }
}

impl EvaluationContext for FreeContext {
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.attributes.get(key).cloned()
    }
    fn get_age(&self) -> Option<u32> {
        let r = self.roll("age");
        [None, Some(0), Some(17), Some(18), Some(u32::MAX)][(r % 5) as usize]
    }
    fn get_income(&self) -> Option<u64> {
        let r = self.roll("income");
        [None, Some(0), Some(5000), Some(u64::MAX)][(r % 4) as usize]
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        let r = self.roll("date");
        [
            None,
            NaiveDate::from_ymd_opt(2020, 1, 1),
            NaiveDate::from_ymd_opt(2024, 2, 29),
            Some(NaiveDate::MAX),
        ][(r % 4) as usize]
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        let r = self.roll("ts");
        [None, Some(0), Some(1_700_000_000), Some(i64::MAX)][(r % 4) as usize]
    }
    fn check_geographic(&self, t: RegionType, id: &str) -> bool {
        self.try_check_geographic(t, id) == Some(true)
    }
    fn check_relationship(&self, t: RelationshipType, target: Option<&str>) -> bool {
        self.try_check_relationship(t, target) == Some(true)
    }
    fn try_check_geographic(&self, t: RegionType, id: &str) -> Option<bool> {
        [None, Some(true), Some(false)][(self.roll(&format!("geo{t:?}{id}")) % 3) as usize]
    }
    fn try_check_relationship(&self, t: RelationshipType, target: Option<&str>) -> Option<bool> {
        [None, Some(true), Some(false)][(self.roll(&format!("rel{t:?}{target:?}")) % 3) as usize]
    }
    fn get_residency_months(&self) -> Option<u32> {
        [None, Some(0), Some(18)][(self.roll("res") % 3) as usize]
    }
    fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
        [None, Some(1), Some(65)][(self.roll(&format!("dur{unit:?}")) % 3) as usize]
    }
    fn get_percentage(&self, context: &str) -> Option<u32> {
        [None, Some(0), Some(17), Some(100)][(self.roll(&format!("pct{context}")) % 4) as usize]
    }
    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.try_evaluate_formula(formula).ok()
    }
    fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
        let r = self.roll(&format!("f{formula}"));
        match r % 4 {
            0 => Err("no value".to_string()),
            _ => Ok(NUMBERS[((r >> 8) % NUMBERS.len() as u64) as usize]),
        }
    }
}
