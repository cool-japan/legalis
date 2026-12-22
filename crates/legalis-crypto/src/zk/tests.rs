//! Tests of the statement layer: `prove` / `verify` over named attributes.
//!
//! The reference for "is this statement true" is the plain evaluator in
//! this file (`Model::holds`), written without any of the proving code.

use std::collections::BTreeMap;

use proptest::prelude::*;

use super::proof::{ProverMode, prove_internal};
use super::*;
use crate::error::Result;
use crate::rand::{DeterministicRng, SystemRandom};

fn rng(seed: u64) -> DeterministicRng {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    DeterministicRng::from_seed(bytes)
}

fn ctx() -> ProofContext {
    ProofContext::new("legalis/test/statement/v1", "JP-STATUTE-1").unwrap()
}

fn statement(predicate: Predicate) -> Statement {
    Statement::new(predicate, ctx()).unwrap()
}

fn witness(seed: u64, attributes: &[(&str, AttributeValue)]) -> Witness {
    let mut source = rng(seed);
    let mut witness = Witness::new();
    for (name, value) in attributes {
        witness
            .commit_with(&mut source, *name, value.clone())
            .unwrap();
    }
    witness
}

/// Proves and verifies; `Ok(proof)` when both succeed.
fn round_trip(seed: u64, statement: &Statement, witness: &Witness) -> Result<Proof> {
    let proof = prove_with(&mut rng(seed), statement, witness)?;
    verify(statement, &witness.commitments(), &proof)?;
    Ok(proof)
}

/// A plain model of a predicate, with its own evaluator.
#[derive(Clone, Debug)]
enum Model {
    Compare(String, Comparison, AttributeValue),
    Between(String, AttributeValue, AttributeValue),
    In(String, Vec<AttributeValue>),
    NotIn(String, Vec<AttributeValue>),
    CompareAttributes(String, Comparison, String),
    And(Vec<Model>),
    Or(Vec<Model>),
    Not(Box<Model>),
}

fn compare_integers(left: i128, op: Comparison, right: i128) -> bool {
    match op {
        Comparison::Equal => left == right,
        Comparison::NotEqual => left != right,
        Comparison::Less => left < right,
        Comparison::LessOrEqual => left <= right,
        Comparison::Greater => left > right,
        Comparison::GreaterOrEqual => left >= right,
    }
}

fn as_integer(value: &AttributeValue) -> i128 {
    match value {
        AttributeValue::Unsigned(n) => i128::from(*n),
        AttributeValue::Signed(n) | AttributeValue::Date(n) => i128::from(*n),
        AttributeValue::Amount { minor_units, .. } => i128::from(*minor_units),
        other => panic!("{other:?} has no order"),
    }
}

impl Model {
    fn holds(&self, values: &BTreeMap<String, AttributeValue>) -> bool {
        match self {
            Self::Compare(name, op, constant) => match op {
                Comparison::Equal => &values[name] == constant,
                Comparison::NotEqual => &values[name] != constant,
                _ => compare_integers(as_integer(&values[name]), *op, as_integer(constant)),
            },
            Self::Between(name, low, high) => {
                let x = as_integer(&values[name]);
                as_integer(low) <= x && x <= as_integer(high)
            }
            Self::In(name, set) => set.contains(&values[name]),
            Self::NotIn(name, set) => !set.contains(&values[name]),
            Self::CompareAttributes(left, op, right) => match op {
                Comparison::Equal => values[left] == values[right],
                Comparison::NotEqual => values[left] != values[right],
                _ => compare_integers(as_integer(&values[left]), *op, as_integer(&values[right])),
            },
            Self::And(children) => children.iter().all(|c| c.holds(values)),
            Self::Or(children) => children.iter().any(|c| c.holds(values)),
            Self::Not(child) => !child.holds(values),
        }
    }

    fn predicate(&self) -> Predicate {
        match self {
            Self::Compare(name, op, constant) => Predicate::compare(name, *op, constant.clone()),
            Self::Between(name, low, high) => Predicate::between(name, low.clone(), high.clone()),
            Self::In(name, set) => Predicate::is_in(name, set.clone()),
            Self::NotIn(name, set) => Predicate::not_in(name, set.clone()),
            Self::CompareAttributes(left, op, right) => {
                Predicate::compare_attributes(left, *op, right)
            }
            Self::And(children) => Predicate::all(children.iter().map(Self::predicate)),
            Self::Or(children) => Predicate::any(children.iter().map(Self::predicate)),
            Self::Not(child) => child.predicate().negate(),
        }
    }
}

const ALL_OPS: [Comparison; 6] = [
    Comparison::Equal,
    Comparison::NotEqual,
    Comparison::Less,
    Comparison::LessOrEqual,
    Comparison::Greater,
    Comparison::GreaterOrEqual,
];

/// Checks that the prover succeeds exactly when the model says the
/// statement holds, and that what it produces verifies.
fn check(seed: u64, model: &Model, values: &[(&str, AttributeValue)]) -> bool {
    let map: BTreeMap<String, AttributeValue> = values
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    let expected = model.holds(&map);
    let statement = statement(model.predicate());
    let witness = witness(seed, values);
    match round_trip(seed + 1, &statement, &witness) {
        Ok(_) => assert!(expected, "proved a false statement: {model:?} with {map:?}"),
        Err(error) => {
            assert!(
                error.is_not_satisfied(),
                "{error} for {model:?} with {map:?}"
            );
            assert!(
                !expected,
                "refused a true statement: {model:?} with {map:?}"
            );
        }
    }
    expected
}

// ------------------------------------------------- completeness, boundaries

#[test]
fn unsigned_comparisons_on_every_boundary() {
    let mut seed = 0;
    let mut proven = 0;
    for bound in [0u64, 18, u64::MAX] {
        let mut values = vec![0u64, 1, u64::MAX - 1, u64::MAX];
        values.extend([bound.saturating_sub(1), bound, bound.saturating_add(1)]);
        values.sort_unstable();
        values.dedup();
        for value in values {
            for op in ALL_OPS {
                seed += 2;
                let model = Model::Compare("n".into(), op, bound.into());
                proven += usize::from(check(seed, &model, &[("n", value.into())]));
            }
        }
    }
    assert!(proven > 30);
}

