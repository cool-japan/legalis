use proptest::prelude::*;

use super::cipher::{open_raw, seal_raw};
use super::*;
use crate::encoding::{hex_decode, hex_encode};
use crate::error::CryptoError;

const LADIES: &[u8] = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";

fn key32(hex: &str) -> [u8; 32] {
    let mut k = [0u8; 32];
    k.copy_from_slice(&hex_decode(hex).unwrap());
    k
}

/// draft-irtf-cfrg-xchacha-03 Appendix A.3.1.
#[test]
fn xchacha20poly1305_draft_vector() {
    let key = key32("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f");
    let nonce = hex_decode("404142434445464748494a4b4c4d4e4f5051525354555657").unwrap();
    let aad = hex_decode("50515253c0c1c2c3c4c5c6c7").unwrap();
    let ct = seal_raw(AeadAlgorithm::XChaCha20Poly1305, &key, &nonce, &aad, LADIES).unwrap();
    let expected = "bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb\
                    731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b452\
                    2f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff9\
                    21f9664c97637da9768812f615c68b13b52e\
                    c0875924c1c7987947deafd8780acf49";
    assert_eq!(hex_encode(&ct), expected);
    assert_eq!(
        open_raw(AeadAlgorithm::XChaCha20Poly1305, &key, &nonce, &aad, &ct).unwrap(),
        LADIES
    );
}

/// RFC 8439 §2.8.2 (ChaCha20-Poly1305 with a 96-bit nonce). The envelope
/// does not offer this 12-byte-nonce variant; this checks the backend
/// primitive that XChaCha20-Poly1305 is built from (HChaCha20 + this).
#[test]
fn chacha20poly1305_rfc8439_backend_vector() {
    use oxicrypto_core::Aead as _;
    let key = key32("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f");
    let nonce = hex_decode("070000004041424344454647").unwrap();
    let aad = hex_decode("50515253c0c1c2c3c4c5c6c7").unwrap();
    let ct = oxicrypto_aead::ChaCha20Poly1305
        .seal_to_vec(&key, &nonce, &aad, LADIES)
        .unwrap();
    assert_eq!(
        hex_encode(&ct),
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6\
         3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36\
         92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
         3ff4def08e4b7a9de576d26586cec64b6116\
         1ae10b594f09e26a7e902ecbd0600691"
    );
}

/// AES-256-GCM vectors from the GCM specification (McGrew & Viega), test
/// cases 13–16, which NIST SP 800-38D's validation suite reproduces.
/// Ciphertexts were also recomputed with Python `cryptography`.
#[test]
fn aes256gcm_vectors() {
    let zero = [0u8; 32];
    let tc13 = seal_raw(AeadAlgorithm::Aes256Gcm, &zero, &[0u8; 12], b"", b"").unwrap();
    assert_eq!(hex_encode(&tc13), "530f8afbc74536b9a963b4f1c4cb738b");
    let tc14 = seal_raw(AeadAlgorithm::Aes256Gcm, &zero, &[0u8; 12], b"", &[0u8; 16]).unwrap();
    assert_eq!(
        hex_encode(&tc14),
        "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
    );

    let key = key32("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308");
    let iv = hex_decode("cafebabefacedbaddecaf888").unwrap();
    let pt15 = hex_decode(
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
         1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255",
    )
    .unwrap();
    let tc15 = seal_raw(AeadAlgorithm::Aes256Gcm, &key, &iv, b"", &pt15).unwrap();
    assert_eq!(
        hex_encode(&tc15),
        "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
         8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662898015ad\
         b094dac5d93471bdec1a502270e3cc6c"
    );
    let aad = hex_decode("feedfacedeadbeeffeedfacedeadbeefabaddad2").unwrap();
    let tc16 = seal_raw(AeadAlgorithm::Aes256Gcm, &key, &iv, &aad, &pt15[..60]).unwrap();
    assert_eq!(
        hex_encode(&tc16),
        "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
         8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662\
         76fc6ece0f4e1768cddf8853bb2d551b"
    );
    let mut bad = tc16.clone();
    bad[0] ^= 1;
    assert!(
        open_raw(AeadAlgorithm::Aes256Gcm, &key, &iv, &aad, &bad)
            .unwrap_err()
            .is_verification_failure()
    );
}

fn ring_with(alg: AeadAlgorithm) -> (KeyRing, KeyId) {
    let id = KeyId::new("test:1").unwrap();
    let mut ring = KeyRing::new();
    ring.insert_primary(id.clone(), SymmetricKey::from_bytes(alg, [42u8; 32]))
        .unwrap();
    (ring, id)
}

