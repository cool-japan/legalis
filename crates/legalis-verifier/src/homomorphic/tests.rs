//! Tests of sealed statutes and of evaluation with encrypted thresholds.

use super::*;
use crate::private_eval::tests::{corpus, oracle};
use legalis_core::{Condition, Effect, EffectType};
use legalis_crypto::aead::AeadAlgorithm;
use legalis_crypto::paillier::MIN_MODULUS_BITS;
use legalis_crypto::rand::DeterministicRng;
use proptest::prelude::*;

fn rng(seed: u8) -> DeterministicRng {
    DeterministicRng::from_seed([seed; 32])
}

fn paillier(seed: u8) -> Result<PaillierSecretKey, VerifierError> {
    Ok(PaillierSecretKey::generate_with(
        &mut rng(seed),
        MIN_MODULUS_BITS,
    )?)
}

fn aead_key(byte: u8) -> SymmetricKey {
    SymmetricKey::from_bytes(AeadAlgorithm::XChaCha20Poly1305, [byte; 32])
}

fn key_id() -> Result<KeyId, VerifierError> {
    Ok(KeyId::new("statutes:v1")?)
}

fn statute() -> Statute {
    let mut s = Statute::new(
        "secret-benefit",
        "Secret benefit",
        Effect::new(EffectType::Grant, "benefit").with_parameter("amount", "100"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
    s.discretion_logic = Some("internal".to_string());
    s
}

#[test]
fn sealed_statute_round_trips_and_wrong_keys_fail() -> Result<(), VerifierError> {
    let sealed = EncryptedStatute::seal(&statute(), &aead_key(1), &key_id()?)?;
    assert!(sealed.is_sealed());
    assert_eq!(sealed.scheme, ENCRYPTED_STATUTE_SCHEME);
    assert_eq!(
        sealed.public_params.get(PARAM_KEY_ID).map(String::as_str),
        Some("statutes:v1")
    );
    let opened = sealed.open(&aead_key(1))?;
    assert_eq!(
        legalis_core::digest::statute_digest(&opened)?,
        legalis_core::digest::statute_digest(&statute())?
    );
    assert_eq!(sealed.open_id(&aead_key(1))?, "secret-benefit");
    // The plaintext does not appear in the ciphertext.
    let needle = b"Secret benefit";
    assert!(
        !sealed
            .encrypted_data
            .windows(needle.len())
            .any(|w| w == needle)
    );
    // Another key fails authentication.
    assert!(matches!(
        sealed.open(&aead_key(2)),
        Err(VerifierError::Crypto(_))
    ));
    Ok(())
}

#[test]
fn swapped_tampered_legacy_and_empty_objects_are_refused() -> Result<(), VerifierError> {
    let key = aead_key(1);
    let a = EncryptedStatute::seal(&statute(), &key, &key_id()?)?;
    let mut other = statute();
    other.id = "other".to_string();
    let b = EncryptedStatute::seal(&other, &key, &key_id()?)?;
    let mut swapped = a.clone();
    swapped.encrypted_id = b.encrypted_id.clone();
    assert!(swapped.open(&key).is_err());

    let mut tampered = a.clone();
    if let Some(last) = tampered.encrypted_data.last_mut() {
        *last ^= 1;
    }
    assert!(tampered.open(&key).is_err());

    let mut renamed = a.clone();
    renamed
        .public_params
        .insert(PARAM_KEY_ID.to_string(), "statutes:v2".to_string());
    assert!(renamed.open(&key).is_err());

    let mut legacy = a.clone();
    legacy.scheme = LEGACY_XOR_SCHEME.to_string();
    assert!(legacy.open(&key).is_err_and(|e| e.is_unsupported()));

    #[allow(deprecated)]
    let empty = EncryptedStatute::new(&statute());
    assert!(!empty.is_sealed());
    assert!(empty.encrypted_data.is_empty() && empty.encrypted_id.is_empty());
    assert!(empty.open(&key).is_err());
    #[allow(deprecated)]
    let nothing = empty.homomorphic_verify();
    assert!(nothing.encrypted_result.is_empty());
    assert!(nothing.report().contains("no result"));
    Ok(())
}

/// Integers above 2^53 survive sealing exactly (RFC 8785 would have
/// written them as doubles).
#[test]
fn large_thresholds_survive_sealing() -> Result<(), VerifierError> {
    for value in [9_007_199_254_740_993u64, u64::MAX] {
        let statute = Statute::new("big", "Big", Effect::new(EffectType::Grant, "x"))
            .with_precondition(Condition::income(ComparisonOp::GreaterOrEqual, value));
        let sealed = EncryptedStatute::seal(&statute, &aead_key(3), &key_id()?)?;
        let opened = sealed.open(&aead_key(3))?;
        assert!(
            matches!(
                opened.preconditions.first(),
                Some(Condition::Income { value: v, .. }) if *v == value
            ),
            "{value}"
        );
    }
    Ok(())
}

/// A key, a valid encoding of conditions and a valid result.
type Fixture = (
    PaillierSecretKey,
    EncryptedConditions,
    Vec<u8>,
    EncryptedVerificationResult,
);

/// One key, one valid encoding of conditions and one valid result, made
/// once per test process (Paillier key generation is slow).
fn fixture() -> Option<&'static Fixture> {
    static FIXTURE: std::sync::OnceLock<Option<Fixture>> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| {
            let sk = paillier(21).ok()?;
            let mut r = rng(22);
            let statute = corpus().into_iter().find(|s| s.id == "or-not")?;
            let conditions =
                EncryptedConditions::encrypt(&statute, None, sk.public_key(), &mut r).ok()?;
            let bytes = conditions.to_bytes().ok()?;
            let result = conditions
                .evaluate(&SubjectFacts::new(Some(40), Some(60_000)), &mut r)
                .ok()?;
            Some((sk, conditions, bytes, result))
        })
        .as_ref()
}

