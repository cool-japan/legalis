//! One formal reading.
//!
//! The exporters of this module still translate through their own
//! intermediate form (`ir::Lowering`); [`crate::formal::lower`] is the
//! reading every new back end uses. Until the exporters are re-based, this
//! test holds the two together: on generated statutes and cases, wherever
//! both readings are exact - the exporters' translation does not refuse
//! the condition, the specification needs no abstraction and the case is
//! inside its domain - "true" and "false" of the one are "holds" and
//! "fails" of the other. The ordinary evaluator is consulted only to say
//! which side is wrong when they differ.

use super::{
    Lowering, Strictness, TotalCtx, all_conditions, date, eval, pick, random_ctx, smt,
    solver_statutes, statutes,
};
use crate::applicability::{Applicability, assess};
use crate::formal::{self, FormalError};
use crate::sim_rng::SimRng;
use crate::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, RegionType, RelationshipType,
    Statute, StatuteException, TemporalValidity,
};
use std::collections::BTreeMap;

const KEYS: &[&str] = &["status", "name", "score", "hours", "weight", "absent"];
const TEXTS: &[&str] = &[
    "citizen", "resident", "visitor", "", "15", "15.0", "alice", "0",
];
const NUMBERS: &[f64] = &[
    -5.0,
    -3.0,
    0.0,
    0.7,
    15.0,
    40.0,
    3000.0,
    1e9,
    2e10,
    1.1e11,
    f64::NAN,
    f64::INFINITY,
];

fn operator(rng: &mut SimRng) -> ComparisonOp {
    use ComparisonOp::*;
    pick(
        rng,
        &[
            Equal,
            NotEqual,
            LessThan,
            LessOrEqual,
            GreaterThan,
            GreaterOrEqual,
        ],
    )
}

fn text(rng: &mut SimRng, pool: &[&str]) -> String {
    pick(rng, pool).to_string()
}

fn leaf(rng: &mut SimRng) -> Condition {
    let op = operator(rng);
    match rng.gen_index(17).unwrap_or(0) {
        0 => Condition::Age {
            operator: op,
            value: pick(rng, &[0, 17, 18, 19, 65, u32::MAX]),
        },
        1 => Condition::Income {
            operator: op,
            value: pick(rng, &[0, 29_999, 30_000, 30_001, 50_000, 1 << 53]),
        },
        2 => Condition::ResidencyDuration {
            operator: op,
            months: pick(rng, &[0, 5, 6, 7, 24]),
        },
        3 => Condition::Duration {
            operator: op,
            value: pick(rng, &[0, 1, 4, 5, 6, 365]),
            unit: pick(
                rng,
                &[
                    DurationUnit::Days,
                    DurationUnit::Weeks,
                    DurationUnit::Months,
                    DurationUnit::Years,
                ],
            ),
        },
        4 => Condition::Percentage {
            operator: op,
            value: pick(rng, &[0, 24, 25, 26, 100]),
            context: "ownership".to_string(),
        },
        5 => Condition::HasAttribute {
            key: text(rng, KEYS),
        },
        6 => Condition::AttributeEquals {
            key: text(rng, KEYS),
            value: text(rng, TEXTS),
        },
        7 => Condition::SetMembership {
            attribute: text(rng, KEYS),
            values: (0..rng.gen_index(4).unwrap_or(0))
                .map(|_| text(rng, TEXTS))
                .collect(),
            negated: rng.gen_bool(0.5).unwrap_or(false),
        },
        8 => Condition::Pattern {
            attribute: text(rng, &["name", "status", "absent"]),
            pattern: text(rng, &["ali", "mal", "bob", "x", "^al", "("]),
            negated: rng.gen_bool(0.5).unwrap_or(false),
        },
        9 => {
            let days = [
                None,
                Some(date(2020, 1, 1)),
                Some(date(2022, 6, 15)),
                Some(date(2024, 12, 31)),
            ];
            Condition::DateRange {
                start: pick(rng, &days),
                end: pick(rng, &days),
            }
        }
        10 => {
            let (region_type, region_id) = pick(
                rng,
                &[
                    (RegionType::Country, "JP"),
                    (RegionType::State, "CA"),
                    (RegionType::City, "nowhere"),
                ],
            );
            Condition::Geographic {
                region_type,
                region_id: region_id.to_string(),
            }
        }
        11 => {
            let (relationship_type, target) = pick(
                rng,
                &[
                    (RelationshipType::Spouse, None),
                    (RelationshipType::Employment, Some("acme")),
                    (RelationshipType::Employment, Some("nobody")),
                ],
            );
            Condition::EntityRelationship {
                relationship_type,
                target_entity_id: target.map(str::to_string),
            }
        }
        12 => Condition::Calculation {
            formula: text(rng, &["income * 0.1", "undefined here"]),
            operator: op,
            value: pick(rng, NUMBERS),
        },
        13 => {
            let one = |rng: &mut SimRng| {
                (
                    text(rng, &["score", "hours", "weight", "absent"]),
                    pick(rng, &[1.0, 0.5, 10.0, -2.0, 0.0]),
                )
            };
            Condition::Threshold {
                attributes: (0..rng.gen_index(3).unwrap_or(0))
                    .map(|_| one(rng))
                    .collect(),
                operator: op,
                value: pick(rng, NUMBERS),
            }
        }
        14 => Condition::Fuzzy {
            attribute: text(rng, &["score", "hours", "absent"]),
            membership_points: vec![(0.0, 0.0), (10.0, 0.5), (20.0, 1.0)],
            min_membership: pick(rng, &[0.0, 0.5, 0.7, 1.0, 1.5]),
        },
        15 => Condition::Temporal {
            base_value: 10.0,
            reference_time: 0,
            rate: pick(rng, &[0.0, 0.05]),
            operator: op,
            target_value: pick(rng, &[5.0, 10.0, 15.0]),
        },
        _ => Condition::Custom {
            description: "good cause".to_string(),
        },
    }
}

