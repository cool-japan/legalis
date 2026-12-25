#![allow(deprecated)]

use super::*;
use crate::chain::tests::sample;
use legalis_crypto::paillier::MIN_MODULUS_BITS;
use legalis_crypto::rand::DeterministicRng;
use std::sync::OnceLock;

/// One 2048-bit key pair per seed, generated once (key generation is the
/// slow part).
fn pair(seed: u8) -> HomomorphicKeyPair {
    static PAIRS: OnceLock<[HomomorphicKeyPair; 2]> = OnceLock::new();
    let pairs = PAIRS.get_or_init(|| {
        let make = |s: u8| {
            HomomorphicKeyPair::try_generate_with(
                &mut DeterministicRng::from_seed([s; 32]),
                MIN_MODULUS_BITS,
            )
            .unwrap()
        };
        [make(1), make(2)]
    });
    pairs[usize::from(seed % 2)].clone()
}

fn records(count: usize) -> Vec<AuditRecord> {
    (0..count).map(|i| sample(i + 1)).collect()
}

#[test]
fn encryption_round_trips_exactly_including_negatives() {
    let k = pair(0);
    for v in [0, 1, 42, -42, 4757, i64::MAX, i64::MIN + 1] {
        let c = k.public_key().try_encrypt(v).unwrap();
        assert_eq!(k.private_key().try_decrypt(&c).unwrap(), v);
        assert_eq!(k.private_key().decrypt(&c), v);
    }
    assert!(k.public_key().try_encrypt(DECRYPT_FAILED).is_err());
}

#[test]
fn equal_plaintexts_give_different_ciphertexts() {
    let k = pair(0);
    let a = serde_json::to_string(&k.public_key().encrypt(7)).unwrap();
    let b = serde_json::to_string(&k.public_key().encrypt(7)).unwrap();
    assert_ne!(a, b);
}

#[test]
fn homomorphic_sums_and_scaling_are_exact() {
    let k = pair(0);
    let pk = k.public_key();
    let c = pk.add(&pk.encrypt(10), &pk.encrypt(20));
    assert_eq!(k.private_key().try_decrypt(&c).unwrap(), 30);
    let c = pk.multiply_constant(&pk.encrypt(5), 3);
    assert_eq!(k.private_key().try_decrypt(&c).unwrap(), 15);
    let c = pk.multiply_constant(&pk.encrypt(-5), -3);
    assert_eq!(k.private_key().try_decrypt(&c).unwrap(), 15);

    // 10,000 ciphertexts (100 distinct encryptions, each added 100 times)
    // sum to the value computed by hand: sum over v = -50..50 of v * 100
    // plus 10,000 * 1_000_000_007.
    let base = 1_000_000_007i64;
    let encrypted: Vec<Ciphertext> = (-50..50).map(|v| pk.encrypt(base + v)).collect();
    let mut total = pk.encrypt(0);
    for _ in 0..100 {
        for c in &encrypted {
            total = pk.try_add(&total, c).unwrap();
        }
    }
    let expected: i64 = (-50..50).map(|v: i64| (base + v) * 100).sum();
    assert_eq!(expected, 10_000 * base - 5_000);
    assert_eq!(k.private_key().try_decrypt(&total).unwrap(), expected);
}

#[test]
fn a_sum_beyond_i64_is_an_error_not_a_wrapped_value() {
    let k = pair(0);
    let pk = k.public_key();
    let c = pk.add(&pk.encrypt(i64::MAX), &pk.encrypt(i64::MAX));
    assert!(k.private_key().try_decrypt(&c).is_err());
    assert_eq!(k.private_key().decrypt(&c), DECRYPT_FAILED);
    assert_eq!(
        k.private_key().try_decrypt_i128(&c).unwrap(),
        2 * i128::from(i64::MAX)
    );
}

#[test]
fn ciphertexts_under_another_key_are_refused() {
    let (a, b) = (pair(0), pair(1));
    let foreign = b.public_key().encrypt(5);
    assert!(a.private_key().try_decrypt(&foreign).is_err());
    assert!(
        a.public_key()
            .try_add(&a.public_key().encrypt(1), &foreign)
            .is_err()
    );
    let failed = a.public_key().add(&a.public_key().encrypt(1), &foreign);
    assert!(failed.failure().is_some());
    assert!(a.private_key().try_decrypt(&failed).is_err());

    let agg_a = HomomorphicAggregator::with_keypair(a);
    let agg_b = HomomorphicAggregator::with_keypair(b);
    let mine = agg_a.encrypted_count(&records(2), |_| true);
    let theirs = agg_b.encrypted_count(&records(3), |_| true);
    assert!(agg_a.combine(&[mine.clone(), theirs.clone()]).is_err());
    assert!(agg_a.decrypt(&theirs).is_err());
    assert_eq!(agg_a.decrypt(&mine).unwrap(), 2);
}

