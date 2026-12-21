//! Cross-module property tests.

use legalis_crypto::HashAlgorithm;
use legalis_crypto::aead::{AeadAlgorithm, KeyId, KeyRing, SymmetricKey};
use legalis_crypto::canonical::{canonicalize_str, canonicalize_value, to_canonical_string};
use legalis_crypto::hash::{self, Hasher};
use legalis_crypto::mac::{Hmac, MacAlgorithm, hmac_sha256};
use legalis_crypto::rand::{DeterministicRng, SecureRandom};
use proptest::prelude::*;
use serde_json::Value;

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        (-(1i64 << 53)..=(1i64 << 53)).prop_map(Value::from),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::from),
        "\\PC{0,12}".prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            proptest::collection::btree_map("\\PC{0,6}", inner, 0..6)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn streaming_equals_one_shot(
        data in proptest::collection::vec(any::<u8>(), 0..2048),
        cut in any::<prop::sample::Index>(),
    ) {
        let at = cut.index(data.len() + 1);
        for alg in HashAlgorithm::ALL {
            let mut h = Hasher::new(alg);
            h.update(&data[..at]);
            h.update(&data[at..]);
            prop_assert_eq!(h.finalize().unwrap(), hash::digest(alg, &data).unwrap());
        }
        let mut m = Hmac::new(MacAlgorithm::HmacSha256, b"key").unwrap();
        m.update(&data[..at]);
        m.update(&data[at..]);
        m.verify(hmac_sha256(b"key", &data).unwrap().as_bytes()).unwrap();
    }

    /// Canonical output is itself canonical, parses back to an equal value,
    /// and does not depend on the input's formatting.
    #[test]
    fn canonicalization_is_idempotent(v in json_value()) {
        let c = canonicalize_value(&v).unwrap();
        prop_assert_eq!(canonicalize_str(&c).unwrap(), c.clone());
        let pretty = serde_json::to_string_pretty(&v).unwrap();
        prop_assert_eq!(canonicalize_str(&pretty).unwrap(), c.clone());
        prop_assert_eq!(to_canonical_string(&v).unwrap(), c.clone());
        let back: Value = serde_json::from_str(&c).unwrap();
        prop_assert_eq!(canonicalize_value(&back).unwrap(), c);
    }

    #[test]
    fn keyring_rotation_round_trip(
        pt in proptest::collection::vec(any::<u8>(), 0..256),
        seed in any::<[u8; 32]>(),
    ) {
        let mut rng = DeterministicRng::from_seed(seed);
        let mut k1 = [0u8; 32];
        let mut k2 = [0u8; 32];
        rng.fill_bytes(&mut k1).unwrap();
        rng.fill_bytes(&mut k2).unwrap();
        let mut ring = KeyRing::new();
        ring.insert_primary(KeyId::new("a").unwrap(), SymmetricKey::from_bytes(AeadAlgorithm::Aes256Gcm, k1)).unwrap();
        let env = ring.encrypt(&pt, b"ad").unwrap();
        ring.insert_primary(KeyId::new("b").unwrap(), SymmetricKey::from_bytes(AeadAlgorithm::XChaCha20Poly1305, k2)).unwrap();
        let moved = ring.reencrypt(&env, b"ad").unwrap();
        prop_assert_eq!(moved.algorithm(), AeadAlgorithm::XChaCha20Poly1305);
        prop_assert_eq!(ring.decrypt(&moved, b"ad").unwrap(), pt.clone());
        prop_assert_eq!(ring.decrypt(&env, b"ad").unwrap(), pt);
    }
}
