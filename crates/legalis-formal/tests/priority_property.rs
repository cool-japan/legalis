//! Properties of priority resolution on generated statutes: the solver
//! loop and the enumeration agree, the order of the statutes does not
//! matter (nothing is decided arbitrarily), the comparisons follow the
//! three principles in order, and a best resolution keeps no two opposed
//! statutes.
#![cfg(feature = "smt")]

use std::collections::HashMap;

use legalis_core::{
    AttributeBasedContext, Condition, ConflictReason, ConflictResolution, Effect, EffectType,
    NaiveDate, Statute, StatuteConflictAnalyzer, TemporalValidity,
};
use legalis_formal::smt::SmtEngine;
use legalis_formal::smt::priority::{
    Fate, Optimality, Principle, PriorityOptions, PriorityResolver, Resolution,
};
use proptest::prelude::*;

#[derive(Debug, Clone)]
struct Shape {
    effect: u8,
    what: u8,
    level: u8,
    conditions: u8,
    year: Option<u8>,
    applies: bool,
}

fn shape() -> impl Strategy<Value = Shape> {
    (
        0u8..4,
        0u8..2,
        0u8..3,
        0u8..3,
        proptest::option::of(0u8..3),
        proptest::bool::weighted(0.85),
    )
        .prop_map(|(effect, what, level, conditions, year, applies)| Shape {
            effect,
            what,
            level,
            conditions,
            year,
            applies,
        })
}

fn build(i: usize, s: &Shape) -> Statute {
    let effect = match s.effect {
        0 => EffectType::Grant,
        1 => EffectType::Revoke,
        2 => EffectType::Obligation,
        _ => EffectType::Prohibition,
    };
    let mut statute = Statute::new(
        format!("s{i}"),
        format!("s{i}"),
        Effect::new(effect, format!("w{}", s.what)),
    );
    statute = match s.level {
        0 => statute.with_jurisdiction("Local"),
        1 => statute.with_jurisdiction("State-X"),
        _ => statute.with_jurisdiction("Federal"),
    };
    for c in 0..s.conditions {
        statute = statute.with_precondition(Condition::has_attribute(format!("c{c}")));
    }
    if !s.applies {
        statute = statute.with_precondition(Condition::has_attribute("absent"));
    }
    if let Some(y) = s.year {
        let day = NaiveDate::from_ymd_opt(2000 + i32::from(y), 1, 1).unwrap_or_default();
        statute = statute.with_temporal_validity(TemporalValidity::new().with_effective_date(day));
    }
    statute
}

fn case() -> AttributeBasedContext {
    AttributeBasedContext::new(HashMap::from([
        ("c0".to_string(), "1".to_string()),
        ("c1".to_string(), "1".to_string()),
        ("current_date".to_string(), "2010-01-01".to_string()),
    ]))
}

/// A fate with statute positions replaced by ids.
fn by_id(f: &Fate, ids: &[String]) -> String {
    let id = |i: &usize| ids.get(*i).cloned().unwrap_or_default();
    let ids_of = |v: &[usize]| {
        let mut out: Vec<String> = v.iter().map(id).collect();
        out.sort();
        out
    };
    match f {
        Fate::Prevails => "prevails".to_string(),
        Fate::Yields(y) => {
            let mut out: Vec<String> = y
                .iter()
                .map(|y| format!("{}:{:?}:{}", id(&y.to()), y.principle(), y.settled()))
                .collect();
            out.sort();
            format!("yields {out:?}")
        }
        Fate::SetAsideByCount { tied_with } => format!("count {:?}", ids_of(tied_with)),
        Fate::PrevailsByCount { set_aside } => format!("prevails by count {:?}", ids_of(set_aside)),
        Fate::Unresolved {
            tied_with,
            undecided_above,
        } => format!(
            "unresolved {:?} {:?}",
            ids_of(tied_with),
            ids_of(undecided_above)
        ),
        Fate::Unordered { .. } => "unordered".to_string(),
        other => format!("{other:?}"),
    }
}

fn fates(r: &Resolution, ids: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = r
        .fates()
        .iter()
        .map(|(s, f)| (ids.get(*s).cloned().unwrap_or_default(), by_id(f, ids)))
        .collect();
    out.sort();
    out
}

