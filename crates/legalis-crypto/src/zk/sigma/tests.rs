//! Completeness, soundness and zero-knowledge tests of the sigma protocols.

use curve25519_dalek::scalar::Scalar;
use proptest::prelude::*;

use super::engine::{self, Formula, ProofBody};
use super::relations;
use super::*;
use crate::rand::{DeterministicRng, SystemRandom};
use crate::zk::commitment::{Opening, commit_with};
use crate::zk::group::{Element, pedersen_commit};
use crate::zk::transcript::{ProverRng, ZkTranscript};
use crate::zk::{AttributeValue, Commitment, ProofContext};

fn rng(seed: u8) -> DeterministicRng {
    DeterministicRng::from_seed([seed; 32])
}

fn ctx() -> ProofContext {
    ProofContext::new("legalis/test/sigma/v1", "statute-1").unwrap()
}

fn committed(seed: u8, value: impl Into<AttributeValue>) -> (Commitment, Opening) {
    commit_with(&mut rng(seed), &value.into()).unwrap()
}

/// A transcript and nonce generator for engine-level tests.
fn engine_setup(seed: u8) -> (ZkTranscript, ProverRng) {
    let mut t = ZkTranscript::new("legalis-crypto/zk/test/v1", "engine").unwrap();
    t.append_bytes("statement", b"engine test");
    let prng = ProverRng::new(&mut rng(seed), &t, []).unwrap();
    (t, prng)
}

fn engine_transcript() -> ZkTranscript {
    engine_setup(0).0
}

/// The leaf "this commitment opens to `value`", with the witness of
/// `opening` whether or not it is a true witness (a cheating prover).
fn value_leaf(c: &Commitment, opening: &Opening, value: u64, with_witness: bool) -> Formula {
    let target = c.element().point - relations::g().unwrap().point * Scalar::from(value);
    Formula::leaf(
        relations::blinding_only(target).unwrap(),
        with_witness.then(|| vec![opening.blinding]),
    )
}

/// Every contexts that must reject a proof made under `ctx()`.
fn other_contexts() -> Vec<ProofContext> {
    vec![
        ProofContext::new("legalis/test/other/v1", "statute-1").unwrap(),
        ProofContext::new("legalis/test/sigma/v1", "statute-2").unwrap(),
        ctx().with_nonce([1u8; 16]).unwrap(),
    ]
}

// ------------------------------------------------------------ completeness

#[test]
fn opening_proof_verifies_and_is_bound_to_commitment_and_context() {
    for value in [
        AttributeValue::from(0u64),
        AttributeValue::from(u64::MAX),
        AttributeValue::from(-7i64),
        AttributeValue::from(true),
        AttributeValue::from("JP"),
    ] {
        let (c, o) = committed(1, value);
        let proof = prove_opening(&mut rng(2), &ctx(), &c, &o).unwrap();
        verify_opening(&ctx(), &c, &proof).unwrap();

        let (other, _) = committed(3, 5u64);
        assert!(
            verify_opening(&ctx(), &other, &proof)
                .unwrap_err()
                .is_verification_failure()
        );
        for context in other_contexts() {
            assert!(verify_opening(&context, &c, &proof).is_err());
        }
        // An opening of another commitment is refused by the prover.
        let (_, stranger) = committed(4, 5u64);
        assert!(
            prove_opening(&mut rng(2), &ctx(), &c, &stranger)
                .unwrap_err()
                .is_not_satisfied()
        );
    }
}

#[test]
fn nonce_bound_proofs_are_rejected_under_another_nonce() {
    let (c, o) = committed(1, 30u64);
    let fresh = ctx().with_nonce([7u8; 32]).unwrap();
    let proof = prove_opening(&mut rng(2), &fresh, &c, &o).unwrap();
    verify_opening(&fresh, &c, &proof).unwrap();
    assert!(verify_opening(&ctx().with_nonce([8u8; 32]).unwrap(), &c, &proof).is_err());
    assert!(verify_opening(&ctx(), &c, &proof).is_err());
}

#[test]
fn value_proof_for_every_kind() {
    let cases: Vec<(AttributeValue, AttributeValue)> = vec![
        (18u64.into(), 19u64.into()),
        (0u64.into(), 1u64.into()),
        (u64::MAX.into(), (u64::MAX - 1).into()),
        ((-5i64).into(), 5i64.into()),
        (i64::MIN.into(), i64::MAX.into()),
        (true.into(), false.into()),
        (
            AttributeValue::Amount {
                minor_units: 3_000_000,
                scale: 0,
            },
            AttributeValue::Amount {
                minor_units: 3_000_001,
                scale: 0,
            },
        ),
        (
            AttributeValue::date(2000, 1, 1).unwrap(),
            AttributeValue::date(2000, 1, 2).unwrap(),
        ),
        ("JP".into(), "US".into()),
    ];
    for (value, other) in cases {
        let (c, o) = committed(1, value.clone());
        let proof = prove_value(&mut rng(2), &ctx(), &c, &o, &value).unwrap();
        verify_value(&ctx(), &c, &value, &proof).unwrap();
        // The prover refuses a false claim and the verifier rejects the
        // true proof under another claim.
        assert!(
            prove_value(&mut rng(2), &ctx(), &c, &o, &other)
                .unwrap_err()
                .is_not_satisfied()
        );
        assert!(
            verify_value(&ctx(), &c, &other, &proof)
                .unwrap_err()
                .is_verification_failure()
        );
        for context in other_contexts() {
            assert!(verify_value(&context, &c, &value, &proof).is_err());
        }
    }
    // The claimed value is typed: unsigned 5 and signed 5 are different
    // claims even though they are the same scalar.
    let (c, o) = committed(1, 5u64);
    let proof = prove_value(&mut rng(2), &ctx(), &c, &o, &5u64.into()).unwrap();
    assert!(verify_value(&ctx(), &c, &5i64.into(), &proof).is_err());
}