#[test]
fn envelope_layout_is_as_documented() {
    for alg in AeadAlgorithm::ALL {
        let (ring, _) = ring_with(alg);
        let env = ring.encrypt(b"hello", b"ad").unwrap();
        let bytes = env.to_bytes();
        assert_eq!(&bytes[..4], b"LGAE");
        assert_eq!(bytes[4], 1);
        assert_eq!(bytes[5], alg.id());
        assert_eq!(bytes[6], 6);
        assert_eq!(&bytes[7..13], b"test:1");
        assert_eq!(&bytes[13..13 + alg.nonce_len()], env.nonce());
        assert_eq!(bytes.len(), 13 + alg.nonce_len() + 5 + TAG_LEN);
        assert_eq!(Envelope::from_bytes(&bytes).unwrap(), env);
        let json = serde_json::to_string(&env).unwrap();
        assert_eq!(serde_json::from_str::<Envelope>(&json).unwrap(), env);
    }
}

#[test]
fn nonces_are_fresh_and_ciphertexts_differ() {
    let (ring, _) = ring_with(AeadAlgorithm::XChaCha20Poly1305);
    let a = ring.encrypt(b"same", b"").unwrap();
    let b = ring.encrypt(b"same", b"").unwrap();
    assert_ne!(a.nonce(), b.nonce());
    assert_ne!(a.ciphertext(), b.ciphertext());
}

#[test]
fn associated_data_is_bound() {
    let (ring, _) = ring_with(AeadAlgorithm::Aes256Gcm);
    let env = ring.encrypt(b"x", b"record:1").unwrap();
    assert_eq!(ring.decrypt(&env, b"record:1").unwrap(), b"x");
    for wrong in [b"record:2".as_slice(), b"", b"record:1\0"] {
        assert!(
            ring.decrypt(&env, wrong)
                .unwrap_err()
                .is_verification_failure()
        );
    }
}

#[test]
fn wrong_key_and_algorithm_mismatch() {
    let (ring, id) = ring_with(AeadAlgorithm::XChaCha20Poly1305);
    let env = ring.encrypt(b"x", b"").unwrap();
    let other = SymmetricKey::from_bytes(AeadAlgorithm::XChaCha20Poly1305, [7u8; 32]);
    assert!(
        open(&other, &id, &env, b"")
            .unwrap_err()
            .is_verification_failure()
    );
    let aes = SymmetricKey::from_bytes(AeadAlgorithm::Aes256Gcm, [42u8; 32]);
    assert!(open(&aes, &id, &env, b"").unwrap_err().is_malformed());
    let other_id = KeyId::new("test:2").unwrap();
    assert!(
        open(&other, &other_id, &env, b"")
            .unwrap_err()
            .is_key_not_found()
    );
}

#[test]
fn empty_ring_is_not_configured() {
    let ring = KeyRing::new();
    assert!(ring.encrypt(b"x", b"").unwrap_err().is_not_configured());
}

#[test]
fn ring_management_errors() {
    let (mut ring, id) = ring_with(AeadAlgorithm::default());
    let dup = SymmetricKey::generate(AeadAlgorithm::default()).unwrap();
    assert!(ring.insert(id.clone(), dup).is_err());
    assert!(ring.remove(&id).is_err()); // primary
    assert!(
        ring.set_primary(&KeyId::new("nope").unwrap())
            .unwrap_err()
            .is_key_not_found()
    );
    assert_eq!(ring.len(), 1);
    assert!(format!("{ring:?}").contains("test:1"));
    assert!(!format!("{ring:?}").contains("42"));
}

#[test]
fn key_derivation_and_debug() {
    let a = SymmetricKey::derive(
        AeadAlgorithm::default(),
        b"ikm",
        b"salt",
        "legalis/test/a/v1",
    )
    .unwrap();
    let b = SymmetricKey::derive(
        AeadAlgorithm::default(),
        b"ikm",
        b"salt",
        "legalis/test/b/v1",
    )
    .unwrap();
    let c = SymmetricKey::derive(
        AeadAlgorithm::Aes256Gcm,
        b"ikm",
        b"salt",
        "legalis/test/a/v1",
    )
    .unwrap();
    assert_ne!(a.expose_secret(), b.expose_secret());
    assert_ne!(a.expose_secret(), c.expose_secret());
    assert!(SymmetricKey::derive(AeadAlgorithm::default(), b"", b"", "legalis/x/v1").is_err());
    assert!(SymmetricKey::derive(AeadAlgorithm::default(), b"k", b"", "bad context").is_err());
    assert!(SymmetricKey::from_slice(AeadAlgorithm::default(), &[0u8; 31]).is_err());
    let shown = format!(
        "{:?}",
        SymmetricKey::from_bytes(AeadAlgorithm::default(), [0xab; 32])
    );
    assert!(!shown.contains("ab") && !shown.contains("171"));
}