fn condition(rng: &mut SimRng, depth: u32) -> Condition {
    if depth == 0 || rng.gen_bool(0.35).unwrap_or(true) {
        return leaf(rng);
    }
    let next = depth - 1;
    match rng.gen_index(5).unwrap_or(0) {
        0 => Condition::And(
            Box::new(condition(rng, next)),
            Box::new(condition(rng, next)),
        ),
        1 => Condition::Or(
            Box::new(condition(rng, next)),
            Box::new(condition(rng, next)),
        ),
        2 => Condition::Not(Box::new(condition(rng, next))),
        3 => Condition::Composite {
            conditions: (0..rng.gen_index(4).unwrap_or(0))
                .map(|_| {
                    (
                        pick(rng, &[0.0, 0.1, 0.2, 0.3, 0.5, 1.0, -1.0]),
                        Box::new(condition(rng, next)),
                    )
                })
                .collect(),
            threshold: pick(rng, &[0.0, 0.3, 0.5, 0.7, 1.0, f64::NAN]),
        },
        _ => Condition::Probabilistic {
            condition: Box::new(condition(rng, next)),
            probability: pick(rng, &[0.0, 0.3, 0.8, 1.0, 1.5]),
            threshold: pick(rng, &[0.0, 0.5, 1.0]),
        },
    }
}

fn generated(rng: &mut SimRng, id: usize) -> Statute {
    let mut statute = Statute::new(
        format!("g-{id}"),
        "generated",
        Effect::new(EffectType::Grant, "benefit"),
    );
    for _ in 0..rng.gen_index(3).unwrap_or(0) {
        statute.preconditions.push(condition(rng, 3));
    }
    for i in 0..rng.gen_index(2).unwrap_or(0) {
        statute.exceptions.push(StatuteException::new(
            format!("e{i}"),
            "generated",
            condition(rng, 2),
        ));
    }
    if rng.gen_bool(0.3).unwrap_or(false) {
        statute.temporal_validity = TemporalValidity::new()
            .with_effective_date(date(2020, 1, 1))
            .with_expiry_date(date(2024, 12, 31));
    }
    statute
}

/// The exporters' reading takes for granted that every formula a
/// condition computes has a finite value in the case (the evaluator
/// reports an error where it has none, and so does the formal lowering).
/// This is the one place where it is not exact on the cases generated
/// here, so such cases are left out of the comparison - and counted.
fn formulas_have_values(c: &Condition, ctx: &TotalCtx) -> bool {
    let mut nested = Vec::new();
    all_conditions(c, &mut nested);
    nested.iter().all(|n| match n {
        Condition::Calculation { formula, .. } => {
            ctx.formulas.get(formula).is_some_and(|v| v.is_finite())
        }
        _ => true,
    })
}

/// What the exporters' reading says of `c` in `ctx`: (true, false), or
/// nothing where the translation refuses the condition.
fn exporters_reading(c: &Condition, ctx: &TotalCtx) -> Option<(bool, bool)> {
    let mut lowering = Lowering::new(smt::CAPS, Strictness::RejectOpaque);
    let tf = lowering.lower(c).ok()?;
    Some((eval(&tf.t, ctx), eval(&tf.f, ctx)))
}