#[test]
fn signed_comparisons_on_every_boundary() {
    let mut seed = 1000;
    let mut proven = 0;
    for bound in [i64::MIN, -5, 0, i64::MAX] {
        let mut values = vec![i64::MIN, -1, 0, i64::MAX];
        values.extend([bound.saturating_sub(1), bound, bound.saturating_add(1)]);
        values.sort_unstable();
        values.dedup();
        for value in values {
            for op in ALL_OPS {
                seed += 2;
                let model = Model::Compare("n".into(), op, bound.into());
                proven += usize::from(check(seed, &model, &[("n", value.into())]));
            }
        }
    }
    assert!(proven > 40);
}

#[test]
fn amounts_and_dates_compare_as_signed_integers() {
    let amount = |minor_units: i64| AttributeValue::Amount {
        minor_units,
        scale: 2,
    };
    let mut seed = 2000;
    for (value, bound) in [
        (-1250i64, 0i64),
        (0, 0),
        (300_000_000, 299_999_999),
        (-1, -2),
    ] {
        for op in ALL_OPS {
            seed += 2;
            let model = Model::Compare("income".into(), op, amount(bound));
            check(seed, &model, &[("income", amount(value))]);
        }
    }
    // Born on or before 2008-12-22: at least 18 on 2026-12-22.
    let cutoff = AttributeValue::date(2008, 12, 22).unwrap();
    for (born, adult) in [
        (AttributeValue::date(2008, 12, 21).unwrap(), true),
        (AttributeValue::date(2008, 12, 22).unwrap(), true),
        (AttributeValue::date(2008, 12, 23).unwrap(), false),
        (AttributeValue::date(1931, 5, 1).unwrap(), true),
        (AttributeValue::date(1, 1, 1).unwrap(), true),
    ] {
        seed += 2;
        let model = Model::Compare("born".into(), Comparison::LessOrEqual, cutoff.clone());
        assert_eq!(check(seed, &model, &[("born", born)]), adult);
    }
}

#[test]
fn intervals_on_every_boundary() {
    let mut seed = 3000;
    let cases: Vec<(AttributeValue, AttributeValue, Vec<AttributeValue>)> = vec![
        (
            18u64.into(),
            65u64.into(),
            [0u64, 17, 18, 19, 64, 65, 66, u64::MAX]
                .map(Into::into)
                .to_vec(),
        ),
        (
            0u64.into(),
            u64::MAX.into(),
            [0u64, 1, u64::MAX].map(Into::into).to_vec(),
        ),
        (
            7u64.into(),
            7u64.into(),
            [6u64, 7, 8].map(Into::into).to_vec(),
        ),
        (
            (-5i64).into(),
            5i64.into(),
            [i64::MIN, -6, -5, 0, 5, 6, i64::MAX]
                .map(Into::into)
                .to_vec(),
        ),
        (
            i64::MIN.into(),
            i64::MAX.into(),
            [i64::MIN, 0, i64::MAX].map(Into::into).to_vec(),
        ),
        // An empty interval never holds.
        (9u64.into(), 8u64.into(), [8u64, 9].map(Into::into).to_vec()),
    ];
    for (low, high, values) in cases {
        for value in values {
            seed += 2;
            let model = Model::Between("n".into(), low.clone(), high.clone());
            check(seed, &model, &[("n", value.clone())]);
            seed += 2;
            check(seed, &Model::Not(Box::new(model)), &[("n", value)]);
        }
    }
}

#[test]
fn equality_and_membership_for_every_kind() {
    let mut seed = 4000;
    let values: Vec<(AttributeValue, AttributeValue)> = vec![
        (true.into(), false.into()),
        ("JP".into(), "US".into()),
        ("".into(), " ".into()),
        (5u64.into(), 6u64.into()),
        ((-5i64).into(), 5i64.into()),
        (AttributeValue::Date(-1), AttributeValue::Date(1)),
    ];
    for (value, other) in values {
        for model in [
            Model::Compare("a".into(), Comparison::Equal, value.clone()),
            Model::Compare("a".into(), Comparison::Equal, other.clone()),
            Model::Compare("a".into(), Comparison::NotEqual, value.clone()),
            Model::Compare("a".into(), Comparison::NotEqual, other.clone()),
            Model::In("a".into(), vec![other.clone(), value.clone()]),
            Model::In("a".into(), vec![other.clone()]),
            Model::NotIn("a".into(), vec![other.clone()]),
            Model::NotIn("a".into(), vec![other.clone(), value.clone()]),
        ] {
            seed += 2;
            check(seed, &model, &[("a", value.clone())]);
            seed += 2;
            check(seed, &Model::Not(Box::new(model)), &[("a", value.clone())]);
        }
    }
}

#[test]
fn comparisons_between_two_committed_attributes() {
    let mut seed = 5000;
    let pairs: Vec<(AttributeValue, AttributeValue)> = vec![
        (5u64.into(), 5u64.into()),
        (5u64.into(), 6u64.into()),
        (6u64.into(), 5u64.into()),
        (0u64.into(), u64::MAX.into()),
        (u64::MAX.into(), 0u64.into()),
        (u64::MAX.into(), u64::MAX.into()),
        (i64::MIN.into(), i64::MAX.into()),
        (i64::MAX.into(), i64::MIN.into()),
        ((-1i64).into(), 0i64.into()),
        ((-1i64).into(), (-1i64).into()),
        (AttributeValue::Date(100), AttributeValue::Date(99)),
    ];
    for (left, right) in pairs {
        for op in ALL_OPS {
            seed += 2;
            let model = Model::CompareAttributes("a".into(), op, "b".into());
            check(seed, &model, &[("a", left.clone()), ("b", right.clone())]);
        }
    }
    // Equality of text attributes, and an attribute against itself.
    for op in [Comparison::Equal, Comparison::NotEqual] {
        seed += 2;
        let model = Model::CompareAttributes("a".into(), op, "b".into());
        check(seed, &model, &[("a", "x".into()), ("b", "x".into())]);
        check(seed, &model, &[("a", "x".into()), ("b", "y".into())]);
    }
    for op in ALL_OPS {
        seed += 2;
        let model = Model::CompareAttributes("a".into(), op, "a".into());
        check(seed, &model, &[("a", 9u64.into())]);
    }
}

