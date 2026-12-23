//! Tests of the zero-knowledge circuit, prover and verifier.

use super::*;
use crate::clock::FixedClock;
use legalis_crypto::rand::DeterministicRng;
use proptest::prelude::*;
use std::sync::OnceLock;

fn rng(seed: u8) -> DeterministicRng {
    DeterministicRng::from_seed([seed; 32])
}

fn age_at_least(n: u32) -> Condition {
    Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: n,
    }
}

fn circuit(c: &Condition) -> ZkCircuit {
    match ZkCircuit::try_from_condition(c) {
        Ok(circuit) => circuit,
        Err(e) => panic!("condition should compile: {e}"),
    }
}

fn witness(pairs: &[(&str, i64)]) -> PrivateWitness {
    let mut w = PrivateWitness::new();
    for (k, v) in pairs {
        w.set(*k, *v);
    }
    w
}

fn prover() -> ZkProver {
    let prover = ZkProver::new(ZkProofSystem::Bulletproof);
    match FixedClock::from_unix_seconds(1_750_000_000) {
        Some(c) => prover.with_clock(Arc::new(c)),
        None => prover,
    }
}

fn verifier() -> ZkVerifier {
    ZkVerifier::new(ZkProofSystem::Bulletproof)
}

fn prove(c: &ZkCircuit, w: &PrivateWitness, seed: u8) -> Result<ZkProof, ZkError> {
    prover().prove_with_rng(&mut rng(seed), c, w)
}

/// One valid proof of `age >= 18` for age 25, shared by the mutation tests.
fn valid_proof() -> &'static (ZkCircuit, ZkProof) {
    static PROOF: OnceLock<(ZkCircuit, ZkProof)> = OnceLock::new();
    PROOF.get_or_init(|| {
        let c = circuit(&age_at_least(18));
        match prove(&c, &witness(&[("age", 25)]), 1) {
            Ok(p) => (c, p),
            Err(e) => panic!("valid proof: {e}"),
        }
    })
}

#[test]
fn test_zkproof_creation() {
    let proof = ZkProof::new_at(ZkProofSystem::Bulletproof, vec![1, 2, 3], vec![4, 5, 6], 7);
    assert_eq!(proof.system, ZkProofSystem::Bulletproof);
    assert_eq!(proof.size(), 6);
    assert!(proof.is_compact());
    assert_eq!(proof.timestamp, 7);
    // Framed: moving a byte between the parts changes the digest.
    let moved = ZkProof::new_at(ZkProofSystem::Bulletproof, vec![1, 2], vec![3, 4, 5, 6], 7);
    assert_ne!(proof.commitment, moved.commitment);
}

#[test]
fn age_circuit_carries_a_numeric_threshold() {
    let c = circuit(&age_at_least(18));
    assert_eq!(c.num_constraints(), 1);
    assert_eq!(c.num_private_inputs(), 1);
    assert_eq!(c.num_public_inputs(), 1);
    assert_eq!(c.public_input_value("threshold_18"), Some(18));
    let income = circuit(&Condition::Income {
        operator: ComparisonOp::LessThan,
        value: 50_000,
    });
    assert_eq!(income.public_input_value("threshold_50000"), Some(50_000));
}

// 0.1.6 silently turned these into an unprovable Custom constraint.
#[test]
fn unsupported_conditions_do_not_compile() {
    for c in [
        Condition::DateRange {
            start: None,
            end: None,
        },
        Condition::has_attribute("citizen"),
        Condition::custom("anything"),
        Condition::And(
            Box::new(age_at_least(18)),
            Box::new(Condition::has_attribute("x")),
        ),
    ] {
        assert!(matches!(
            ZkCircuit::try_from_condition(&c),
            Err(ZkError::InvalidCircuit(_))
        ));
        let lenient = ZkCircuit::from_condition(&c);
        assert!(matches!(
            prove(&lenient, &witness(&[("age", 30)]), 1),
            Err(ZkError::InvalidCircuit(_))
        ));
        assert!(matches!(
            verifier().verify(&lenient, &valid_proof().1),
            Err(ZkError::InvalidCircuit(_))
        ));
    }
}

