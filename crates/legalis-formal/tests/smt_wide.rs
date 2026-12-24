//! The wide encoding: an income (up to `u64::MAX`) is given to OxiZ in two
//! halves of 32 bits. A slip in it would show as a wrong "no case", which
//! is never replayed, so the answers are compared here with an oracle
//! computed independently: the incomes that satisfy a few comparisons,
//! decided by trying every point where the answer can change.

#![cfg(feature = "smt")]

use legalis_core::formal::{Truth, replay};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_formal::smt::{Finding, SmtChecker, SmtEngine};
use proptest::prelude::*;

const OPS: [ComparisonOp; 6] = [
    ComparisonOp::Equal,
    ComparisonOp::NotEqual,
    ComparisonOp::LessThan,
    ComparisonOp::LessOrEqual,
    ComparisonOp::GreaterThan,
    ComparisonOp::GreaterOrEqual,
];

/// Constants at the edges of the halves and of the range.
fn constant() -> impl Strategy<Value = u64> {
    let k = 1u64..4;
    prop_oneof![
        Just(0u64),
        Just(1u64),
        Just(u64::MAX),
        (0u64..3).prop_map(|j| u64::MAX - j),
        k.clone().prop_map(|k| k * (1u64 << 32) - 1),
        k.clone().prop_map(|k| k * (1u64 << 32)),
        k.prop_map(|k| k * (1u64 << 32) + 1),
        (0u64..3).prop_map(|j| (1u64 << 63) - 1 + j),
        (u64::from(u32::MAX) - 1..=u64::from(u32::MAX)).prop_map(|h| h << 32),
        ((1u64 << 32)..(1u64 << 33)),
    ]
}

fn holds(op: ComparisonOp, x: u64, c: u64) -> bool {
    match op {
        ComparisonOp::Equal => x == c,
        ComparisonOp::NotEqual => x != c,
        ComparisonOp::LessThan => x < c,
        ComparisonOp::LessOrEqual => x <= c,
        ComparisonOp::GreaterThan => x > c,
        ComparisonOp::GreaterOrEqual => x >= c,
    }
}

/// Some income that satisfies every comparison, if one exists. The set
/// of such incomes is a union of intervals whose ends are among 0,
/// `u64::MAX` and each constant and its neighbours, so trying those
/// points decides it.
fn oracle(tests: &[(ComparisonOp, u64)]) -> Option<u64> {
    let mut points = vec![0, u64::MAX];
    for (_, c) in tests {
        points.extend([c.saturating_sub(1), *c, c.saturating_add(1)]);
    }
    points
        .into_iter()
        .find(|x| tests.iter().all(|(op, c)| holds(*op, *x, *c)))
}

fn statute(tests: &[(ComparisonOp, u64)]) -> Statute {
    let mut s = Statute::new("wide", "wide", Effect::new(EffectType::Grant, "g"));
    for (op, c) in tests {
        s = s.with_precondition(Condition::income(*op, *c));
    }
    s
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn the_answer_is_the_oracle_s(
        tests in proptest::collection::vec((0usize..6, constant()), 1..4)
    ) {
        let tests: Vec<(ComparisonOp, u64)> =
            tests.into_iter().map(|(o, c)| (OPS[o], c)).collect();
        let s = [statute(&tests)];
        let checker = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
        let answer = checker.can_apply(0).expect("asks");
        match (oracle(&tests), answer.finding()) {
            (Some(_), Finding::Case(w)) => {
                prop_assert_eq!(&replay(&s, w.case())[0], &Truth::True);
            }
            (None, Finding::NoCase(_)) => {}
            (expected, found) => {
                prop_assert!(false, "{:?}: oracle {:?}, answer {:?}", tests, expected, found);
            }
        }
    }
}