#[test]
fn same_value_proof_and_swapped_order() {
    let (c1, o1) = committed(1, 42u64);
    let (c2, o2) = committed(2, 42u64);
    let (c3, o3) = committed(3, 43u64);
    let proof = prove_same_value(&mut rng(9), &ctx(), &c1, &o1, &c2, &o2).unwrap();
    verify_same_value(&ctx(), &c1, &c2, &proof).unwrap();
    // The order of the two commitments is part of the statement.
    assert!(verify_same_value(&ctx(), &c2, &c1, &proof).is_err());
    assert!(verify_same_value(&ctx(), &c1, &c3, &proof).is_err());
    assert!(verify_same_value(&ctx(), &c3, &c2, &proof).is_err());
    assert!(
        prove_same_value(&mut rng(9), &ctx(), &c1, &o1, &c3, &o3)
            .unwrap_err()
            .is_not_satisfied()
    );
    // A re-randomised commitment hides the same value.
    let fresh = o1.rerandomize_with(&mut rng(5)).unwrap();
    let fresh_c = fresh.commitment().unwrap();
    let proof = prove_same_value(&mut rng(9), &ctx(), &c1, &o1, &fresh_c, &fresh).unwrap();
    verify_same_value(&ctx(), &c1, &fresh_c, &proof).unwrap();
    // Text values compare by content.
    let (t1, p1) = committed(6, "resident");
    let (t2, p2) = committed(7, "resident");
    let proof = prove_same_value(&mut rng(9), &ctx(), &t1, &p1, &t2, &p2).unwrap();
    verify_same_value(&ctx(), &t1, &t2, &proof).unwrap();
}

#[test]
fn different_value_proof() {
    let (c, o) = committed(1, 17u64);
    for other in [0u64, 16, 18, u64::MAX] {
        let proof = prove_different_value(&mut rng(2), &ctx(), &c, &o, &other.into()).unwrap();
        verify_different_value(&ctx(), &c, &other.into(), &proof).unwrap();
        // The proof says nothing about any other value, and certainly does
        // not show that the value differs from itself.
        assert!(verify_different_value(&ctx(), &c, &17u64.into(), &proof).is_err());
        assert!(verify_different_value(&ctx(), &c, &(other ^ 1).into(), &proof).is_err());
    }
    assert!(
        prove_different_value(&mut rng(2), &ctx(), &c, &o, &17u64.into())
            .unwrap_err()
            .is_not_satisfied()
    );
    let (t, p) = committed(3, "JP");
    let proof = prove_different_value(&mut rng(2), &ctx(), &t, &p, &"US".into()).unwrap();
    verify_different_value(&ctx(), &t, &"US".into(), &proof).unwrap();
    assert!(prove_different_value(&mut rng(2), &ctx(), &t, &p, &"JP".into()).is_err());
}

#[test]
fn bit_proof_hides_which_bit() {
    let (c0, o0) = committed(1, 0u64);
    let (c1, o1) = committed(2, 1u64);
    let (c2, o2) = committed(3, 2u64);
    let p0 = prove_bit(&mut rng(4), &ctx(), &c0, &o0).unwrap();
    let p1 = prove_bit(&mut rng(4), &ctx(), &c1, &o1).unwrap();
    verify_bit(&ctx(), &c0, &p0).unwrap();
    verify_bit(&ctx(), &c1, &p1).unwrap();
    assert_eq!(p0.to_bytes().len(), p1.to_bytes().len());
    assert!(verify_bit(&ctx(), &c1, &p0).is_err());
    assert!(verify_bit(&ctx(), &c2, &p0).is_err());
    assert!(
        prove_bit(&mut rng(4), &ctx(), &c2, &o2)
            .unwrap_err()
            .is_not_satisfied()
    );
    // Booleans are bits.
    let (ct, ot) = committed(5, true);
    verify_bit(
        &ctx(),
        &ct,
        &prove_bit(&mut rng(4), &ctx(), &ct, &ot).unwrap(),
    )
    .unwrap();
    let (cm, om) = committed(6, -1i64);
    assert!(prove_bit(&mut rng(4), &ctx(), &cm, &om).is_err());
}