#[test]
fn too_deep_conditions_do_not_compile() {
    let mut c = age_at_least(18);
    for _ in 0..40 {
        c = Condition::Not(Box::new(c));
    }
    assert!(matches!(
        ZkCircuit::try_from_condition(&c),
        Err(ZkError::InvalidCircuit(_))
    ));
}

#[test]
fn test_complex_circuit() {
    let c = Condition::And(
        Box::new(age_at_least(18)),
        Box::new(Condition::Income {
            operator: ComparisonOp::LessThan,
            value: 50000,
        }),
    );
    let circuit = circuit(&c);
    assert_eq!(circuit.num_constraints(), 3);
    let ok = prove(&circuit, &witness(&[("age", 30), ("income", 40_000)]), 2);
    let ok = ok.unwrap();
    assert!(verifier().verify(&circuit, &ok).unwrap());
    assert!(matches!(
        prove(&circuit, &witness(&[("age", 30), ("income", 60_000)]), 2),
        Err(e) if e.is_not_satisfied()
    ));
    assert!(matches!(
        prove(&circuit, &witness(&[("age", 17), ("income", 40_000)]), 2),
        Err(e) if e.is_not_satisfied()
    ));
}

#[test]
fn or_and_not_follow_their_truth_tables() {
    let or = circuit(&Condition::Or(
        Box::new(age_at_least(65)),
        Box::new(Condition::ResidencyDuration {
            operator: ComparisonOp::GreaterOrEqual,
            months: 120,
        }),
    ));
    let not = circuit(&Condition::Not(Box::new(Condition::Age {
        operator: ComparisonOp::LessThan,
        value: 18,
    })));
    // (age, months, or-holds)
    for (age, months, holds) in [(70, 0, true), (30, 150, true), (30, 10, false)] {
        let w = witness(&[("age", age), ("residency_months", months)]);
        match prove(&or, &w, 3) {
            Ok(p) => {
                assert!(holds);
                assert!(verifier().verify(&or, &p).unwrap());
            }
            Err(e) if e.is_not_satisfied() => assert!(!holds),
            Err(e) => panic!("{e}"),
        }
    }
    assert!(prove(&not, &witness(&[("age", 18)]), 4).is_ok());
    assert!(matches!(
        prove(&not, &witness(&[("age", 17)]), 4),
        Err(e) if e.is_not_satisfied()
    ));
}

#[test]
fn test_prover_and_verifier() {
    let (c, proof) = valid_proof();
    assert!(verifier().verify(c, proof).unwrap());
    assert_eq!(proof.timestamp, 1_750_000_000);
}

// 0.1.6 "proved" age >= 18 for age 10 (a hash of the witness).
#[test]
fn an_unsatisfied_witness_gives_no_proof() {
    let c = circuit(&age_at_least(18));
    for age in [0, 10, 17] {
        assert!(matches!(
            prove(&c, &witness(&[("age", age)]), 5),
            Err(e) if e.is_not_satisfied()
        ));
    }
    // The boundary is exact.
    assert!(prove(&c, &witness(&[("age", 18)]), 5).is_ok());
}

#[test]
fn proofs_are_randomised_and_do_not_reveal_the_value() {
    let c = circuit(&age_at_least(18));
    let a = prove(&c, &witness(&[("age", 25)]), 6).unwrap();
    let b = prove(&c, &witness(&[("age", 25)]), 7).unwrap();
    let older = prove(&c, &witness(&[("age", 90)]), 6).unwrap();
    // Same witness, different randomness: unrelated proofs (0.1.6 gave a
    // fixed hash of the witness that anyone could recompute per age).
    assert_ne!(a.proof_data, b.proof_data);
    // The size does not depend on the value.
    assert_eq!(a.proof_data.len(), older.proof_data.len());
    // The public inputs are the statement only: the same for every age.
    assert_eq!(a.public_inputs, older.public_inputs);
    let witness_debug = format!("{:?}", witness(&[("age", 25)]));
    assert!(!witness_debug.contains("25"));
}

#[test]
fn test_missing_and_invalid_witness() {
    let c = circuit(&age_at_least(18));
    assert!(matches!(
        prove(&c, &PrivateWitness::new(), 8),
        Err(ZkError::MissingWitness(_))
    ));
    assert!(matches!(
        prove(&c, &witness(&[("age", -5)]), 8),
        Err(e) if e.is_invalid_witness()
    ));
}