#[test]
fn the_exporters_reading_and_the_formal_lowering_agree_where_both_are_exact() {
    let mut rng = SimRng::seed_from_u64(20_260);
    let mut all: Vec<Statute> = statutes().into_iter().chain(solver_statutes()).collect();
    for id in 0..400 {
        all.push(generated(&mut rng, id));
    }
    let contexts: Vec<TotalCtx> = (0..40).map(|_| random_ctx(&mut rng)).collect();
    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    let mut differences = Vec::new();
    for statute in &all {
        let one = std::slice::from_ref(statute);
        let lowered = match formal::lower(one) {
            Ok(l) => l,
            Err(e) => panic!("{}: lowering is total, yet {e}", statute.id),
        };
        let spec = lowered.spec();
        let exact = spec.abstractions().is_empty();
        let st = &spec.statutes()[0];
        let conditions: Vec<(&Condition, formal::ReadingId)> = statute
            .preconditions
            .iter()
            .zip(st.preconditions().iter().copied())
            .chain(
                statute
                    .exceptions
                    .iter()
                    .map(|e| &e.condition)
                    .zip(st.exceptions().iter().map(|e| e.reading())),
            )
            .collect();
        for ctx in &contexts {
            let assignment = match formal::from_context(spec, ctx) {
                Ok(a) => a,
                Err(FormalError::OutOfDomain { .. }) => {
                    *tally
                        .entry("case outside the domain of the specification")
                        .or_insert(0) += 1;
                    continue;
                }
                Err(e) => panic!("{}: {e}", statute.id),
            };
            let ev = match formal::eval(spec, &assignment) {
                Ok(ev) => ev,
                Err(e) => panic!("{}: {e}", statute.id),
            };
            for (c, reading) in &conditions {
                let pair = spec.pair(*reading).unwrap_or_default();
                let new = (ev.formula(pair.holds), ev.formula(pair.fails));
                let Some(old) = exporters_reading(c, ctx) else {
                    *tally
                        .entry("condition refused by the exporters")
                        .or_insert(0) += 1;
                    continue;
                };
                if !exact {
                    *tally
                        .entry("condition in a statute with abstractions")
                        .or_insert(0) += 1;
                    continue;
                }
                if !formulas_have_values(c, ctx) {
                    *tally
                        .entry("case in which a formula has no value")
                        .or_insert(0) += 1;
                    // Here the formal lowering follows the evaluator.
                    let engine = c.evaluate(ctx);
                    assert_eq!(
                        new,
                        (Some(engine == Ok(true)), Some(engine == Ok(false))),
                        "{c} in {ctx:?}"
                    );
                    continue;
                }
                let outcome = match old {
                    (true, false) => "compared: true",
                    (false, true) => "compared: false",
                    (false, false) => "compared: undetermined",
                    (true, true) => "compared: both (never)",
                };
                *tally.entry(outcome).or_insert(0) += 1;
                if new != (Some(old.0), Some(old.1)) {
                    differences.push(format!(
                        "{c}\n  exporters {old:?}, formal {new:?}, evaluator {:?}\n  in {ctx:?}",
                        c.evaluate(ctx)
                    ));
                }
            }
            // The statute as a whole.
            let mut lowering = Lowering::new(smt::CAPS, Strictness::RejectOpaque);
            let Ok(applies) = lowering.applies(statute) else {
                *tally.entry("statute refused by the exporters").or_insert(0) += 1;
                continue;
            };
            if !exact || !conditions.iter().all(|(c, _)| formulas_have_values(c, ctx)) {
                continue;
            }
            *tally.entry("compared: statute").or_insert(0) += 1;
            let old = eval(&applies, ctx);
            if ev.formula(st.applies()) != Some(old) {
                differences.push(format!(
                    "statute {}\n  exporters {old}, formal {:?}, evaluator {}\n  in {ctx:?}",
                    statute.id,
                    ev.formula(st.applies()),
                    assess(statute, ctx) == Applicability::Applies
                ));
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} differences, the first:\n{}\n{tally:#?}",
        differences.len(),
        differences
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    // The comparison is not empty: every outcome was compared many times.
    for outcome in [
        "compared: true",
        "compared: false",
        "compared: undetermined",
        "compared: statute",
    ] {
        assert!(
            tally.get(outcome).copied().unwrap_or(0) >= 500,
            "{tally:#?}"
        );
    }
    assert_eq!(tally.get("compared: both (never)"), None, "{tally:#?}");
}