#[test]
fn membership_proof_is_independent_of_the_position() {
    let set: Vec<AttributeValue> = vec!["A".into(), "B".into(), "C".into(), "D".into()];
    let mut lengths = Vec::new();
    for member in ["A", "B", "C", "D"] {
        let (c, o) = committed(1, member);
        let proof = prove_membership(&mut rng(2), &ctx(), &c, &o, &set).unwrap();
        verify_membership(&ctx(), &c, &set, &proof).unwrap();
        // The set is a set: the order in which it is listed is irrelevant.
        let reversed: Vec<AttributeValue> = set.iter().rev().cloned().collect();
        verify_membership(&ctx(), &c, &reversed, &proof).unwrap();
        // Another set, even a superset or a subset, is another statement.
        let mut superset = set.clone();
        superset.push("E".into());
        assert!(verify_membership(&ctx(), &c, &superset, &proof).is_err());
        assert!(verify_membership(&ctx(), &c, &set[..3], &proof).is_err());
        let (other, _) = committed(9, member);
        assert!(verify_membership(&ctx(), &other, &set, &proof).is_err());
        lengths.push(proof.to_bytes().len());
    }
    lengths.dedup();
    assert_eq!(
        lengths.len(),
        1,
        "the proof length must not depend on the member"
    );

    let (c, o) = committed(1, "Z");
    assert!(
        prove_membership(&mut rng(2), &ctx(), &c, &o, &set)
            .unwrap_err()
            .is_not_satisfied()
    );
    assert!(
        prove_membership(&mut rng(2), &ctx(), &c, &o, &[])
            .unwrap_err()
            .is_malformed()
    );
    // A set of one value.
    let (c, o) = committed(1, 7u64);
    let single = [AttributeValue::from(7u64)];
    let proof = prove_membership(&mut rng(2), &ctx(), &c, &o, &single).unwrap();
    verify_membership(&ctx(), &c, &single, &proof).unwrap();
    // Integers.
    let ages: Vec<AttributeValue> = (18u64..=25).map(Into::into).collect();
    let (c, o) = committed(1, 21u64);
    let proof = prove_membership(&mut rng(2), &ctx(), &c, &o, &ages).unwrap();
    verify_membership(&ctx(), &c, &ages, &proof).unwrap();
}

#[test]
fn proofs_are_randomised_and_reproducible_under_a_seed() {
    let (c, o) = committed(1, 30u64);
    let a = prove_opening(&mut SystemRandom, &ctx(), &c, &o).unwrap();
    let b = prove_opening(&mut SystemRandom, &ctx(), &c, &o).unwrap();
    assert_ne!(a, b);
    verify_opening(&ctx(), &c, &a).unwrap();
    verify_opening(&ctx(), &c, &b).unwrap();
    let d1 = prove_opening(&mut rng(5), &ctx(), &c, &o).unwrap();
    let d2 = prove_opening(&mut rng(5), &ctx(), &c, &o).unwrap();
    assert_eq!(d1, d2);
}

#[test]
fn a_proof_of_one_protocol_is_not_a_proof_of_another() {
    let (c, o) = committed(1, 1u64);
    let value = prove_value(&mut rng(2), &ctx(), &c, &o, &1u64.into()).unwrap();
    let different = prove_different_value(&mut rng(2), &ctx(), &c, &o, &0u64.into()).unwrap();
    let opening = prove_opening(&mut rng(2), &ctx(), &c, &o).unwrap();
    let single = [AttributeValue::from(1u64)];
    let member = prove_membership(&mut rng(2), &ctx(), &c, &o, &single).unwrap();
    // `value` and single-element `member` have the same shape and prove
    // the same relation; only the protocol name separates them.
    assert_eq!(value.to_bytes().len(), member.to_bytes().len());
    assert!(verify_membership(&ctx(), &c, &single, &value).is_err());
    assert!(verify_value(&ctx(), &c, &1u64.into(), &member).is_err());
    assert!(verify_opening(&ctx(), &c, &different).is_err());
    assert!(verify_different_value(&ctx(), &c, &0u64.into(), &opening).is_err());
    assert!(verify_value(&ctx(), &c, &1u64.into(), &opening).is_err());
}

// ---------------------------------------------------- AND / OR composition