#[test]
fn aggregations_decrypt_to_the_true_counts_and_sums() {
    let agg = HomomorphicAggregator::with_keypair(pair(0));
    let recs = records(9);
    // sample(n) has statute id "statute-n"; the ones from 1..=9 that end
    // in 1, 3 or 5 are three.
    let count = agg.encrypted_count(&recs, |r| {
        ["statute-1", "statute-3", "statute-5"].contains(&r.statute_id.as_str())
    });
    assert_eq!(count.operation, AggregationType::Count);
    assert_eq!(count.record_count, 9);
    assert_eq!(agg.decrypt(&count).unwrap(), 3);

    // Sum of n*10 for n = 1..=5 is 150.
    let sum = agg.encrypted_sum(&records(5), |r| {
        r.statute_id
            .trim_start_matches("statute-")
            .parse::<i64>()
            .map(|n| n * 10)
            .unwrap_or(0)
    });
    assert_eq!(sum.operation, AggregationType::Sum);
    assert_eq!(agg.decrypt(&sum).unwrap(), 150);

    let combined = agg
        .combine(&[
            agg.encrypted_count(&records(3), |_| true),
            agg.encrypted_count(&records(5), |_| true),
        ])
        .unwrap();
    assert_eq!(combined.operation, AggregationType::Combined);
    assert_eq!(combined.record_count, 8);
    assert_eq!(agg.decrypt(&combined).unwrap(), 8);
    assert!(agg.combine(&[]).is_err());
}

#[test]
fn histograms_count_each_bucket() {
    let agg = HomomorphicAggregator::with_keypair(pair(0));
    let recs = records(9);
    let histogram = agg.encrypted_histogram(&recs, |r| r.statute_id.bytes().last().map(|b| b % 3));
    let mut expected: HashMap<Option<u8>, i64> = HashMap::new();
    for r in &recs {
        *expected
            .entry(r.statute_id.bytes().last().map(|b| b % 3))
            .or_default() += 1;
    }
    assert_eq!(histogram.len(), 3);
    assert_eq!(histogram.len(), expected.len());
    for (key, encrypted) in &histogram {
        assert_eq!(agg.decrypt(encrypted).unwrap(), expected[key]);
    }
}

#[test]
fn keys_and_ciphertexts_survive_serialization() {
    let k = pair(0);
    let json = serde_json::to_string(k.public_key()).unwrap();
    assert!(json.contains("paillier_public_key"));
    let pk: PublicKey = serde_json::from_str(&json).unwrap();
    let c = pk.encrypt(99);
    let c_json = serde_json::to_string(&EncryptedAggregation {
        ciphertext: c,
        operation: AggregationType::Sum,
        record_count: 1,
    })
    .unwrap();
    let back: EncryptedAggregation = serde_json::from_str(&c_json).unwrap();
    assert_eq!(k.private_key().try_decrypt(&back.ciphertext).unwrap(), 99);
    // A deserialized ciphertext is checked against the key it is used with.
    assert!(pair(1).private_key().try_decrypt(&back.ciphertext).is_err());

    let secret = k.to_secret_bytes().unwrap();
    let restored = HomomorphicKeyPair::from_secret_bytes(secret.expose()).unwrap();
    assert_eq!(
        restored
            .private_key()
            .try_decrypt(&back.ciphertext)
            .unwrap(),
        99
    );
    assert!(!format!("{:?}", k.private_key()).contains("Ready"));
    assert_eq!(format!("{:?}", k.private_key()), "PrivateKey(<redacted>)");
}

#[test]
fn values_written_by_0_1_6_refuse_every_operation() {
    let pk: PublicKey =
        serde_json::from_str(r#"{"n": 4757, "n_squared": 22629049, "g": 4758}"#).unwrap();
    assert!(pk.try_encrypt(1).is_err());
    assert!(pk.encrypt(1).failure().is_some());
    assert!(pk.modulus_bits().is_err());
    let c: Ciphertext = serde_json::from_str(r#"{"value": 1234, "n_squared": 22629049}"#).unwrap();
    assert!(c.failure().is_some());
    assert!(pair(0).private_key().try_decrypt(&c).is_err());
    assert!(serde_json::from_str::<Ciphertext>(r#"{"paillier_ciphertext": "!!"}"#).is_err());
}

#[test]
fn the_default_key_has_a_3072_bit_modulus() {
    let k = HomomorphicKeyPair::try_generate().unwrap();
    assert!(k.public_key().modulus_bits().unwrap() >= 3072);
    let agg = HomomorphicAggregator::with_keypair(k);
    let c = agg.encrypted_count(&records(4), |_| true);
    assert_eq!(agg.decrypt(&c).unwrap(), 4);
    assert!(
        HomomorphicKeyPair::try_generate_with(&mut DeterministicRng::from_seed([9; 32]), 1024)
            .is_err()
    );
}
