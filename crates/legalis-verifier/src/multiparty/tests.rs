//! Tests of secure multi-party evaluation, against legalis-core's
//! `applicability::assess` on the same facts in plain text.

use super::*;
use crate::private_eval::tests::{corpus, fact_grid, oracle};
use legalis_core::{Condition, Effect, EffectType};
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};

fn dealer(parties: u8, seed: u8) -> Result<TrustedDealer, VerifierError> {
    Ok(TrustedDealer::with_rng(
        parties,
        Box::new(DeterministicRng::from_seed([seed; 32])),
    )?)
}

fn evaluate(
    statute: &Statute,
    inputs: &[PartyInput],
    seed: u8,
) -> Result<MultiPartyOutcome, VerifierError> {
    let parties = u8::try_from(inputs.len()).unwrap_or(0);
    secure_multiparty_evaluation_with(
        statute,
        inputs,
        None,
        dealer(parties, seed)?,
        &mut DeterministicRng::from_seed([seed.wrapping_add(100); 32]),
    )
}

fn parties(age: u32, income: u64) -> Vec<PartyInput> {
    vec![
        PartyInput::new("registry").with_age(age),
        PartyInput::new("tax office").with_income(income),
        PartyInput::new("auditor"),
    ]
}

#[test]
fn verdict_agrees_with_assess_on_every_boundary() -> Result<(), VerifierError> {
    let mut seed = 0u8;
    for statute in corpus() {
        for (age, income) in fact_grid() {
            seed = seed.wrapping_add(1);
            let outcome = evaluate(&statute, &parties(age, income), seed)?;
            assert_eq!(
                Some(outcome.evaluation.applies),
                oracle(&statute, age, income),
                "{} at age {age}, income {income}",
                statute.id
            );
            outcome.evaluation.check_transcript(&statute)?;
        }
    }
    Ok(())
}

#[test]
fn the_public_output_depends_only_on_the_verdict() -> Result<(), VerifierError> {
    // The comparison count is fixed by the statute whatever the facts; the
    // commitments hide the facts (they differ even for equal facts).
    let statute = corpus()
        .into_iter()
        .find(|s| s.id == "both")
        .ok_or_else(|| VerifierError::invalid_input("corpus"))?;
    let a = evaluate(&statute, &parties(70, 10_000), 1)?.evaluation;
    let b = evaluate(&statute, &parties(99, 29_999), 2)?.evaluation;
    let c = evaluate(&statute, &parties(70, 10_000), 3)?.evaluation;
    assert!(a.applies && b.applies);
    assert_eq!(a.comparisons, b.comparisons);
    assert_eq!(a.comparisons, 2);
    assert_ne!(a.input_commitments, c.input_commitments);
    let refused = evaluate(&statute, &parties(30, 10_000), 4)?.evaluation;
    assert!(!refused.applies);
    assert_eq!(refused.comparisons, a.comparisons);
    // The secret facts appear nowhere in the public result.
    let text = format!("{a:?}");
    assert!(!text.contains("10000"), "{text}");
    Ok(())
}

#[test]
fn openings_bind_each_party_to_its_facts() -> Result<(), VerifierError> {
    let statute = corpus()
        .into_iter()
        .find(|s| s.id == "both")
        .ok_or_else(|| VerifierError::invalid_input("corpus"))?;
    let outcome = evaluate(&statute, &parties(70, 12_345), 9)?;
    let evaluation = &outcome.evaluation;
    let registry = &outcome.openings[0];
    let tax = &outcome.openings[1];
    assert_eq!(
        evaluation.open_input("registry", &registry.opening)?,
        (Some(70), None)
    );
    assert_eq!(
        evaluation.open_input("tax office", &tax.opening)?,
        (None, Some(12_345))
    );
    // One party's opening does not open another's commitment.
    assert!(evaluation.open_input("registry", &tax.opening).is_err());
    assert!(evaluation.open_input("nobody", &tax.opening).is_err());
    assert_eq!(
        evaluation.suppliers.get("age").map(String::as_str),
        Some("registry")
    );
    // Debug output never shows the private facts.
    let debug = format!("{:?} {:?}", parties(70, 12_345), outcome.openings);
    assert!(!debug.contains("12345") && !debug.contains("70"), "{debug}");
    Ok(())
}