#[test]
fn and_or_composition_at_the_engine_level() {
    let (c1, o1) = committed(1, 10u64);
    let (c2, o2) = committed(2, 20u64);
    // (c1 = 10) AND ((c2 = 99) OR (c2 = 20))
    let build = |prover: bool| {
        Formula::And(vec![
            value_leaf(&c1, &o1, 10, prover),
            Formula::Or(vec![
                value_leaf(&c2, &o2, 99, false),
                value_leaf(&c2, &o2, 20, prover),
            ]),
        ])
    };
    let (mut t, mut prng) = engine_setup(1);
    let proof = engine::prove(&build(true), &mut t, &mut prng).unwrap();
    engine::verify(&build(false), &mut engine_transcript(), &proof).unwrap();
    assert_eq!(build(false).proof_shape(), (1, 3));

    // The same proof against a formula with another constant, another
    // operator or another order of the children.
    let altered = [
        Formula::And(vec![
            value_leaf(&c1, &o1, 11, false),
            Formula::Or(vec![
                value_leaf(&c2, &o2, 99, false),
                value_leaf(&c2, &o2, 20, false),
            ]),
        ]),
        Formula::And(vec![
            value_leaf(&c1, &o1, 10, false),
            Formula::Or(vec![
                value_leaf(&c2, &o2, 98, false),
                value_leaf(&c2, &o2, 20, false),
            ]),
        ]),
        Formula::And(vec![
            value_leaf(&c1, &o1, 10, false),
            Formula::Or(vec![
                value_leaf(&c2, &o2, 20, false),
                value_leaf(&c2, &o2, 99, false),
            ]),
        ]),
        Formula::And(vec![
            Formula::Or(vec![
                value_leaf(&c2, &o2, 99, false),
                value_leaf(&c2, &o2, 20, false),
            ]),
            value_leaf(&c1, &o1, 10, false),
        ]),
        Formula::And(vec![
            value_leaf(&c1, &o1, 10, false),
            Formula::And(vec![
                value_leaf(&c2, &o2, 99, false),
                value_leaf(&c2, &o2, 20, false),
            ]),
        ]),
        Formula::Or(vec![
            value_leaf(&c1, &o1, 10, false),
            Formula::Or(vec![
                value_leaf(&c2, &o2, 99, false),
                value_leaf(&c2, &o2, 20, false),
            ]),
        ]),
    ];
    for formula in &altered {
        assert!(
            engine::verify(formula, &mut engine_transcript(), &proof)
                .unwrap_err()
                .is_verification_failure()
        );
    }
    // Another transcript prefix (another statement text).
    let mut other = ZkTranscript::new("legalis-crypto/zk/test/v1", "engine").unwrap();
    other.append_bytes("statement", b"another statement");
    assert!(engine::verify(&build(false), &mut other, &proof).is_err());
}

#[test]
fn the_prover_refuses_unsatisfied_formulas() {
    let (c1, o1) = committed(1, 10u64);
    let (c2, o2) = committed(2, 20u64);
    let cases = [
        // AND with one false child.
        Formula::And(vec![
            value_leaf(&c1, &o1, 10, true),
            value_leaf(&c2, &o2, 21, false),
        ]),
        // OR with no true child.
        Formula::Or(vec![
            value_leaf(&c1, &o1, 11, false),
            value_leaf(&c2, &o2, 21, false),
        ]),
        // OR of an AND that is half true.
        Formula::Or(vec![Formula::And(vec![
            value_leaf(&c1, &o1, 10, true),
            value_leaf(&c2, &o2, 21, false),
        ])]),
    ];
    for formula in &cases {
        let (mut t, mut prng) = engine_setup(1);
        assert!(
            engine::prove(formula, &mut t, &mut prng)
                .unwrap_err()
                .is_not_satisfied()
        );
    }
}

#[test]
fn nested_formulas_verify_whichever_branch_is_true() {
    let (c1, o1) = committed(1, 10u64);
    let (c2, o2) = committed(2, 20u64);
    // (c1 = a AND c2 = b) OR (c1 = 10) OR (c2 = 7 OR c2 = 20)
    let build = |truth: [bool; 5]| {
        Formula::Or(vec![
            Formula::And(vec![
                value_leaf(&c1, &o1, 10, truth[0]),
                value_leaf(&c2, &o2, 20, truth[1]),
            ]),
            value_leaf(&c1, &o1, 10, truth[2]),
            Formula::Or(vec![
                value_leaf(&c2, &o2, 7, truth[3]),
                value_leaf(&c2, &o2, 20, truth[4]),
            ]),
        ])
    };
    let verifier = build([false; 5]);
    let mut encodings = Vec::new();
    // Each line is a prover who uses (knows) a different true branch.
    for truth in [
        [true, true, false, false, false],
        [false, false, true, false, false],
        [false, false, false, false, true],
        [true, true, true, false, true],
        [true, false, false, false, true],
    ] {
        let (mut t, mut prng) = engine_setup(3);
        let proof = engine::prove(&build(truth), &mut t, &mut prng).unwrap();
        engine::verify(&verifier, &mut engine_transcript(), &proof).unwrap();
        let mut bytes = Vec::new();
        proof.encode(&mut bytes).unwrap();
        encodings.push(bytes);
    }
    // Structurally identical: same length, same counts, all different.
    assert!(encodings.iter().all(|e| e.len() == encodings[0].len()));
    assert_eq!(verifier.proof_shape(), (3, 5));
}

// ------------------------------------------------------------- soundness