#[test]
fn conjunctions_disjunctions_and_negations() {
    let values: [(&str, AttributeValue); 4] = [
        ("age", 34u64.into()),
        (
            "income",
            AttributeValue::Amount {
                minor_units: 2_400_000,
                scale: 0,
            },
        ),
        ("country", "JP".into()),
        ("resident", true.into()),
    ];
    let adult = Model::Compare("age".into(), Comparison::GreaterOrEqual, 18u64.into());
    let senior = Model::Compare("age".into(), Comparison::GreaterOrEqual, 65u64.into());
    let low_income = Model::Compare(
        "income".into(),
        Comparison::Less,
        AttributeValue::Amount {
            minor_units: 3_000_000,
            scale: 0,
        },
    );
    let abroad = Model::NotIn("country".into(), vec!["JP".into()]);
    let resident = Model::Compare("resident".into(), Comparison::Equal, true.into());
    let models = [
        Model::And(vec![adult.clone(), low_income.clone(), resident.clone()]),
        Model::And(vec![adult.clone(), senior.clone()]),
        Model::Or(vec![senior.clone(), low_income.clone()]),
        Model::Or(vec![senior.clone(), abroad.clone()]),
        Model::Or(vec![
            Model::And(vec![senior.clone(), resident.clone()]),
            Model::And(vec![adult.clone(), Model::Not(Box::new(abroad.clone()))]),
        ]),
        Model::Not(Box::new(Model::Or(vec![senior.clone(), abroad.clone()]))),
        Model::Not(Box::new(Model::And(vec![
            adult.clone(),
            low_income.clone(),
        ]))),
        Model::Not(Box::new(Model::Not(Box::new(adult.clone())))),
        Model::And(vec![Model::Or(vec![senior, abroad]), adult]),
    ];
    for (i, model) in models.iter().enumerate() {
        check(6000 + 2 * i as u64, model, &values);
    }
}

// ------------------------------------------------------------- soundness

/// A cheating prover's proof for `predicate`, or `None` when even the
/// cheating prover has nothing to send.
fn cheat(mode: ProverMode, statement: &Statement, witness: &Witness) -> Option<Proof> {
    prove_internal(&mut rng(99), statement, witness, None, mode).ok()
}

#[test]
fn cheating_provers_are_rejected() {
    let values: [(&str, AttributeValue); 4] = [
        ("age", 17u64.into()),
        ("balance", (-1i64).into()),
        ("country", "KP".into()),
        ("limit", 10u64.into()),
    ];
    let witness = witness(1, &values);
    let public = witness.commitments();
    let false_statements = [
        Predicate::at_least("age", 18u64),
        Predicate::greater_than("age", 17u64),
        Predicate::at_most("age", 16u64),
        Predicate::less_than("age", 17u64),
        Predicate::between("age", 18u64, 65u64),
        Predicate::between("age", 0u64, 16u64),
        Predicate::at_least("balance", 0i64),
        Predicate::between("balance", 0i64, i64::MAX),
        Predicate::equals("age", 18u64),
        Predicate::not_equals("age", 17u64),
        Predicate::is_in("country", ["JP", "US"]),
        Predicate::not_in("country", ["KP", "IR"]),
        Predicate::compare_attributes("age", Comparison::LessOrEqual, "limit"),
        Predicate::compare_attributes("limit", Comparison::Greater, "age"),
        Predicate::compare_attributes("age", Comparison::Equal, "limit"),
        Predicate::compare_attributes("age", Comparison::NotEqual, "age"),
        Predicate::compare_attributes("age", Comparison::Less, "age"),
        Predicate::at_least("age", 18u64).or(Predicate::is_in("country", ["JP"])),
        Predicate::at_most("age", 20u64).and(Predicate::at_least("age", 18u64)),
        Predicate::less_than("age", 0u64),
    ];
    for (i, predicate) in false_statements.into_iter().enumerate() {
        let statement = statement(predicate);
        assert!(
            prove_with(&mut rng(5), &statement, &witness)
                .unwrap_err()
                .is_not_satisfied(),
            "statement {i}"
        );
        for mode in [ProverMode::CheatLink, ProverMode::CheatRange] {
            if let Some(proof) = cheat(mode, &statement, &witness) {
                assert!(
                    verify(&statement, &public, &proof)
                        .unwrap_err()
                        .is_verification_failure(),
                    "statement {i}, {mode:?}"
                );
            }
        }
    }
    // The cheating provers are real provers: where every condition is
    // true they behave like the honest one and their proofs verify.
    let true_statements = [
        Predicate::at_most("age", 17u64),
        Predicate::less_than("balance", 0i64),
        Predicate::is_in("country", ["KP"]),
        Predicate::compare_attributes("age", Comparison::Greater, "limit"),
        Predicate::at_most("age", 17u64).and(Predicate::not_equals("country", "JP")),
    ];
    for predicate in true_statements {
        let statement = statement(predicate);
        for mode in [
            ProverMode::CheatLink,
            ProverMode::CheatRange,
            ProverMode::Honest,
        ] {
            let proof = cheat(mode, &statement, &witness).unwrap();
            verify(&statement, &public, &proof).unwrap();
        }
    }
    // They lie wherever a condition is false, even where an honest prover
    // would have taken another branch: the lie is caught there too.
    let mixed = statement(Predicate::at_least("age", 18u64).or(Predicate::equals("country", "KP")));
    verify(
        &mixed,
        &public,
        &cheat(ProverMode::Honest, &mixed, &witness).unwrap(),
    )
    .unwrap();
    for mode in [ProverMode::CheatLink, ProverMode::CheatRange] {
        let proof = cheat(mode, &mixed, &witness).unwrap();
        assert!(
            verify(&mixed, &public, &proof)
                .unwrap_err()
                .is_verification_failure()
        );
    }
}