#[test]
fn signed_transcripts_verify_and_edits_are_rejected() -> Result<(), VerifierError> {
    let statute = corpus()
        .into_iter()
        .find(|s| s.id == "exception")
        .ok_or_else(|| VerifierError::invalid_input("corpus"))?;
    let key = SigningKey::generate(SignatureAlgorithm::default())?;
    let evaluation = evaluate(&statute, &parties(30, 200_000), 5)?.evaluation;
    assert!(!evaluation.applies);
    let signature = evaluation.sign(&key)?;
    evaluation.verify_signature(&statute, key.public_key(), &signature)?;

    let mut flipped = evaluation.clone();
    flipped.applies = true;
    assert!(
        flipped
            .verify_signature(&statute, key.public_key(), &signature)
            .is_err()
    );
    let mut other = statute.clone();
    other.title = "Other".to_string();
    assert!(
        evaluation
            .verify_signature(&other, key.public_key(), &signature)
            .is_err()
    );
    let other_key = SigningKey::generate(SignatureAlgorithm::default())?;
    assert!(
        evaluation
            .verify_signature(&statute, other_key.public_key(), &signature)
            .is_err()
    );
    let foreign = key.sign(
        contexts::DISTRIBUTED_RESULT,
        evaluation.transcript_digest.as_ref(),
    )?;
    assert!(
        evaluation
            .verify_signature(&statute, key.public_key(), &foreign)
            .is_err()
    );
    Ok(())
}

#[test]
fn undetermined_ambiguous_and_unsupported_evaluations_are_refused() -> Result<(), VerifierError> {
    let statute = corpus()
        .into_iter()
        .find(|s| s.id == "both")
        .ok_or_else(|| VerifierError::invalid_input("corpus"))?;
    // Nobody supplies the income: undetermined, not "does not apply".
    let missing = [PartyInput::new("a").with_age(70), PartyInput::new("b")];
    assert!(matches!(
        evaluate(&statute, &missing, 1),
        Err(VerifierError::InvalidInput { ref reason }) if reason.contains("undetermined")
    ));
    // Two parties claim the same fact.
    let twice = [
        PartyInput::new("a").with_age(70).with_income(1),
        PartyInput::new("b").with_income(2),
    ];
    assert!(evaluate(&statute, &twice, 1).is_err());
    // Duplicate names, a single party, a dealer for another size.
    let dup = [
        PartyInput::new("a").with_age(70),
        PartyInput::new("a").with_income(1),
    ];
    assert!(evaluate(&statute, &dup, 1).is_err());
    let alone = [PartyInput::new("a").with_age(70).with_income(1)];
    assert!(evaluate(&statute, &alone, 1).is_err());
    assert!(
        secure_multiparty_evaluation_with(
            &statute,
            &parties(70, 1),
            None,
            dealer(2, 1)?,
            &mut DeterministicRng::from_seed([0; 32]),
        )
        .is_err()
    );
    // A condition the protocol cannot compare.
    let custom = Statute::new("c", "c", Effect::new(EffectType::Grant, "x"))
        .with_precondition(Condition::has_attribute("citizen"));
    assert!(evaluate(&custom, &parties(70, 1), 1).is_err_and(|e| e.is_unsupported()));
    Ok(())
}

/// Incomes above 2^53 are compared and committed exactly.
#[test]
fn large_incomes_are_exact() -> Result<(), VerifierError> {
    let threshold = 9_007_199_254_740_993u64; // 2^53 + 1
    let statute = Statute::new("big", "Big", Effect::new(EffectType::Grant, "x"))
        .with_precondition(Condition::income(ComparisonOp::GreaterOrEqual, threshold));
    for (income, applies) in [(threshold - 1, false), (threshold, true), (u64::MAX, true)] {
        let outcome = evaluate(&statute, &parties(30, income), 77)?;
        assert_eq!(outcome.evaluation.applies, applies, "{income}");
        assert_eq!(
            outcome
                .evaluation
                .open_input("tax office", &outcome.openings[1].opening)?,
            (None, Some(income))
        );
    }
    Ok(())
}

#[test]
fn unconditional_statute_needs_no_computation() -> Result<(), VerifierError> {
    let statute = Statute::new("u", "u", Effect::new(EffectType::Grant, "x"));
    let evaluation = evaluate(&statute, &parties(1, 1), 1)?.evaluation;
    assert!(evaluation.applies);
    assert_eq!((evaluation.comparisons, evaluation.multiplications), (0, 0));
    Ok(())
}

#[test]
fn system_random_entry_point_works() -> Result<(), VerifierError> {
    let statute = corpus()
        .into_iter()
        .find(|s| s.id == "or-not")
        .ok_or_else(|| VerifierError::invalid_input("corpus"))?;
    let outcome = secure_multiparty_evaluation(&statute, &parties(40, 60_000), None)?;
    assert_eq!(
        Some(outcome.evaluation.applies),
        oracle(&statute, 40, 60_000)
    );
    Ok(())
}