/// A prover that skips the truth check and answers with whatever witness
/// it has.
fn cheat(formula: &Formula) -> ProofBody {
    let (mut t, mut prng) = engine_setup(7);
    engine::prove(formula, &mut t, &mut prng).unwrap()
}

#[test]
fn proofs_from_wrong_witnesses_are_rejected() {
    let (c, o) = committed(1, 17u64);
    let gens_g = relations::g().unwrap().point;

    // "c opens to 18", answered with the blinding of the opening to 17.
    let lie = cheat(&value_leaf(&c, &o, 18, true));
    assert!(
        engine::verify(
            &value_leaf(&c, &o, 18, false),
            &mut engine_transcript(),
            &lie
        )
        .is_err()
    );
    // The same prover is accepted for the true statement.
    let truth = cheat(&value_leaf(&c, &o, 17, true));
    engine::verify(
        &value_leaf(&c, &o, 17, false),
        &mut engine_transcript(),
        &truth,
    )
    .unwrap();

    // Knowledge of an opening, with a wrong value or a wrong blinding.
    for (value, blinding) in [
        (Scalar::from(18u64), o.blinding),
        (Scalar::from(17u64), o.blinding + Scalar::ONE),
        (Scalar::ZERO, Scalar::ZERO),
    ] {
        let relation = relations::opening(c.element()).unwrap();
        let lie = cheat(&Formula::leaf(
            relation.clone(),
            Some(vec![value, blinding]),
        ));
        assert!(
            engine::verify(
                &Formula::statement(relation),
                &mut engine_transcript(),
                &lie
            )
            .is_err()
        );
    }

    // "c does not open to 17": there is no witness; try the obvious fakes.
    let difference = c.element().point - gens_g * Scalar::from(17u64);
    for fake in [
        vec![Scalar::ONE, Scalar::ZERO],
        vec![Scalar::ZERO, Scalar::ONE],
        vec![o.blinding.invert(), -Scalar::ONE],
    ] {
        let relation = relations::nonzero(difference).unwrap();
        let lie = cheat(&Formula::leaf(relation.clone(), Some(fake)));
        assert!(
            engine::verify(
                &Formula::statement(relation),
                &mut engine_transcript(),
                &lie
            )
            .is_err()
        );
    }
    assert!(relations::nonzero_witness(&Scalar::ZERO, &o.blinding).is_none());

    // "c is a bit" for a commitment to 2: claim either branch.
    let (c2, o2) = committed(2, 2u64);
    for claimed in [0usize, 1] {
        let branch = |bit: u64, with: bool| value_leaf(&c2, &o2, bit, with);
        let lie = cheat(&Formula::Or(vec![
            branch(0, claimed == 0),
            branch(1, claimed == 1),
        ]));
        let statement = Formula::Or(vec![branch(0, false), branch(1, false)]);
        assert!(engine::verify(&statement, &mut engine_transcript(), &lie).is_err());
    }

    // Membership of 17 in {1, 2, 3}: claim each branch in turn.
    for claimed in 0..3usize {
        let branches = |with_witness: bool| {
            Formula::Or(
                (1u64..=3)
                    .enumerate()
                    .map(|(i, v)| value_leaf(&c, &o, v, with_witness && i == claimed))
                    .collect(),
            )
        };
        let lie = cheat(&branches(true));
        assert!(engine::verify(&branches(false), &mut engine_transcript(), &lie).is_err());
    }

    // Two commitments to different values "hide the same value".
    let (d, od) = committed(3, 18u64);
    let relation = relations::blinding_only(c.element().point - d.element().point).unwrap();
    let lie = cheat(&Formula::leaf(
        relation.clone(),
        Some(vec![o.blinding - od.blinding]),
    ));
    assert!(
        engine::verify(
            &Formula::statement(relation),
            &mut engine_transcript(),
            &lie
        )
        .is_err()
    );
}

#[test]
fn or_challenges_must_sum_to_the_root_challenge() {
    // A prover without any witness can answer every branch of an OR if it
    // may pick every branch challenge freely. The verifier derives the last
    // one, so the forged conversation has to hit the Fiat-Shamir challenge.
    let (c, o) = committed(1, 17u64);
    let statement = Formula::Or(vec![
        value_leaf(&c, &o, 1, false),
        value_leaf(&c, &o, 2, false),
    ]);
    let (_, mut prng) = engine_setup(4);
    // Simulate under an arbitrary challenge: a perfectly good interactive
    // conversation...
    let forged = engine::simulate(&statement, Scalar::from(1234u64), &mut prng).unwrap();
    assert!(engine::accepts(&statement, &forged));
    // ...that is not a non-interactive proof, because the challenge is not
    // the hash of the commitments.
    assert!(
        engine::verify(&statement, &mut engine_transcript(), &forged.body)
            .unwrap_err()
            .is_verification_failure()
    );
    // Shifting challenge between the branches of an honest proof breaks it.
    let honest_statement = |with: bool| {
        Formula::Or(vec![
            value_leaf(&c, &o, 1, false),
            value_leaf(&c, &o, 17, with),
        ])
    };
    let (mut t, mut prng) = engine_setup(4);
    let mut proof = engine::prove(&honest_statement(true), &mut t, &mut prng).unwrap();
    engine::verify(&honest_statement(false), &mut engine_transcript(), &proof).unwrap();
    proof.or_challenges[0] += Scalar::ONE;
    assert!(engine::verify(&honest_statement(false), &mut engine_transcript(), &proof).is_err());
}