#[test]
fn parse_rejects_malformed_inputs_with_typed_errors() {
    let (ring, _) = ring_with(AeadAlgorithm::XChaCha20Poly1305);
    let good = ring.encrypt(b"payload", b"").unwrap().to_bytes();

    assert!(Envelope::from_bytes(&[]).unwrap_err().is_malformed());
    assert!(Envelope::from_bytes(b"LGA").unwrap_err().is_malformed());
    let mut v = good.clone();
    v[0] = b'X';
    assert!(Envelope::from_bytes(&v).unwrap_err().is_malformed());
    let mut v = good.clone();
    v[4] = 2;
    assert!(matches!(
        Envelope::from_bytes(&v),
        Err(CryptoError::UnsupportedVersion { version: 2, .. })
    ));
    let mut v = good.clone();
    v[5] = 0x7f;
    assert!(Envelope::from_bytes(&v).unwrap_err().is_unsupported());
    let mut v = good.clone();
    v[6] = 0;
    assert!(Envelope::from_bytes(&v).unwrap_err().is_malformed());
    let mut v = good.clone();
    v[6] = 200;
    assert!(Envelope::from_bytes(&v).unwrap_err().is_malformed());
    let mut v = good.clone();
    v[7] = b' ';
    assert!(Envelope::from_bytes(&v).unwrap_err().is_malformed());
    // Truncated to a tag-less ciphertext.
    let cut = 13 + 24 + TAG_LEN - 1;
    assert!(
        Envelope::from_bytes(&good[..cut])
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        Envelope::from_base64url("not base64!")
            .unwrap_err()
            .is_malformed()
    );
}

#[test]
fn plaintext_limit_is_checked_before_encryption() {
    // Cannot allocate 64 GiB in a test; check the guard via the limit value.
    assert_eq!(AeadAlgorithm::Aes256Gcm.max_plaintext_len(), (1 << 36) - 32);
    assert_eq!(
        AeadAlgorithm::XChaCha20Poly1305.max_plaintext_len(),
        (1 << 38) - 64
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
        let (ring, _) = ring_with(AeadAlgorithm::XChaCha20Poly1305);
        if let Ok(env) = Envelope::from_bytes(&bytes) {
            prop_assert!(ring.decrypt(&env, b"").is_err());
        }
    }

    #[test]
    fn arbitrary_bytes_behind_valid_prefix_never_panic(
        alg_id in 0u8..4,
        id_len in any::<u8>(),
        tail in proptest::collection::vec(any::<u8>(), 0..120),
    ) {
        let mut bytes = b"LGAE\x01".to_vec();
        bytes.push(alg_id);
        bytes.push(id_len);
        bytes.extend_from_slice(&tail);
        let _ = Envelope::from_bytes(&bytes);
    }

    #[test]
    fn round_trip(
        pt in proptest::collection::vec(any::<u8>(), 0..512),
        ad in proptest::collection::vec(any::<u8>(), 0..64),
        aes in any::<bool>(),
    ) {
        let alg = if aes { AeadAlgorithm::Aes256Gcm } else { AeadAlgorithm::XChaCha20Poly1305 };
        let (ring, _) = ring_with(alg);
        let env = ring.encrypt(&pt, &ad).unwrap();
        let parsed = Envelope::from_bytes(&env.to_bytes()).unwrap();
        prop_assert_eq!(ring.decrypt(&parsed, &ad).unwrap(), pt);
    }

    #[test]
    fn any_single_bit_flip_is_rejected(
        pt in proptest::collection::vec(any::<u8>(), 0..64),
        aes in any::<bool>(),
        pick in any::<prop::sample::Index>(),
        bit in 0u8..8,
    ) {
        let alg = if aes { AeadAlgorithm::Aes256Gcm } else { AeadAlgorithm::XChaCha20Poly1305 };
        let (ring, _) = ring_with(alg);
        let mut bytes = ring.encrypt(&pt, b"ad").unwrap().to_bytes();
        let i = pick.index(bytes.len());
        bytes[i] ^= 1 << bit;
        let outcome = Envelope::from_bytes(&bytes).and_then(|env| ring.decrypt(&env, b"ad"));
        prop_assert!(outcome.is_err(), "flip at byte {} bit {} accepted", i, bit);
    }
}

/// Exhaustive version of the bit-flip property for one envelope of each
/// algorithm: every bit of every byte.
#[test]
fn every_single_bit_flip_is_rejected() {
    for alg in AeadAlgorithm::ALL {
        let (ring, _) = ring_with(alg);
        let bytes = ring.encrypt(b"short message", b"ad").unwrap().to_bytes();
        for i in 0..bytes.len() {
            for bit in 0..8 {
                let mut v = bytes.clone();
                v[i] ^= 1 << bit;
                let outcome = Envelope::from_bytes(&v).and_then(|env| ring.decrypt(&env, b"ad"));
                assert!(
                    outcome.is_err(),
                    "{alg}: flip at byte {i} bit {bit} accepted"
                );
            }
        }
    }
}
