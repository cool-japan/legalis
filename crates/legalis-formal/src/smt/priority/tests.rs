//! The loop against enumeration, and the strata.

use proptest::prelude::*;

use crate::smt::{SmtEngine, SmtLimits};

use super::answer::Fate;
use super::answer::Principle;
use super::enumerate::exhaust;
use super::order::strata;
use super::resolver::fate;
use super::stratified::{Budget, Component, Halt, optimise};

fn component(rules: usize, edges: Vec<(usize, usize)>, levels: &[usize]) -> Component {
    let top = levels.iter().copied().max().unwrap_or(0);
    let strata = (0..=top)
        .map(|l| {
            (0..rules)
                .filter(|r| levels.get(*r) == Some(&l))
                .collect::<Vec<_>>()
        })
        .filter(|s| !s.is_empty())
        .collect();
    Component {
        rules,
        edges,
        strata,
    }
}

fn arbitrary_component() -> impl Strategy<Value = Component> {
    (2usize..=7).prop_flat_map(|n| {
        let pairs: Vec<(usize, usize)> = (0..n)
            .flat_map(|a| ((a + 1)..n).map(move |b| (a, b)))
            .collect();
        let m = pairs.len();
        (
            Just(n),
            proptest::collection::vec(any::<bool>(), m),
            proptest::collection::vec(0usize..3, n),
        )
            .prop_map(move |(n, pick, levels)| {
                let edges = pairs
                    .iter()
                    .zip(&pick)
                    .filter(|(_, p)| **p)
                    .map(|(e, _)| *e)
                    .collect();
                component(n, edges, &levels)
            })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// The solver loop finds what enumeration finds: the best counts per
    /// stratum, and which choices every best set makes; its best set is
    /// one of the best sets.
    #[test]
    fn the_loop_agrees_with_enumeration(c in arbitrary_component()) {
        let engine = SmtEngine::default();
        let mut budget = Budget::new(10_000);
        let found = optimise(&engine, &c, &mut budget);
        let Ok(found) = found else {
            return Err(TestCaseError::fail(format!("{found:?}")));
        };
        let Some(ex) = exhaust(&c, 20) else {
            return Err(TestCaseError::fail("not enumerated"));
        };
        prop_assert_eq!(&found.best, &ex.best);
        prop_assert_eq!(&found.forced, &ex.forced);
        for (a, b) in &c.edges {
            prop_assert!(!(found.kept[*a] && found.kept[*b]));
        }
        for (k, s) in c.strata.iter().enumerate() {
            prop_assert_eq!(s.iter().filter(|r| found.kept[**r]).count(), found.best[k]);
        }
    }
}

#[test]
fn a_missing_engine_slot_stops_the_loop_at_the_top_stratum() {
    let engine = SmtEngine::new(SmtLimits::default().with_max_abandoned(0));
    let c = component(2, vec![(0, 1)], &[0, 1]);
    let mut budget = Budget::new(100);
    let halt = optimise(&engine, &c, &mut budget);
    assert!(
        matches!(
            halt,
            Err(Halt::Stratum {
                stratum: 0,
                lower: 0,
                upper: 1,
                ..
            })
        ),
        "{halt:?}"
    );
}

#[test]
fn the_budget_is_honoured() {
    let c = component(3, vec![(0, 1), (1, 2)], &[0, 0, 0]);
    let mut budget = Budget::new(1);
    let halt = optimise(&SmtEngine::default(), &c, &mut budget);
    assert!(matches!(halt, Err(Halt::Stratum { .. })), "{halt:?}");
    assert_eq!(budget.used(), 1);
}

#[test]
fn strata_follow_the_precedence() {
    // 0 over 1 over 2, 2 tied with 3.
    let pairs = vec![
        (0, 1, Some((0, Principle::Superior))),
        (1, 2, Some((1, Principle::Posterior))),
        (2, 3, None),
    ];
    let s = strata(&[10, 11, 12, 13], &pairs);
    assert_eq!(s, Ok(vec![vec![0], vec![1], vec![2, 3]]));
}

#[test]
fn a_circle_or_a_tie_across_an_order_has_no_strata() {
    let circle = vec![
        (0, 1, Some((0, Principle::Specialis))),
        (1, 2, Some((1, Principle::Specialis))),
        (0, 2, Some((2, Principle::Specialis))),
    ];
    assert!(strata(&[0, 1, 2], &circle).is_err());
    let across = vec![
        (0, 1, None),
        (1, 2, None),
        (0, 2, Some((2, Principle::Posterior))),
    ];
    let err = strata(&[5, 6, 7], &across);
    assert!(
        err.as_ref()
            .is_err_and(|e| e.contains("statute 7 prevails over statute 5")),
        "{err:?}"
    );
}

#[test]
fn enumeration_of_a_triangle() {
    let c = component(3, vec![(0, 1), (1, 2), (0, 2)], &[0, 0, 0]);
    let ex = exhaust(&c, 20);
    assert_eq!(
        ex.map(|e| (e.best, e.forced)),
        Some((vec![1], vec![None, None, None]))
    );
}

#[test]
fn a_yield_to_an_unresolved_statute_is_not_settled() {
    // h1 and h2 tie at the top and oppose each other; both prevail over
    // l, which opposes both. Every best resolution sets l aside, but to
    // whichever of h1 and h2 it keeps.
    let pairs = vec![
        (0, 1, None),
        (0, 2, Some((0, Principle::Superior))),
        (1, 2, Some((1, Principle::Superior))),
    ];
    let layered = strata(&[0, 1, 2], &pairs);
    assert_eq!(layered, Ok(vec![vec![0, 1], vec![2]]));
    let c = Component {
        rules: 3,
        edges: vec![(0, 1), (0, 2), (1, 2)],
        strata: vec![vec![0, 1], vec![2]],
    };
    let found = optimise(&SmtEngine::default(), &c, &mut Budget::new(100));
    let Ok(found) = found else {
        panic!("{found:?}");
    };
    assert_eq!(found.forced, vec![None, None, Some(false)]);
    let Fate::Yields(to) = fate(2, &pairs, &found.forced, &[0, 1, 2]) else {
        panic!("not yielding");
    };
    assert_eq!(to.len(), 2);
    assert!(to.iter().all(|y| !y.settled()));
    assert!(matches!(
        fate(0, &pairs, &found.forced, &[0, 1, 2]),
        Fate::Unresolved { .. }
    ));
}