#[test]
fn special_soundness_extracts_the_witness() {
    // Two accepting conversations with the same first message and two
    // different challenges give the witness away: the protocol is a proof
    // of knowledge, and this is the extractor.
    let (c, o) = committed(1, 12_345u64);
    let relation = relations::opening(c.element()).unwrap();
    let formula = Formula::leaf(relation, Some(vec![o.value_scalar, o.blinding]));
    let run = |challenge: u64| {
        let (_, mut prng) = engine_setup(9); // the same nonces both times
        engine::converse(&formula, Scalar::from(challenge), &mut prng).unwrap()
    };
    let (first, second) = (run(111), run(222));
    assert_eq!(first.commitments, second.commitments);
    assert!(engine::accepts(&formula, &first) && engine::accepts(&formula, &second));
    let inverse = (first.body.challenge - second.body.challenge).invert();
    let extracted: Vec<Scalar> = first
        .body
        .responses
        .iter()
        .zip(&second.body.responses)
        .map(|(z1, z2)| (z1 - z2) * inverse)
        .collect();
    assert_eq!(extracted, vec![Scalar::from(12_345u64), o.blinding]);
    assert_eq!(
        pedersen_commit(&extracted[0], &extracted[1]).unwrap(),
        c.element().point
    );
}

// ---------------------------------------------------------- zero knowledge

#[test]
fn simulated_conversations_are_accepted_without_a_witness() {
    let (c, o) = committed(1, 17u64);
    let (d, _) = committed(2, 99u64);
    let g = relations::g().unwrap().point;
    // One statement of every protocol, built without any witness; several
    // of them are false, which a simulator does not care about.
    let statements = [
        Formula::statement(relations::opening(c.element()).unwrap()),
        value_leaf(&c, &o, 17, false),
        value_leaf(&c, &o, 18, false),
        Formula::statement(
            relations::blinding_only(c.element().point - d.element().point).unwrap(),
        ),
        Formula::statement(
            relations::nonzero(c.element().point - g * Scalar::from(17u64)).unwrap(),
        ),
        Formula::Or(vec![
            value_leaf(&c, &o, 0, false),
            value_leaf(&c, &o, 1, false),
        ]),
        Formula::Or((1u64..=5).map(|v| value_leaf(&c, &o, v, false)).collect()),
        Formula::And(vec![
            value_leaf(&c, &o, 3, false),
            Formula::Or(vec![
                value_leaf(&d, &o, 4, false),
                Formula::And(vec![
                    value_leaf(&d, &o, 5, false),
                    value_leaf(&c, &o, 6, false),
                ]),
            ]),
        ]),
    ];
    for (i, statement) in statements.iter().enumerate() {
        for challenge in [
            Scalar::ZERO,
            Scalar::ONE,
            Scalar::from(0xdead_beefu64),
            -Scalar::ONE,
        ] {
            let (_, mut prng) = engine_setup(i as u8);
            let simulated = engine::simulate(statement, challenge, &mut prng).unwrap();
            assert!(engine::accepts(statement, &simulated), "statement {i}");
            assert_eq!(simulated.body.challenge, challenge);
            let (or_count, response_count) = statement.proof_shape();
            assert_eq!(simulated.body.or_challenges.len(), or_count);
            assert_eq!(simulated.body.responses.len(), response_count);
            // The acceptance test is not vacuous: touch one response.
            let mut broken = engine::simulate(statement, challenge, &mut prng).unwrap();
            broken.body.responses[0] += Scalar::ONE;
            assert!(!engine::accepts(statement, &broken));
        }
    }
}

#[test]
fn honest_and_simulated_conversations_have_the_same_form() {
    let (c, o) = committed(1, 17u64);
    let honest_formula = Formula::Or(vec![
        value_leaf(&c, &o, 16, false),
        value_leaf(&c, &o, 17, true),
        value_leaf(&c, &o, 18, false),
    ]);
    let challenge = Scalar::from(77u64);
    let (_, mut prng) = engine_setup(1);
    let honest = engine::converse(&honest_formula, challenge, &mut prng).unwrap();
    let simulated = engine::simulate(&honest_formula, challenge, &mut prng).unwrap();
    assert!(engine::accepts(&honest_formula, &honest));
    assert!(engine::accepts(&honest_formula, &simulated));
    assert_eq!(honest.commitments.len(), simulated.commitments.len());
    assert_eq!(
        honest.body.or_challenges.len(),
        simulated.body.or_challenges.len()
    );
    assert_eq!(honest.body.responses.len(), simulated.body.responses.len());
    // In both, the branch challenges are an additive sharing of the root
    // challenge and nothing else relates them.
    for conversation in [&honest, &simulated] {
        let partial: Scalar = conversation.body.or_challenges.iter().sum();
        assert_ne!(partial, challenge);
    }
}