/// The kind a verifier's attribute list declares is part of what is
/// proven, also where the kind changes nothing in the equations checked.
#[test]
fn a_proof_is_bound_to_the_declared_kind_of_every_attribute() {
    let relabel = |attributes: &CommittedAttributes, name: &str, kind: AttributeKind| {
        let mut out = CommittedAttributes::new();
        for (other, other_kind, commitment) in attributes.iter() {
            let kind = if other == name { kind } else { other_kind };
            out.insert(other, kind, *commitment).unwrap();
        }
        out
    };

    // Knowledge of an opening: the same equation for every kind.
    let w = witness(1, &[("a", 5u64.into())]);
    let knows = statement(Predicate::knows("a"));
    let proof = round_trip(2, &knows, &w).unwrap();
    for kind in [
        AttributeKind::Signed,
        AttributeKind::Date,
        AttributeKind::Text,
        AttributeKind::Amount { scale: 0 },
    ] {
        let relabelled = relabel(&w.commitments(), "a", kind);
        let error = verify(&knows, &relabelled, &proof).unwrap_err();
        assert!(error.is_verification_failure(), "{kind}: {error}");
    }

    // Two amounts compared with each other: the scale is in no equation.
    let amount = |minor_units: i64, scale: u8| AttributeValue::Amount { minor_units, scale };
    let w = witness(3, &[("paid", amount(1_050, 2)), ("owed", amount(2_000, 2))]);
    let less = statement(Predicate::compare_attributes(
        "paid",
        Comparison::Less,
        "owed",
    ));
    let proof = round_trip(4, &less, &w).unwrap();
    let both = relabel(
        &relabel(&w.commitments(), "paid", AttributeKind::Amount { scale: 3 }),
        "owed",
        AttributeKind::Amount { scale: 3 },
    );
    let error = verify(&less, &both, &proof).unwrap_err();
    assert!(error.is_verification_failure(), "{error}");
}

#[test]
fn a_proof_is_bound_to_everything_in_the_statement() {
    let witness = witness(
        1,
        &[
            ("age", 34u64.into()),
            ("years", 34u64.into()),
            ("limit", 40u64.into()),
            ("country", "JP".into()),
        ],
    );
    let public = witness.commitments();
    let predicate =
        Predicate::at_least("age", 18u64).and(Predicate::is_in("country", ["JP", "US"]));
    let statement = statement(predicate.clone());
    let proof = round_trip(2, &statement, &witness).unwrap();

    let rejected = |statement: &Statement, public: &CommittedAttributes| {
        let error = verify(statement, public, &proof).unwrap_err();
        assert!(error.is_verification_failure(), "{error}");
        error.to_string()
    };
    let with = |predicate: Predicate| Statement::new(predicate, ctx()).unwrap();
    let mut messages = vec![
        // Another bound, another operator.
        rejected(
            &with(Predicate::at_least("age", 19u64).and(Predicate::is_in("country", ["JP", "US"]))),
            &public,
        ),
        rejected(
            &with(Predicate::at_least("age", 17u64).and(Predicate::is_in("country", ["JP", "US"]))),
            &public,
        ),
        rejected(
            &with(
                Predicate::greater_than("age", 17u64)
                    .and(Predicate::is_in("country", ["JP", "US"])),
            ),
            &public,
        ),
        // Another attribute with the same value.
        rejected(
            &with(
                Predicate::at_least("years", 18u64).and(Predicate::is_in("country", ["JP", "US"])),
            ),
            &public,
        ),
        // Another set.
        rejected(
            &with(
                Predicate::at_least("age", 18u64)
                    .and(Predicate::is_in("country", ["JP", "US", "FR"])),
            ),
            &public,
        ),
        rejected(
            &with(Predicate::at_least("age", 18u64).and(Predicate::is_in("country", ["JP"]))),
            &public,
        ),
        // The same conditions in another order, or joined by OR.
        rejected(
            &with(Predicate::is_in("country", ["JP", "US"]).and(Predicate::at_least("age", 18u64))),
            &public,
        ),
        rejected(
            &with(Predicate::at_least("age", 18u64).or(Predicate::is_in("country", ["JP", "US"]))),
            &public,
        ),
        // Another context: domain, subject, nonce.
        rejected(
            &Statement::new(
                predicate.clone(),
                ProofContext::new("legalis/test/other/v1", "JP-STATUTE-1").unwrap(),
            )
            .unwrap(),
            &public,
        ),
        rejected(
            &Statement::new(
                predicate.clone(),
                ProofContext::new("legalis/test/statement/v1", "JP-STATUTE-2").unwrap(),
            )
            .unwrap(),
            &public,
        ),
        rejected(
            &Statement::new(predicate.clone(), ctx().with_nonce([1u8; 16]).unwrap()).unwrap(),
            &public,
        ),
    ];

    // Other commitments: a fresh commitment to the same value, the
    // commitment of another attribute under this name, another kind.
    let fresh = self::witness(7, &[("age", 34u64.into()), ("country", "JP".into())]);
    messages.push(rejected(&statement, &fresh.commitments()));
    let mut renamed = CommittedAttributes::new();
    renamed
        .insert(
            "age",
            AttributeKind::Unsigned,
            *public.get("years").unwrap().1,
        )
        .unwrap();
    renamed
        .insert(
            "country",
            AttributeKind::Text,
            *public.get("country").unwrap().1,
        )
        .unwrap();
    messages.push(rejected(&statement, &renamed));

    // Every failure reads the same.
    messages.dedup();
    assert_eq!(messages.len(), 1, "{messages:?}");

    // A nonce-bound proof is bound to that nonce.
    let fresh_statement = Statement::new(predicate, ctx().with_nonce([7u8; 32]).unwrap()).unwrap();
    let fresh_proof = round_trip(3, &fresh_statement, &witness).unwrap();
    assert!(verify(&statement, &public, &fresh_proof).is_err());
    let other_nonce = Statement::new(
        fresh_statement.predicate().clone(),
        ctx().with_nonce([8u8; 32]).unwrap(),
    )
    .unwrap();
    assert!(verify(&other_nonce, &public, &fresh_proof).is_err());

    // Swapped attributes in a comparison between attributes.
    let ordered = Statement::new(
        Predicate::compare_attributes("age", Comparison::LessOrEqual, "limit"),
        ctx(),
    )
    .unwrap();
    let ordered_proof = round_trip(4, &ordered, &witness).unwrap();
    let mut swapped = CommittedAttributes::new();
    swapped
        .insert(
            "age",
            AttributeKind::Unsigned,
            *public.get("limit").unwrap().1,
        )
        .unwrap();
    swapped
        .insert(
            "limit",
            AttributeKind::Unsigned,
            *public.get("age").unwrap().1,
        )
        .unwrap();
    assert!(
        verify(&ordered, &swapped, &ordered_proof)
            .unwrap_err()
            .is_verification_failure()
    );
}