fn resolved(statutes: &[Statute], options: &PriorityOptions) -> Result<Resolution, TestCaseError> {
    let resolver = PriorityResolver::new(statutes, SmtEngine::default())
        .map_err(|e| TestCaseError::fail(e.to_string()))?;
    let answer = resolver
        .resolve_case(&case(), options)
        .map_err(|e| TestCaseError::fail(e.to_string()))?;
    answer
        .resolution()
        .cloned()
        .ok_or_else(|| TestCaseError::fail(format!("{:?}", answer.outcome())))
}

/// The pairwise order, written out independently: rank, then the number
/// of conditions, then the effective year (both known and different).
fn expected(a: &Shape, b: &Shape) -> Option<(bool, Principle)> {
    if a.level != b.level {
        return Some((a.level > b.level, Principle::Superior));
    }
    let (ca, cb) = (
        a.conditions + u8::from(!a.applies),
        b.conditions + u8::from(!b.applies),
    );
    if ca != cb {
        return Some((ca > cb, Principle::Specialis));
    }
    match (a.year, b.year) {
        (Some(x), Some(y)) if x != y => Some((x > y, Principle::Posterior)),
        _ => None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn resolution_is_principled_and_order_free(shapes in proptest::collection::vec(shape(), 2..7)) {
        let statutes: Vec<Statute> = shapes.iter().enumerate().map(|(i, s)| build(i, s)).collect();
        let ids: Vec<String> = statutes.iter().map(|s| s.id.clone()).collect();
        let checked = resolved(&statutes, &PriorityOptions::default())?;
        let solver_only = resolved(&statutes, &PriorityOptions::default().with_max_enumerated(0))?;
        // The solver loop alone finds what the cross-checked run finds.
        prop_assert_eq!(fates(&checked, &ids), fates(&solver_only, &ids));
        prop_assert!(checked.components().iter().all(|c| c.optimality() == Some(Optimality::Enumerated)
            || c.optimality().is_none()));
        // The order of the statutes does not matter.
        let mut reversed = statutes.clone();
        reversed.reverse();
        let rids: Vec<String> = reversed.iter().map(|s| s.id.clone()).collect();
        let back = resolved(&reversed, &PriorityOptions::default())?;
        prop_assert_eq!(fates(&checked, &ids), fates(&back, &rids));
        // The comparisons follow the principles in order.
        for c in checked.comparisons() {
            let (a, b) = (&shapes[c.first()], &shapes[c.second()]);
            let want = expected(a, b).map(|(first_wins, p)| {
                (if first_wins { c.first() } else { c.second() }, p)
            });
            prop_assert_eq!(c.winner(), want);
        }
        // Where exactly one principle tells two statutes apart, the
        // heuristic resolver of legalis-core names the same winner by the
        // same principle (it only tries them in another order).
        for c in checked.comparisons() {
            let (a, b) = (&shapes[c.first()], &shapes[c.second()]);
            let levels = a.level != b.level;
            let counts = a.conditions != b.conditions;
            let years = matches!((a.year, b.year), (Some(x), Some(y)) if x != y);
            let reason = match (levels, counts, years) {
                (true, false, false) => ConflictReason::Hierarchy,
                (false, true, false) => ConflictReason::Specificity,
                (false, false, true) => ConflictReason::TemporalPrecedence,
                _ => continue,
            };
            let heuristic = StatuteConflictAnalyzer::resolve(&statutes[c.first()], &statutes[c.second()]);
            let want = match c.winner() {
                Some((w, _)) if w == c.first() => ConflictResolution::FirstPrevails(reason),
                _ => ConflictResolution::SecondPrevails(reason),
            };
            prop_assert_eq!(heuristic, want);
        }
        // A best resolution keeps no two opposed statutes, and every
        // statute that yields yields to one of higher priority.
        for comp in checked.components() {
            for c in checked.comparisons() {
                prop_assert!(!(comp.kept().contains(&c.first()) && comp.kept().contains(&c.second())));
            }
        }
        for (s, ys) in checked.yielding() {
            for y in ys {
                let c = checked.comparisons().iter().find(|c| {
                    (c.first(), c.second()) == (s.min(y.to()), s.max(y.to()))
                });
                prop_assert_eq!(c.and_then(|c| c.winner()), Some((y.to(), y.principle())));
            }
        }
    }
}