#[test]
fn proofs_do_not_contain_the_witness() {
    let secret = AttributeValue::from(0xDEAD_BEEF_CAFE_F00Du64);
    let (c, o) = committed(1, secret.clone());
    let set = [secret.clone(), AttributeValue::from(5u64)];
    let proofs = [
        prove_opening(&mut rng(2), &ctx(), &c, &o).unwrap(),
        prove_value(&mut rng(2), &ctx(), &c, &o, &secret).unwrap(),
        prove_different_value(&mut rng(2), &ctx(), &c, &o, &1u64.into()).unwrap(),
        prove_membership(&mut rng(2), &ctx(), &c, &o, &set).unwrap(),
    ];
    let needles: [Vec<u8>; 4] = [
        o.value_scalar.to_bytes().to_vec(),
        o.blinding.to_bytes().to_vec(),
        0xDEAD_BEEF_CAFE_F00Du64.to_le_bytes().to_vec(),
        0xDEAD_BEEF_CAFE_F00Du64.to_be_bytes().to_vec(),
    ];
    for proof in &proofs {
        let bytes = proof.to_bytes();
        for needle in &needles {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle.as_slice()));
        }
        assert!(!format!("{proof:?}").contains("cafe"));
    }
}

// ---------------------------------------------------------------- encoding