#[test]
fn statements_and_attributes_that_do_not_fit_are_typed_errors() {
    let witness = witness(
        1,
        &[
            ("age", 34u64.into()),
            ("name", "A".into()),
            ("ok", true.into()),
        ],
    );
    let public = witness.commitments();
    let (_, some_proof) = {
        let s = statement(Predicate::equals("age", 34u64));
        (s.clone(), round_trip(1, &s, &witness).unwrap())
    };
    // An attribute the statement names is missing.
    let missing = statement(Predicate::at_least("height", 100u64));
    assert!(
        prove_with(&mut rng(1), &missing, &witness)
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        verify(&missing, &public, &some_proof)
            .unwrap_err()
            .is_malformed()
    );
    // The constant has another kind than the attribute.
    let mistyped = statement(Predicate::at_least("age", 18i64));
    let error = prove_with(&mut rng(1), &mistyped, &witness).unwrap_err();
    assert!(error.is_malformed(), "{error}");
    assert!(
        verify(&mistyped, &public, &some_proof)
            .unwrap_err()
            .is_malformed()
    );
    // Order on kinds that have none.
    for predicate in [
        Predicate::less_than("name", "B"),
        Predicate::at_least("ok", false),
        Predicate::between("name", "A", "C"),
    ] {
        let error = Statement::new(predicate, ctx()).unwrap_err();
        assert!(error.is_unsupported(), "{error}");
    }
    let unordered = statement(Predicate::compare_attributes(
        "name",
        Comparison::Less,
        "name",
    ));
    let error = prove_with(&mut rng(1), &unordered, &witness).unwrap_err();
    assert!(
        error.is_unsupported() && error.to_string().contains("text"),
        "{error}"
    );
    assert!(
        verify(&unordered, &public, &some_proof)
            .unwrap_err()
            .is_unsupported()
    );
    // Attributes of different kinds.
    let mixed = statement(Predicate::compare_attributes(
        "age",
        Comparison::Equal,
        "name",
    ));
    assert!(
        prove_with(&mut rng(1), &mixed, &witness)
            .unwrap_err()
            .is_malformed()
    );
    // Constructs this module cannot prove, named in the error.
    let error =
        Statement::new(Predicate::unsupported("regular-expression match"), ctx()).unwrap_err();
    assert!(error.is_unsupported());
    assert!(
        error.to_string().contains("regular-expression match"),
        "{error}"
    );
    let nested =
        Predicate::equals("age", 34u64).or(Predicate::unsupported("fuzzy membership").negate());
    let error = Statement::new(nested, ctx()).unwrap_err();
    assert!(error.to_string().contains("fuzzy membership"), "{error}");
    let error = Statement::new(Predicate::knows("age").negate(), ctx()).unwrap_err();
    assert!(error.is_unsupported(), "{error}");
}

#[test]
fn limits_are_enforced() {
    // Sets.
    let big: Vec<AttributeValue> = (0..=MAX_SET_SIZE as u64).map(Into::into).collect();
    assert!(
        Statement::new(Predicate::is_in("a", big), ctx())
            .unwrap_err()
            .is_limit_exceeded()
    );
    let empty: Vec<AttributeValue> = Vec::new();
    assert!(
        Statement::new(Predicate::is_in("a", empty), ctx())
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        Statement::new(
            Predicate::is_in("a", [AttributeValue::from(1u64), "x".into()]),
            ctx()
        )
        .unwrap_err()
        .is_malformed()
    );
    // Names.
    assert!(
        Statement::new(Predicate::knows(""), ctx())
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        Statement::new(
            Predicate::knows("a".repeat(MAX_ATTRIBUTE_NAME_LEN + 1)),
            ctx()
        )
        .is_err()
    );
    // Empty AND / OR.
    assert!(
        Statement::new(Predicate::all([]), ctx())
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        Statement::new(Predicate::any([]), ctx())
            .unwrap_err()
            .is_malformed()
    );
    // Depth and size.
    let mut deep = Predicate::knows("a");
    for _ in 0..MAX_PREDICATE_DEPTH {
        deep = deep.negate();
    }
    assert!(Statement::new(deep, ctx()).unwrap_err().is_limit_exceeded());
    let wide = Predicate::all((0..MAX_PREDICATE_NODES).map(|_| Predicate::knows("a")));
    assert!(Statement::new(wide, ctx()).unwrap_err().is_limit_exceeded());
    // More conditions than one proof carries: the verifier refuses the
    // statement before doing any work on the proof.
    let witness = witness(1, &[("a", 5u64.into())]);
    let set = || Predicate::is_in("a", (0..256u64).collect::<Vec<_>>());
    let huge = statement(Predicate::any((0..17).map(|_| set())));
    assert!(
        prove_with(&mut rng(1), &huge, &witness)
            .unwrap_err()
            .is_limit_exceeded()
    );
    let small = statement(Predicate::equals("a", 5u64));
    let proof = prove_with(&mut rng(1), &small, &witness).unwrap();
    assert!(
        verify(&huge, &witness.commitments(), &proof)
            .unwrap_err()
            .is_limit_exceeded()
    );
    // More range comparisons than one proof carries.
    let many = Predicate::all((0..33u64).map(|i| Predicate::at_least("a", i + 1)));
    let error = prove_with(&mut rng(1), &statement(many), &witness).unwrap_err();
    assert!(error.is_limit_exceeded(), "{error}");
}