#[derive(Debug, Clone)]
enum Mutation {
    Flip(usize, u8),
    Truncate(usize),
    Insert(usize, u8),
}

fn mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        (any::<usize>(), 1u8..=255).prop_map(|(i, b)| Mutation::Flip(i, b)),
        any::<usize>().prop_map(Mutation::Truncate),
        (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Mutation::Insert(i, b)),
    ]
}

fn mutate(bytes: &[u8], mutations: &[Mutation]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for m in mutations {
        let len = out.len().max(1);
        match *m {
            Mutation::Flip(i, b) => {
                if let Some(x) = out.get_mut(i % len) {
                    *x ^= b;
                }
            }
            Mutation::Truncate(i) => out.truncate(i % len),
            Mutation::Insert(i, b) => out.insert((i % len).min(out.len()), b),
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    /// Mutated valid encodings of conditions and of results (bytes flipped,
    /// cut or inserted) never panic, and a result whose length changed is
    /// always refused.
    #[test]
    fn mutated_encodings_never_panic(mutations in proptest::collection::vec(mutation(), 1..4)) {
        let Some((sk, conditions, bytes, result)) = fixture() else {
            return Err(TestCaseError::fail("fixture"));
        };
        let mutated = mutate(bytes, &mutations);
        let _ = EncryptedConditions::from_bytes(&mutated);
        let mut changed = result.clone();
        changed.encrypted_result = mutate(&result.encrypted_result, &mutations);
        let outcome = decrypt_verdict(sk, conditions, &changed);
        if changed.encrypted_result.len() != result.encrypted_result.len() {
            prop_assert!(outcome.is_err());
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    /// Mutated sealed bytes never panic and never open.
    #[test]
    fn mutated_sealed_statutes_never_open(index in 0usize..4096, flip in 1u8..=255, in_id in any::<bool>()) {
        let key = aead_key(1);
        let Ok(id) = key_id() else { return Err(TestCaseError::fail("key id")) };
        let Ok(mut sealed) = EncryptedStatute::seal(&statute(), &key, &id) else {
            return Err(TestCaseError::fail("seal"));
        };
        let target = if in_id { &mut sealed.encrypted_id } else { &mut sealed.encrypted_data };
        let i = index % target.len();
        target[i] ^= flip;
        prop_assert!(sealed.open(&key).is_err());
    }
}

/// The facts each statute of the corpus is checked on: one below, at and
/// above each of its constants (Paillier arithmetic is slow, so the full
/// grid of the multi-party tests is not used here).
fn boundary_facts(statute: &Statute) -> Result<Vec<(u32, u64)>, VerifierError> {
    let program = private_eval::compile(statute, None)?;
    let mut ages = vec![40u32];
    let mut incomes = vec![40_000u64];
    for leaf in &program.leaves {
        let around = [
            leaf.value.saturating_sub(1),
            leaf.value,
            leaf.value.saturating_add(1),
        ];
        match leaf.attribute {
            Attribute::Age => ages.extend(around.iter().filter_map(|&v| u32::try_from(v).ok())),
            Attribute::Income => incomes.extend(around),
        }
    }
    let mut out = Vec::new();
    for (i, &age) in ages.iter().enumerate() {
        out.push((age, incomes[i % incomes.len()]));
    }
    for (i, &income) in incomes.iter().enumerate() {
        out.push((ages[i % ages.len()], income));
    }
    Ok(out)
}

/// The decrypted signs reproduce legalis-core's `assess` on the boundaries
/// of every operator.
#[test]
fn decrypted_verdicts_equal_the_plaintext_computation() -> Result<(), VerifierError> {
    let sk = paillier(7)?;
    let pk = sk.public_key();
    let mut r = rng(8);
    for statute in corpus() {
        let conditions = EncryptedConditions::encrypt(&statute, None, pk, &mut r)?;
        for (age, income) in boundary_facts(&statute)? {
            let facts = SubjectFacts::new(Some(age), Some(income));
            let result = conditions.evaluate(&facts, &mut r)?;
            assert_eq!(result.scheme, BLINDED_COMPARISON_SCHEME);
            assert_eq!(
                Some(decrypt_verdict(&sk, &conditions, &result)?),
                oracle(&statute, age, income),
                "{} at age {age}, income {income}",
                statute.id
            );
        }
    }
    Ok(())
}

/// Hand-computed: age 70 against `age >= 65` gives d = 5, so the decrypted
/// value is r·5 + s with 1 ≤ r ≤ 2³² and 0 ≤ s < r: in [5, 6·2³² − 1].
/// Age 60 gives d = −5: in [−5·2³², −1].
#[test]
fn blinded_values_are_scaled_differences() -> Result<(), VerifierError> {
    let sk = paillier(9)?;
    let mut r = rng(10);
    let conditions = EncryptedConditions::encrypt(&statute(), None, sk.public_key(), &mut r)?;
    let decrypt_one = |age: u32, r: &mut DeterministicRng| -> Result<i128, VerifierError> {
        let result = conditions.evaluate(&SubjectFacts::new(Some(age), None), r)?;
        let mut reader = Reader::new(&result.encrypted_result);
        reader.magic(RESULT_MAGIC)?;
        assert_eq!(reader.count(8)?, 1);
        let c = Ciphertext::from_bytes(sk.public_key(), reader.bytes()?)?;
        Ok(sk.decrypt(&c)?.to_i128()?)
    };
    let two32 = 1i128 << 32;
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..4 {
        let v = decrypt_one(70, &mut r)?;
        assert!((5..6 * two32).contains(&v), "{v}");
        seen.insert(v);
        let v = decrypt_one(60, &mut r)?;
        assert!((-5 * two32..0).contains(&v), "{v}");
        let v = decrypt_one(65, &mut r)?;
        assert!((0..two32).contains(&v), "{v}");
    }
    // Fresh blinding every time: the same facts give different values.
    assert_eq!(seen.len(), 4);
    Ok(())
}

#[test]
fn keys_encodings_and_missing_facts_are_checked() -> Result<(), VerifierError> {
    let sk = paillier(11)?;
    let other = paillier(12)?;
    let mut r = rng(13);
    let statute = corpus()
        .into_iter()
        .find(|s| s.id == "both")
        .ok_or_else(|| VerifierError::invalid_input("corpus"))?;
    let conditions = EncryptedConditions::encrypt(&statute, None, sk.public_key(), &mut r)?;

    // Encoding round trip.
    let bytes = conditions.to_bytes()?;
    let decoded = EncryptedConditions::from_bytes(&bytes)?;
    let facts = SubjectFacts::new(Some(70), Some(10_000));
    let result = decoded.evaluate(&facts, &mut r)?;
    assert!(decrypt_verdict(&sk, &conditions, &result)?);
    // The thresholds are not in the encoding in plain text.
    assert!(!bytes.windows(8).any(|w| w == 30_000u64.to_be_bytes()));

    // Another secret key; conditions under another key.
    assert!(decrypt_verdict(&other, &conditions, &result).is_err());
    let foreign = EncryptedConditions::encrypt(&statute, None, other.public_key(), &mut r)?;
    assert!(decrypt_verdict(&other, &foreign, &result).is_err());

    // Wrong scheme, truncated, extended and miscounted results.
    let mut wrong = result.clone();
    wrong.scheme = "Simplified-XOR".to_string();
    assert!(decrypt_verdict(&sk, &conditions, &wrong).is_err());
    let mut cut = result.clone();
    cut.encrypted_result
        .truncate(cut.encrypted_result.len() - 1);
    assert!(decrypt_verdict(&sk, &conditions, &cut).is_err());
    let mut long = result.clone();
    long.encrypted_result.push(0);
    assert!(decrypt_verdict(&sk, &conditions, &long).is_err());
    let single = corpus()
        .into_iter()
        .find(|s| s.id == "age-GreaterOrEqual")
        .ok_or_else(|| VerifierError::invalid_input("corpus"))?;
    let single = EncryptedConditions::encrypt(&single, None, sk.public_key(), &mut r)?;
    assert!(decrypt_verdict(&sk, &single, &result).is_err());

    // A missing fact is undetermined, not false.
    assert!(
        conditions
            .evaluate(&SubjectFacts::new(Some(70), None), &mut r)
            .is_err()
    );
    // Unsupported condition kinds.
    let custom = Statute::new("c", "c", Effect::new(EffectType::Grant, "x"))
        .with_precondition(Condition::has_attribute("citizen"));
    assert!(
        EncryptedConditions::encrypt(&custom, None, sk.public_key(), &mut r)
            .is_err_and(|e| e.is_unsupported())
    );

    for len in 0..bytes.len().min(64) {
        assert!(EncryptedConditions::from_bytes(&bytes[..len]).is_err());
    }
    Ok(())
}

/// Two seals of revisions of one statute (same id, key and key id): the id
/// of one with the data of the other used to open.
#[test]
fn halves_of_two_seals_do_not_combine() -> Result<(), VerifierError> {
    let key = aead_key(1);
    let old = EncryptedStatute::seal(&statute(), &key, &key_id()?)?;
    let mut revised = statute();
    revised.title = "Revised".to_string();
    let new = EncryptedStatute::seal(&revised, &key, &key_id()?)?;
    let mut mixed = new.clone();
    mixed.encrypted_data = old.encrypted_data.clone();
    assert!(mixed.open(&key).is_err());
    let mut mixed = new.clone();
    mixed.encrypted_id = old.encrypted_id;
    assert!(mixed.open(&key).is_err());
    assert_eq!(new.open(&key)?.title, "Revised");
    Ok(())
}