#[test]
fn encoding_round_trips_and_every_mutation_is_rejected() {
    let (c, o) = committed(1, 3u64);
    let set: Vec<AttributeValue> = (1u64..=4).map(Into::into).collect();
    let proof = prove_membership(&mut rng(2), &ctx(), &c, &o, &set).unwrap();
    let bytes = proof.to_bytes();
    assert_eq!(&bytes[..5], b"LGZG\x01");
    // challenge + 3 OR challenges + 4 responses, two u16 counts, header.
    assert_eq!(bytes.len(), 5 + 32 + 2 + 3 * 32 + 2 + 4 * 32);
    let parsed = SigmaProof::from_bytes(&bytes).unwrap();
    assert_eq!(parsed, proof);
    assert_eq!(proof.to_string().parse::<SigmaProof>().unwrap(), proof);
    let json = serde_json::to_string(&proof).unwrap();
    assert_eq!(serde_json::from_str::<SigmaProof>(&json).unwrap(), proof);

    // Every single-byte change, in three bit positions, is rejected, by
    // the parser or by the verifier.
    for index in 0..bytes.len() {
        for mask in [0x01u8, 0x10, 0x80] {
            let mut mutated = bytes.clone();
            mutated[index] ^= mask;
            let accepted = SigmaProof::from_bytes(&mutated)
                .and_then(|p| verify_membership(&ctx(), &c, &set, &p))
                .is_ok();
            assert!(!accepted, "byte {index} mask {mask:#x}");
        }
    }
    // Truncations and extensions.
    for cut in 0..bytes.len() {
        assert!(SigmaProof::from_bytes(&bytes[..cut]).is_err());
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(SigmaProof::from_bytes(&longer).unwrap_err().is_malformed());
    // Version and magic.
    let mut other = bytes.clone();
    other[4] = 2;
    assert!(SigmaProof::from_bytes(&other).unwrap_err().is_unsupported());
    other[4] = 1;
    other[0] = b'X';
    assert!(SigmaProof::from_bytes(&other).unwrap_err().is_malformed());
    // A scalar equal to the group order (non-canonical zero).
    let order = crate::encoding::hex_decode(
        "edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010",
    )
    .unwrap();
    let mut non_canonical = bytes.clone();
    non_canonical[5..37].copy_from_slice(&order);
    assert!(
        SigmaProof::from_bytes(&non_canonical)
            .unwrap_err()
            .is_malformed()
    );
    // A count larger than the limit is refused before any allocation.
    let mut huge = bytes[..37].to_vec();
    huge.extend_from_slice(&[0xff, 0xff]);
    assert!(SigmaProof::from_bytes(&huge).is_err());
}

#[test]
fn a_proof_with_the_wrong_number_of_scalars_is_rejected() {
    let (c, o) = committed(1, 3u64);
    let set: Vec<AttributeValue> = (1u64..=4).map(Into::into).collect();
    let member = prove_membership(&mut rng(2), &ctx(), &c, &o, &set).unwrap();
    let opening = prove_opening(&mut rng(2), &ctx(), &c, &o).unwrap();
    assert!(
        verify_opening(&ctx(), &c, &member)
            .unwrap_err()
            .is_verification_failure()
    );
    assert!(
        verify_membership(&ctx(), &c, &set, &opening)
            .unwrap_err()
            .is_verification_failure()
    );
    assert!(verify_bit(&ctx(), &c, &member).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
        if let Ok(proof) = SigmaProof::from_bytes(&bytes) {
            let (c, _) = committed(1, 3u64);
            let set = [AttributeValue::from(3u64), AttributeValue::from(4u64)];
            prop_assert!(verify_opening(&ctx(), &c, &proof).is_err());
            prop_assert!(verify_membership(&ctx(), &c, &set, &proof).is_err());
            prop_assert!(verify_bit(&ctx(), &c, &proof).is_err());
        }
    }

    #[test]
    fn well_framed_random_scalars_never_verify(
        seed in any::<[u8; 32]>(),
        or_count in 0usize..4,
        response_count in 0usize..5,
    ) {
        // Canonical scalars in a correct frame: the parser accepts them,
        // the verifier must not.
        let mut source = DeterministicRng::from_seed(seed);
        let mut scalar = || crate::zk::group::random_scalar(&mut source).unwrap();
        let body = ProofBody {
            challenge: scalar(),
            or_challenges: (0..or_count).map(|_| scalar()).collect(),
            responses: (0..response_count).map(|_| scalar()).collect(),
        };
        let mut bytes = b"LGZG\x01".to_vec();
        body.encode(&mut bytes).unwrap();
        let proof = SigmaProof::from_bytes(&bytes).unwrap();
        let (c, _) = committed(1, 1u64);
        let set = [AttributeValue::from(0u64), AttributeValue::from(1u64)];
        prop_assert!(verify_opening(&ctx(), &c, &proof).is_err());
        prop_assert!(verify_value(&ctx(), &c, &1u64.into(), &proof).is_err());
        prop_assert!(verify_bit(&ctx(), &c, &proof).is_err());
        prop_assert!(verify_membership(&ctx(), &c, &set, &proof).is_err());
    }

    #[test]
    fn membership_is_complete_for_random_sets(
        values in proptest::collection::btree_set(any::<u64>(), 1..12),
        pick in any::<prop::sample::Index>(),
        seed in any::<u8>(),
    ) {
        let set: Vec<AttributeValue> = values.iter().copied().map(Into::into).collect();
        let member = *values.iter().nth(pick.index(values.len())).unwrap();
        let (c, o) = committed(seed, member);
        let proof = prove_membership(&mut rng(seed.wrapping_add(1)), &ctx(), &c, &o, &set).unwrap();
        prop_assert!(verify_membership(&ctx(), &c, &set, &proof).is_ok());
        // A value outside the set is refused.
        let outsider = values.iter().max().unwrap().wrapping_add(1);
        if !values.contains(&outsider) {
            let (c2, o2) = committed(seed, outsider);
            prop_assert!(prove_membership(&mut rng(3), &ctx(), &c2, &o2, &set).is_err());
            prop_assert!(verify_membership(&ctx(), &c2, &set, &proof).is_err());
        }
    }
}

/// `Element` is only used through the helpers above; keep the import
/// honest.
#[test]
fn relations_use_the_derived_generators() {
    let g: Element = relations::g().unwrap();
    let h: Element = relations::h().unwrap();
    assert_ne!(g.bytes, h.bytes);
    assert_eq!(
        pedersen_commit(&Scalar::ONE, &Scalar::ZERO).unwrap(),
        g.point
    );
    assert_eq!(
        pedersen_commit(&Scalar::ZERO, &Scalar::ONE).unwrap(),
        h.point
    );
}

#[test]
fn the_prover_refuses_a_claimed_value_of_another_kind() {
    // Regression: prove_value compared scalars only, so a commitment to
    // Unsigned(5) "opened to" Signed(5) (and Unsigned(1) to Boolean(true)).
    let (c, o) = committed(91, 5u64);
    let mut r = rng(92);
    let refused = prove_value(&mut r, &ctx(), &c, &o, &AttributeValue::Signed(5)).unwrap_err();
    assert!(refused.is_not_satisfied(), "{refused:?}");
    let (one, one_opening) = committed(93, 1u64);
    for claimed in [AttributeValue::Boolean(true), AttributeValue::Signed(1)] {
        let refused = prove_value(&mut r, &ctx(), &one, &one_opening, &claimed).unwrap_err();
        assert!(refused.is_not_satisfied(), "{claimed:?}: {refused:?}");
        let refused = prove_membership(
            &mut r,
            &ctx(),
            &one,
            &one_opening,
            std::slice::from_ref(&claimed),
        )
        .unwrap_err();
        assert!(refused.is_not_satisfied(), "{claimed:?}: {refused:?}");
        let refused =
            prove_different_value(&mut r, &ctx(), &one, &one_opening, &claimed).unwrap_err();
        assert!(refused.is_not_satisfied(), "{claimed:?}: {refused:?}");
    }
    // The matching kind still proves and verifies.
    let proof = prove_value(&mut r, &ctx(), &c, &o, &AttributeValue::Unsigned(5)).unwrap();
    verify_value(&ctx(), &c, &AttributeValue::Unsigned(5), &proof).unwrap();
}