#[test]
fn a_statement_that_can_never_hold_is_refused_but_may_sit_under_an_or() {
    let witness = witness(1, &[("n", 5u64.into()), ("s", i64::MIN.into())]);
    for never in [
        Predicate::less_than("n", 0u64),
        Predicate::greater_than("n", u64::MAX),
        Predicate::less_than("s", i64::MIN),
        Predicate::between("n", 9u64, 8u64),
    ] {
        let alone = statement(never.clone());
        assert!(
            prove_with(&mut rng(1), &alone, &witness)
                .unwrap_err()
                .is_not_satisfied()
        );
        assert!(
            cheat(ProverMode::CheatLink, &alone, &witness)
                .is_none_or(|proof| { verify(&alone, &witness.commitments(), &proof).is_err() })
        );
        let either = statement(never.clone().or(Predicate::equals("n", 5u64)));
        round_trip(2, &either, &witness).unwrap();
        // Its negation always holds.
        round_trip(3, &statement(never.negate()), &witness).unwrap();
    }
}

// ---------------------------------------------------------- zero knowledge

#[test]
fn an_or_proof_does_not_show_which_branch_holds() {
    let predicate = Predicate::at_least("age", 65u64)
        .or(Predicate::less_than("income", 1_000u64))
        .or(Predicate::is_in("status", ["disabled", "veteran"]));
    let statement = statement(predicate);
    let people: [[(&str, AttributeValue); 3]; 5] = [
        [
            ("age", 70u64.into()),
            ("income", 5_000u64.into()),
            ("status", "none".into()),
        ],
        [
            ("age", 30u64.into()),
            ("income", 999u64.into()),
            ("status", "none".into()),
        ],
        [
            ("age", 30u64.into()),
            ("income", 5_000u64.into()),
            ("status", "veteran".into()),
        ],
        [
            ("age", 70u64.into()),
            ("income", 0u64.into()),
            ("status", "disabled".into()),
        ],
        [
            ("age", 64u64.into()),
            ("income", 1_000u64.into()),
            ("status", "disabled".into()),
        ],
    ];
    let mut shapes = Vec::new();
    for (i, person) in people.iter().enumerate() {
        let witness = witness(i as u64, person);
        let proof = round_trip(50 + i as u64, &statement, &witness).unwrap();
        let bytes = proof.to_bytes();
        shapes.push((bytes.len(), format!("{proof:?}")));
    }
    // Same length, same number of auxiliary commitments, challenges and
    // responses, whichever branch (or several) is true.
    shapes.dedup();
    assert_eq!(shapes.len(), 1, "{shapes:?}");
    // Nobody qualifies: refused.
    let nobody = witness(
        9,
        &[
            ("age", 30u64.into()),
            ("income", 5_000u64.into()),
            ("status", "none".into()),
        ],
    );
    assert!(
        prove_with(&mut rng(1), &statement, &nobody)
            .unwrap_err()
            .is_not_satisfied()
    );
}

#[test]
fn proofs_are_randomised_and_contain_no_witness_bytes() {
    let secret_age = 0x0123_4567_89AB_CDEFu64;
    let secret_text = "a rather long secret value";
    let witness = witness(
        1,
        &[("age", secret_age.into()), ("note", secret_text.into())],
    );
    let public = witness.commitments();
    let statement = statement(
        Predicate::at_least("age", 18u64)
            .and(Predicate::not_equals("note", "public"))
            .and(Predicate::knows("note")),
    );
    let a = prove(&statement, &witness).unwrap();
    let b = prove(&statement, &witness).unwrap();
    assert_ne!(a, b);
    verify(&statement, &public, &a).unwrap();
    verify(&statement, &public, &b).unwrap();
    let c = prove_with(&mut SystemRandom, &statement, &witness).unwrap();
    assert_ne!(a, c);
    // Reproducible under a seed.
    assert_eq!(
        prove_with(&mut rng(4), &statement, &witness).unwrap(),
        prove_with(&mut rng(4), &statement, &witness).unwrap()
    );

    let age = witness.opening("age").unwrap();
    let note = witness.opening("note").unwrap();
    let needles: Vec<Vec<u8>> = vec![
        secret_age.to_le_bytes().to_vec(),
        secret_age.to_be_bytes().to_vec(),
        (secret_age - 18).to_le_bytes().to_vec(),
        (secret_age - 18).to_be_bytes().to_vec(),
        secret_text.as_bytes().to_vec(),
        age.value_scalar.to_bytes().to_vec(),
        age.blinding.to_bytes().to_vec(),
        note.value_scalar.to_bytes().to_vec(),
        note.blinding.to_bytes().to_vec(),
    ];
    for proof in [&a, &b, &c] {
        let bytes = proof.to_bytes();
        let text = proof.to_string();
        let debug = format!("{proof:?}");
        for needle in &needles {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle.as_slice()));
        }
        assert!(!text.contains(secret_text) && !debug.contains(secret_text));
    }
    assert!(!format!("{witness:?}").contains("secret"));
    assert!(!format!("{witness:?}").contains(&secret_age.to_string()));
}