#[test]
fn test_system_mismatch_and_unsupported_systems() {
    let (c, proof) = valid_proof();
    assert!(matches!(
        ZkVerifier::new(ZkProofSystem::Stark).verify(c, proof),
        Err(ZkError::SystemMismatch { .. })
    ));
    for system in [
        ZkProofSystem::Snark,
        ZkProofSystem::Stark,
        ZkProofSystem::Groth16,
        ZkProofSystem::Plonk,
    ] {
        assert!(!system.is_supported());
        assert!(matches!(
            ZkProver::new(system).prove(c, &witness(&[("age", 25)])),
            Err(e) if e.is_unsupported()
        ));
        let mut relabelled = proof.clone();
        relabelled.system = system;
        assert!(matches!(
            ZkVerifier::new(system).verify(c, &relabelled),
            Err(e) if e.is_unsupported()
        ));
    }
}

// 0.1.6 accepted any non-empty proof_data.
#[test]
fn random_bytes_and_flipped_bits_are_rejected() {
    let (c, proof) = valid_proof();
    let v = verifier();
    let mut source = rng(9);
    for len in [1usize, 32, proof.proof_data.len()] {
        let mut bytes = vec![0u8; len];
        if source.fill_bytes(&mut bytes).is_err() {
            panic!("rng");
        }
        let forged = ZkProof::new_at(proof.system, bytes, proof.public_inputs.clone(), 0);
        assert!(!v.verify(c, &forged).unwrap());
    }
    // A flipped bit anywhere in the proof data (with a recomputed digest)
    // or in the digest itself.
    for i in (0..proof.proof_data.len()).step_by(7) {
        let mut data = proof.proof_data.clone();
        data[i] ^= 0x01;
        let forged = ZkProof::new_at(proof.system, data, proof.public_inputs.clone(), 0);
        assert!(!v.verify(c, &forged).unwrap(), "flip at {i}");
    }
    let mut digest = proof.clone();
    digest.commitment.replace_range(0..1, "x");
    assert!(!v.verify(c, &digest).unwrap());
    let empty = ZkProof::new_at(proof.system, Vec::new(), Vec::new(), 0);
    assert!(!v.verify(c, &empty).unwrap());
}

#[test]
fn a_proof_does_not_transfer_to_another_circuit_subject_or_nonce() {
    let (_, proof) = valid_proof();
    let v = verifier();
    assert!(!v.verify(&circuit(&age_at_least(21)), proof).unwrap());
    assert!(
        !v.verify(&circuit(&age_at_least(18)).with_subject("statute-2"), proof)
            .unwrap()
    );

    let nonce_a = [0xa5u8; 32];
    let nonce_b = [0x5au8; 32];
    let c_a = circuit(&age_at_least(18)).with_nonce(nonce_a);
    let fresh = prove(&c_a, &witness(&[("age", 25)]), 10).unwrap();
    assert!(v.verify(&c_a, &fresh).unwrap());
    assert!(
        !v.verify(&circuit(&age_at_least(18)).with_nonce(nonce_b), &fresh)
            .unwrap()
    );
    assert!(!v.verify(&circuit(&age_at_least(18)), &fresh).unwrap());
    // A nonce of the wrong length is a circuit error.
    assert!(matches!(
        circuit(&age_at_least(18)).with_nonce([1u8; 3]).statement(),
        Err(ZkError::InvalidCircuit(_))
    ));
}

#[test]
fn trusted_commitments_bind_the_real_value() {
    let c = circuit(&age_at_least(18));
    let v = verifier();
    // The issuer committed the applicant's real age, 10.
    let mut issued = zk::Witness::new();
    issued
        .commit_with(&mut rng(11), "age", AttributeValue::Unsigned(10))
        .unwrap();
    let trusted = issued.commitments();
    // The applicant cannot prove >= 18 from those openings ...
    assert!(matches!(
        prover().prove_committed_with_rng(&mut rng(14), &c, &issued),
        Err(e) if e.is_not_satisfied()
    ));
    // ... and a proof over a fresh commitment to 25 verifies on its own
    // commitments but not against the issuer's.
    let cheat = prove(&c, &witness(&[("age", 25)]), 12).unwrap();
    assert!(v.verify(&c, &cheat).unwrap());
    assert!(!v.verify_with_commitments(&c, &cheat, &trusted).unwrap());

    let mut honest = zk::Witness::new();
    honest
        .commit_with(&mut rng(13), "age", AttributeValue::Unsigned(40))
        .unwrap();
    let proof = prover()
        .prove_committed_with_rng(&mut rng(15), &c, &honest)
        .unwrap();
    assert!(
        v.verify_with_commitments(&c, &proof, &honest.commitments())
            .unwrap()
    );
}