// ---------------------------------------------------------------- encoding

#[test]
fn every_single_byte_mutation_of_a_proof_is_rejected() {
    let witness = witness(1, &[("age", 34u64.into()), ("country", "JP".into())]);
    let public = witness.commitments();
    let statement = statement(
        Predicate::between("age", 18u64, 65u64).and(Predicate::is_in("country", ["JP", "US"])),
    );
    let proof = round_trip(2, &statement, &witness).unwrap();
    let bytes = proof.to_bytes();
    assert_eq!(&bytes[..5], b"LGZP\x01");
    assert_eq!(Proof::from_bytes(&bytes).unwrap(), proof);
    for index in 0..bytes.len() {
        let mut mutated = bytes.clone();
        mutated[index] ^= 1 << (index % 8);
        let accepted = Proof::from_bytes(&mutated)
            .and_then(|p| verify(&statement, &public, &p))
            .is_ok();
        assert!(!accepted, "byte {index} of {}", bytes.len());
    }
    for cut in 0..bytes.len() {
        assert!(Proof::from_bytes(&bytes[..cut]).is_err(), "cut {cut}");
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(Proof::from_bytes(&longer).unwrap_err().is_malformed());
    let mut version = bytes.clone();
    version[4] = 2;
    assert!(Proof::from_bytes(&version).unwrap_err().is_unsupported());
}

#[test]
fn every_single_byte_mutation_of_a_sigma_only_proof_is_rejected() {
    let witness = witness(
        1,
        &[("a", "x".into()), ("b", "x".into()), ("c", 5u64.into())],
    );
    let public = witness.commitments();
    let statement = statement(Predicate::all([
        Predicate::compare_attributes("a", Comparison::Equal, "b"),
        Predicate::not_equals("c", 6u64),
        Predicate::is_in("c", [4u64, 5, 6]).or(Predicate::knows("a")),
    ]));
    let proof = round_trip(2, &statement, &witness).unwrap();
    let bytes = proof.to_bytes();
    // No range comparison: no auxiliary commitment, no range proof.
    assert_eq!(&bytes[5..8], &[0, 0, 0]);
    for index in 0..bytes.len() {
        for mask in [0x01u8, 0x80] {
            let mut mutated = bytes.clone();
            mutated[index] ^= mask;
            let accepted = Proof::from_bytes(&mutated)
                .and_then(|p| verify(&statement, &public, &p))
                .is_ok();
            assert!(!accepted, "byte {index} mask {mask:#x}");
        }
    }
}

#[test]
fn proofs_statements_and_attributes_have_strict_text_and_byte_forms() {
    let witness = witness(1, &[("age", 34u64.into()), ("country", "JP".into())]);
    let public = witness.commitments();
    let statement = Statement::new(
        Predicate::at_least("age", 18u64).and(
            Predicate::is_in("country", ["US", "JP", "JP"])
                .negate()
                .negate(),
        ),
        ctx().with_nonce([5u8; 16]).unwrap(),
    )
    .unwrap();
    let proof = round_trip(2, &statement, &witness).unwrap();

    // Proof.
    let parsed: Proof = proof.to_string().parse().unwrap();
    assert_eq!(parsed, proof);
    let json = serde_json::to_string(&proof).unwrap();
    assert_eq!(serde_json::from_str::<Proof>(&json).unwrap(), proof);

    // Statement: the set is stored sorted and without duplicates, so two
    // spellings of one statement are one statement.
    let bytes = statement.to_bytes();
    assert_eq!(&bytes[..5], b"LGZS\x01");
    let reparsed = Statement::from_bytes(&bytes).unwrap();
    assert_eq!(reparsed, statement);
    assert_eq!(reparsed.to_bytes(), bytes);
    verify(&reparsed, &public, &proof).unwrap();
    let respelled = Statement::new(
        Predicate::at_least("age", 18u64)
            .and(Predicate::is_in("country", ["JP", "US"]).negate().negate()),
        ctx().with_nonce([5u8; 16]).unwrap(),
    )
    .unwrap();
    assert_eq!(respelled, statement);
    assert_eq!(
        statement.to_string().parse::<Statement>().unwrap(),
        statement
    );
    let json = serde_json::to_string(&statement).unwrap();
    assert_eq!(serde_json::from_str::<Statement>(&json).unwrap(), statement);
    assert_eq!(statement.attribute_names(), vec!["age", "country"]);
    for cut in 0..bytes.len() {
        assert!(Statement::from_bytes(&bytes[..cut]).is_err(), "cut {cut}");
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(Statement::from_bytes(&longer).is_err());

    // Committed attributes.
    let bytes = public.to_bytes();
    assert_eq!(&bytes[..5], b"LGZA\x01");
    assert_eq!(CommittedAttributes::from_bytes(&bytes).unwrap(), public);
    assert_eq!(
        public.to_string().parse::<CommittedAttributes>().unwrap(),
        public
    );
    let json = serde_json::to_string(&public).unwrap();
    assert_eq!(
        serde_json::from_str::<CommittedAttributes>(&json).unwrap(),
        public
    );
    for cut in 0..bytes.len() {
        assert!(
            CommittedAttributes::from_bytes(&bytes[..cut]).is_err(),
            "cut {cut}"
        );
    }
    assert_eq!(public.len(), 2);
    assert_eq!(public.names().collect::<Vec<_>>(), vec!["age", "country"]);
    assert_eq!(public.get("age").unwrap().0, AttributeKind::Unsigned);
    assert!(public.get("height").is_none());
}

#[test]
fn a_predicate_reads_like_the_condition_it_states() {
    let predicate = Predicate::at_least("age", 18u64)
        .and(Predicate::is_in("country", ["JP", "US"]).or(Predicate::less_than("income", -5i64)))
        .and(Predicate::between("born", AttributeValue::Date(0), AttributeValue::Date(10)).negate())
        .and(Predicate::compare_attributes(
            "a",
            Comparison::NotEqual,
            "b",
        ))
        .and(Predicate::knows("id"));
    assert_eq!(
        predicate.to_string(),
        "age >= 18 and (country in {\"JP\", \"US\"} or income < -5) and \
         not (born between 1970-01-01 and 1970-01-11) and a != b and knows id"
    );
    assert_eq!(Comparison::LessOrEqual.to_string(), "<=");
    assert_eq!(Comparison::Greater.negated(), Comparison::LessOrEqual);
    assert_eq!(Comparison::Equal.negated(), Comparison::NotEqual);
    assert_eq!(Comparison::Less.reversed(), Comparison::Greater);
}

// ---------------------------------------------------------------- proptest

fn arb_value() -> impl Strategy<Value = u64> {
    prop_oneof![Just(0u64), Just(u64::MAX), 0u64..40, any::<u64>(),]
}

fn arb_op() -> impl Strategy<Value = Comparison> {
    proptest::sample::select(ALL_OPS.to_vec())
}

fn arb_atom() -> impl Strategy<Value = Model> {
    let name = proptest::sample::select(vec!["x", "y"]);
    prop_oneof![
        (name.clone(), arb_op(), arb_value()).prop_map(|(n, op, v)| Model::Compare(
            n.into(),
            op,
            v.into()
        )),
        (name.clone(), arb_value(), arb_value()).prop_map(|(n, a, b)| Model::Between(
            n.into(),
            a.into(),
            b.into()
        )),
        (name.clone(), proptest::collection::vec(arb_value(), 1..4))
            .prop_map(|(n, set)| Model::In(n.into(), set.into_iter().map(Into::into).collect())),
        (name, proptest::collection::vec(arb_value(), 1..4))
            .prop_map(|(n, set)| Model::NotIn(n.into(), set.into_iter().map(Into::into).collect())),
        arb_op().prop_map(|op| Model::CompareAttributes("x".into(), op, "y".into())),
    ]
}

fn arb_model() -> impl Strategy<Value = Model> {
    arb_atom().prop_recursive(3, 8, 3, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 1..3).prop_map(Model::And),
            proptest::collection::vec(inner.clone(), 1..3).prop_map(Model::Or),
            inner.prop_map(|m| Model::Not(Box::new(m))),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    #[test]
    fn random_statements_are_proven_exactly_when_true(
        model in arb_model(),
        x in arb_value(),
        y in arb_value(),
        seed in any::<u32>(),
    ) {
        check(u64::from(seed), &model, &[("x", x.into()), ("y", y.into())]);
    }

    #[test]
    fn statements_round_trip_through_their_encoding(model in arb_model()) {
        let statement = statement(model.predicate());
        let bytes = statement.to_bytes();
        let parsed = Statement::from_bytes(&bytes).unwrap();
        prop_assert_eq!(&parsed, &statement);
        prop_assert_eq!(parsed.to_bytes(), bytes);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1200)) {
        let witness = witness(1, &[("age", 34u64.into())]);
        let statement = statement(Predicate::at_least("age", 18u64));
        if let Ok(proof) = Proof::from_bytes(&bytes) {
            prop_assert!(verify(&statement, &witness.commitments(), &proof).is_err());
        }
        if let Ok(statement) = Statement::from_bytes(&bytes) {
            prop_assert_eq!(statement.to_bytes(), bytes.clone());
        }
        if let Ok(attributes) = CommittedAttributes::from_bytes(&bytes) {
            prop_assert_eq!(attributes.to_bytes(), bytes.clone());
        }
        let _ = Opening::from_secret_bytes(&bytes);
        let _ = Commitment::from_bytes(&bytes);
    }

    #[test]
    fn arbitrary_bytes_after_a_valid_header_never_panic(
        tail in proptest::collection::vec(any::<u8>(), 0..600),
        which in 0usize..3,
    ) {
        let magic: &[u8; 4] = [b"LGZP", b"LGZS", b"LGZA"][which];
        let mut bytes = magic.to_vec();
        bytes.push(1);
        bytes.extend_from_slice(&tail);
        let witness = witness(1, &[("age", 34u64.into())]);
        let statement = statement(Predicate::at_least("age", 18u64));
        if let Ok(proof) = Proof::from_bytes(&bytes) {
            prop_assert!(verify(&statement, &witness.commitments(), &proof).is_err());
        }
        let _ = Statement::from_bytes(&bytes);
        let _ = CommittedAttributes::from_bytes(&bytes);
    }
}

#[test]
fn identity_commitments_never_enter_a_serialisable_structure() {
    // Regression: c - c, o - o and mul_u64(0) give the identity, which
    // `Commitment::from_bytes` refuses; such a commitment must be refused
    // when it would be stored (and later signed), not at the verifier.
    let mut source = rng(4711);
    let (c, o) = commit_with(&mut source, &AttributeValue::from(7u64)).unwrap();
    let zero_opening = o.try_sub(&o).unwrap();
    let identity = zero_opening.commitment().unwrap();
    assert_eq!(identity, c - c);
    assert_eq!(identity, c.mul_u64(0));
    assert!(Commitment::from_bytes(&identity.to_bytes()).is_err());

    let mut witness = Witness::new();
    let refused = witness.insert("z", zero_opening).unwrap_err();
    assert!(refused.is_malformed(), "{refused:?}");
    assert!(witness.is_empty());

    let mut attributes = CommittedAttributes::new();
    let refused = attributes
        .insert("z", AttributeKind::Unsigned, identity)
        .unwrap_err();
    assert!(refused.is_malformed(), "{refused:?}");
    assert!(attributes.is_empty());

    // A non-identity difference is accepted and round-trips.
    let (d, _) = commit_with(&mut source, &AttributeValue::from(7u64)).unwrap();
    attributes
        .insert("diff", AttributeKind::Unsigned, c - d)
        .unwrap();
    assert_eq!(
        CommittedAttributes::from_bytes(&attributes.to_bytes()).unwrap(),
        attributes
    );
}