#[test]
fn hand_built_circuits() {
    let v = verifier();
    let mut literal = ZkCircuit::new();
    literal.add_private_input("age".into());
    literal.add_constraint(Constraint::Comparison {
        left: "age".into(),
        right: "18".into(),
        op: ComparisonOp::GreaterOrEqual,
    });
    let p = prove(&literal, &witness(&[("age", 30)]), 14).unwrap();
    assert!(v.verify(&literal, &p).unwrap());

    let mut range = ZkCircuit::new();
    range.add_constraint(Constraint::Range {
        variable: "income".into(),
        min: 100,
        max: 200,
    });
    assert!(prove(&range, &witness(&[("income", 150)]), 15).is_ok());
    assert!(matches!(
        prove(&range, &witness(&[("income", 250)]), 15),
        Err(e) if e.is_not_satisfied()
    ));

    let mut unnamed = ZkCircuit::new();
    unnamed.add_public_input("threshold".into());
    unnamed.add_constraint(Constraint::Comparison {
        left: "age".into(),
        right: "threshold".into(),
        op: ComparisonOp::GreaterOrEqual,
    });
    assert!(matches!(
        prove(&unnamed, &witness(&[("age", 30)]), 16),
        Err(ZkError::InvalidCircuit(_))
    ));
    unnamed.add_public_input_value("threshold", 21);
    assert!(prove(&unnamed, &witness(&[("age", 30)]), 16).is_ok());

    let mut custom = ZkCircuit::new();
    custom.add_constraint(Constraint::Custom {
        description: "x".into(),
    });
    assert!(matches!(
        prove(&custom, &witness(&[]), 17),
        Err(e) if e.is_unsupported()
    ));
    let mut dangling = ZkCircuit::new();
    dangling.add_constraint(Constraint::And { operands: 2 });
    assert!(matches!(
        prove(&dangling, &witness(&[]), 17),
        Err(ZkError::InvalidCircuit(_))
    ));
    assert!(matches!(
        prove(&ZkCircuit::new(), &witness(&[]), 17),
        Err(ZkError::InvalidCircuit(_))
    ));
}

#[test]
fn test_proof_system_display() {
    assert_eq!(ZkProofSystem::Snark.to_string(), "zk-SNARK");
    assert_eq!(ZkProofSystem::Stark.to_string(), "zk-STARK");
    assert_eq!(ZkProofSystem::Groth16.to_string(), "Groth16");
}

#[test]
fn test_private_witness() {
    let mut w = PrivateWitness::new();
    assert!(w.is_empty());
    w.set("age", 30);
    w.set("income", 50000);
    assert_eq!(w.len(), 2);
    assert!(w.has("age"));
    assert_eq!(w.get("age"), Some(30));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    // Mutating a valid proof never panics and never verifies.
    #[test]
    fn mutated_proofs_never_verify(
        edits in prop::collection::vec((any::<usize>(), any::<u8>(), any::<bool>()), 1..4),
        in_public in any::<bool>(),
    ) {
        let (c, proof) = valid_proof();
        let mut data = proof.proof_data.clone();
        let mut public = proof.public_inputs.clone();
        let target = if in_public { &mut public } else { &mut data };
        let mut changed = false;
        for (pos, byte, truncate) in edits {
            if target.is_empty() {
                break;
            }
            let i = pos % target.len();
            if truncate {
                target.truncate(i);
                changed = true;
            } else if target[i] != byte {
                target[i] = byte;
                changed = true;
            }
        }
        prop_assume!(changed);
        let forged = ZkProof::new_at(proof.system, data, public, 0);
        prop_assert!(!verifier().verify(c, &forged).unwrap_or(false));
    }
}
