//! Known-answer, round-trip, tamper and wrong-recipient tests of the KEM
//! layer.

use std::time::SystemTime;

use super::algorithm::MlKemLevel;
use super::primitives::{
    CombinerInput, combine, mlkem_decapsulate, mlkem_public_from_seed, x25519_dh, x25519_public,
};
use super::*;
use crate::encoding::{hex_decode, hex_decode_array};
use crate::rand::DeterministicRng;
use crate::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};

fn keys() -> Vec<RecipientSecretKey> {
    KemAlgorithm::ALL
        .into_iter()
        .enumerate()
        .map(|(i, alg)| {
            RecipientSecretKey::generate_with(alg, &mut DeterministicRng::from_seed([i as u8; 32]))
                .unwrap()
        })
        .collect()
}

#[test]
fn rfc7748_x25519_vectors() {
    let a: [u8; 32] =
        hex_decode_array("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
            .unwrap();
    let b: [u8; 32] =
        hex_decode_array("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
            .unwrap();
    let pa = x25519_public(&a);
    let pb = x25519_public(&b);
    assert_eq!(
        crate::encoding::hex_encode(&pa),
        "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
    );
    assert_eq!(
        crate::encoding::hex_encode(&pb),
        "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
    );
    let k = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";
    assert_eq!(
        crate::encoding::hex_encode(x25519_dh(&a, &pb).unwrap().as_slice()),
        k
    );
    assert_eq!(
        crate::encoding::hex_encode(x25519_dh(&b, &pa).unwrap().as_slice()),
        k
    );
    // A low-order point (0) gives the all-zero secret and is rejected.
    assert!(x25519_dh(&a, &[0u8; 32]).unwrap_err().is_malformed());
}

fn wycheproof_mlkem_keygen_and_decapsulation(level: MlKemLevel, data: &str) {
    let mut n = 0;
    for line in data.lines().filter(|l| !l.is_empty()) {
        let f: Vec<&str> = line.split(' ').collect();
        assert_eq!(f[1], "valid");
        let seed: [u8; 64] = hex_decode_array(f[2]).unwrap();
        let ek = hex_decode(f[3]).unwrap();
        let c = hex_decode(f[4]).unwrap();
        let k = hex_decode(f[5]).unwrap();
        assert_eq!(ek.len(), level.public_len());
        assert_eq!(c.len(), level.ciphertext_len());
        assert_eq!(mlkem_public_from_seed(level, &seed), ek, "tc {}", f[0]);
        assert_eq!(
            mlkem_decapsulate(level, &seed, &c).unwrap().as_slice(),
            k.as_slice(),
            "tc {}",
            f[0]
        );
        n += 1;
    }
    assert!(n >= 10, "{n}");
}

#[test]
fn wycheproof_mlkem768_keygen_and_decapsulation() {
    wycheproof_mlkem_keygen_and_decapsulation(
        MlKemLevel::L768,
        include_str!("../../tests/data/mlkem768.txt"),
    );
}

#[test]
fn wycheproof_mlkem1024_keygen_and_decapsulation() {
    wycheproof_mlkem_keygen_and_decapsulation(
        MlKemLevel::L1024,
        include_str!("../../tests/data/mlkem1024.txt"),
    );
}

#[test]
fn mlkem1024_cross_implementation_round_trip() {
    // Key from the `ml-kem` crate (seed expansion), encapsulation through
    // `oxicrypto-pq`, decapsulation back through the seed: both libraries
    // must agree on every byte format.
    let seed = [0x24u8; 64];
    let ek = mlkem_public_from_seed(MlKemLevel::L1024, &seed);
    let mut rng =
        crate::rng_bridge::operation_rng(&mut DeterministicRng::from_seed([7; 32])).unwrap();
    let (ct, ss) = super::primitives::mlkem_encapsulate(MlKemLevel::L1024, &ek, &mut rng).unwrap();
    assert_eq!(ct.len(), 1568);
    assert_eq!(
        mlkem_decapsulate(MlKemLevel::L1024, &seed, &ct)
            .unwrap()
            .as_slice(),
        ss.as_slice()
    );
    // The 768 and 1024 keys of one seed are different keys.
    assert_ne!(
        mlkem_public_from_seed(MlKemLevel::L768, &seed)[..32],
        ek[..32]
    );
}

#[test]
fn combiner_binds_every_input() {
    let base = CombinerInput {
        algorithm: KemAlgorithm::X25519MlKem768,
        ss_x25519: b"sx",
        ss_mlkem: b"sm",
        ct_x25519: b"cx",
        ct_mlkem: b"cm",
        pk_x25519: b"px",
        pk_mlkem: b"pm",
    };
    let reference = *combine(&base).unwrap();
    let variants = [
        CombinerInput {
            algorithm: KemAlgorithm::X25519,
            ..base
        },
        CombinerInput {
            ss_x25519: b"sX",
            ..base
        },
        CombinerInput {
            ss_mlkem: b"sM",
            ..base
        },
        CombinerInput {
            ct_x25519: b"cX",
            ..base
        },
        CombinerInput {
            ct_mlkem: b"cM",
            ..base
        },
        CombinerInput {
            pk_x25519: b"pX",
            ..base
        },
        CombinerInput {
            pk_mlkem: b"pM",
            ..base
        },
        // Moving a byte across a field boundary changes the output.
        CombinerInput {
            ss_x25519: b"sxs",
            ss_mlkem: b"m",
            ..base
        },
    ];
    for (i, v) in variants.iter().enumerate() {
        assert_ne!(*combine(v).unwrap(), reference, "variant {i}");
    }
}

#[test]
fn sizes_match_fips_203_and_the_layout() {
    for sk in keys() {
        let alg = sk.algorithm();
        assert_eq!(sk.public_key().to_bytes().len(), 6 + alg.public_key_len());
        assert_eq!(sk.export_secret().len(), 6 + alg.secret_len());
        let (ct, _) = encapsulate(sk.public_key()).unwrap();
        assert_eq!(ct.as_bytes().len(), alg.ciphertext_len());
        let sealed = seal(sk.public_key(), b"abc", b"").unwrap();
        let bytes = sealed.to_bytes();
        assert_eq!(&bytes[..4], b"LGSB");
        assert_eq!(bytes[5], alg.id());
        assert_eq!(bytes.len(), 40 + alg.ciphertext_len() + 24 + 3 + 16);
    }
    assert_eq!(KemAlgorithm::MlKem768.public_key_len(), 1184);
    assert_eq!(KemAlgorithm::MlKem768.ciphertext_len(), 1088);
    assert_eq!(KemAlgorithm::MlKem1024.public_key_len(), 1568);
    assert_eq!(KemAlgorithm::MlKem1024.ciphertext_len(), 1568);
    assert_eq!(KemAlgorithm::MlKem1024.secret_len(), 64);
    assert_eq!(KemAlgorithm::X25519MlKem1024.public_key_len(), 1600);
    assert_eq!(KemAlgorithm::X25519MlKem1024.ciphertext_len(), 1600);
    assert_eq!(KemAlgorithm::X25519MlKem1024.secret_len(), 96);
    assert_eq!(KemAlgorithm::from_id(4).unwrap(), KemAlgorithm::MlKem1024);
    assert_eq!(
        KemAlgorithm::from_id(5).unwrap(),
        KemAlgorithm::X25519MlKem1024
    );
    assert!(KemAlgorithm::from_id(6).unwrap_err().is_unsupported());
}

#[test]
fn round_trips_for_every_algorithm() {
    for sk in keys() {
        let (ct, ss) = encapsulate(sk.public_key()).unwrap();
        assert_eq!(sk.decapsulate(&ct).unwrap(), ss);

        let sealed = seal(sk.public_key(), b"plaintext", b"ad").unwrap();
        let parsed: SealedBox = sealed.to_string().parse().unwrap();
        assert_eq!(open(&sk, &parsed, b"ad").unwrap(), b"plaintext");
        let json = serde_json::to_string(&sealed).unwrap();
        let back: SealedBox = serde_json::from_str(&json).unwrap();
        assert_eq!(open(&sk, &back, b"ad").unwrap(), b"plaintext");
        assert_eq!(
            open(&sk, &seal(sk.public_key(), b"", b"").unwrap(), b"").unwrap(),
            b""
        );

        let restored = RecipientSecretKey::from_secret_bytes(sk.export_secret().expose()).unwrap();
        assert_eq!(open(&restored, &sealed, b"ad").unwrap(), b"plaintext");
        let pk = RecipientPublicKey::from_bytes(&sk.public_key().to_bytes()).unwrap();
        assert_eq!(pk.key_id(), sk.key_id());
    }
}

#[test]
fn every_tampered_byte_is_detected() {
    let sk = &keys()[2];
    let sealed = seal(sk.public_key(), b"secret payload", b"ad").unwrap();
    let bytes = sealed.to_bytes();
    for i in (0..bytes.len()).step_by(7) {
        let mut b = bytes.clone();
        b[i] ^= 0x04;
        let result = SealedBox::from_bytes(&b).and_then(|s| open(sk, &s, b"ad"));
        assert!(result.is_err(), "byte {i} tamper accepted");
    }
    // Specifically: the ML-KEM half, the X25519 half, the nonce and the tag.
    for i in [41, 40 + 32 + 500, 40 + 1120 + 3, bytes.len() - 1] {
        let mut b = bytes.clone();
        b[i] ^= 0x80;
        let s = SealedBox::from_bytes(&b).unwrap();
        assert!(
            open(sk, &s, b"ad").unwrap_err().is_verification_failure(),
            "byte {i}"
        );
    }
    assert!(
        open(sk, &sealed, b"other")
            .unwrap_err()
            .is_verification_failure()
    );
    assert!(SealedBox::from_bytes(&bytes[..bytes.len() - 20]).is_err());
}

#[test]
fn wrong_recipient_is_rejected() {
    let ks = keys();
    let alice = &ks[2];
    let mallory = RecipientSecretKey::generate_with(
        KemAlgorithm::X25519MlKem768,
        &mut DeterministicRng::from_seed([77; 32]),
    )
    .unwrap();
    let sealed = seal(alice.public_key(), b"for alice", b"").unwrap();
    assert!(open(&mallory, &sealed, b"").unwrap_err().is_key_not_found());
    // Rewriting the recipient id to Mallory's makes the header (and the
    // KEM) disagree: authentication fails.
    let mut b = sealed.to_bytes();
    b[8..40].copy_from_slice(mallory.key_id().as_bytes());
    let forged = SealedBox::from_bytes(&b).unwrap();
    assert!(
        open(&mallory, &forged, b"")
            .unwrap_err()
            .is_verification_failure()
    );
    // A key of another algorithm.
    let x_only = &ks[0];
    let to_x = seal(x_only.public_key(), b"m", b"").unwrap();
    let mut b = to_x.to_bytes();
    b[8..40].copy_from_slice(alice.key_id().as_bytes());
    assert!(
        open(alice, &SealedBox::from_bytes(&b).unwrap(), b"")
            .unwrap_err()
            .is_malformed()
    );
}

#[test]
fn sender_authenticated_boxes() {
    const CTX: &str = "legalis/test/notice/v1";
    let sender = SigningKey::generate(SignatureAlgorithm::default()).unwrap();
    let other_sender = SigningKey::generate(SignatureAlgorithm::Ed25519).unwrap();
    let bob = &keys()[2];
    let carol = RecipientSecretKey::generate(KemAlgorithm::default()).unwrap();
    let now = SystemTime::now();
    let mut trusted = TrustStore::new();
    trusted
        .insert(sender.public_key().clone(), Validity::unbounded())
        .unwrap();

    let sealed = seal_authenticated(bob.public_key(), &sender, CTX, b"order", b"ad").unwrap();
    assert!(sealed.is_sender_authenticated());
    let (pt, from) = open_authenticated(bob, &trusted.at(now), CTX, &sealed, b"ad").unwrap();
    assert_eq!((pt.as_slice(), from), (&b"order"[..], sender.key_id()));
    // Verifying against the sender's public key directly.
    open_authenticated(bob, sender.public_key(), CTX, &sealed, b"ad").unwrap();
    // Wrong expected sender, wrong context, untrusted sender.
    assert!(open_authenticated(bob, other_sender.public_key(), CTX, &sealed, b"ad").is_err());
    assert!(
        open_authenticated(
            bob,
            &trusted.at(now),
            "legalis/test/other/v1",
            &sealed,
            b"ad"
        )
        .unwrap_err()
        .is_verification_failure()
    );
    let forged = seal_authenticated(bob.public_key(), &other_sender, CTX, b"order", b"ad").unwrap();
    assert!(
        open_authenticated(bob, &trusted.at(now), CTX, &forged, b"ad")
            .unwrap_err()
            .is_key_not_found()
    );
    // Mode confusion is refused both ways.
    assert!(open(bob, &sealed, b"ad").unwrap_err().is_malformed());
    let anon = seal(bob.public_key(), b"x", b"").unwrap();
    assert!(
        open_authenticated(bob, &trusted.at(now), CTX, &anon, b"")
            .unwrap_err()
            .is_malformed()
    );
    // Forwarding attack: Bob re-encrypts the signed inner block to Carol.
    // The signature names Bob as the recipient, so Carol rejects it.
    let inner = {
        let s = super::sealed::tests_support::open_raw_inner(bob, &sealed, b"ad").unwrap();
        s.to_vec()
    };
    let forwarded =
        super::sealed::tests_support::seal_raw_authenticated(carol.public_key(), &inner, b"ad")
            .unwrap();
    assert!(
        open_authenticated(&carol, &trusted.at(now), CTX, &forwarded, b"ad")
            .unwrap_err()
            .is_verification_failure()
    );
}

#[test]
fn debug_is_redacted_and_parsing_is_typed() {
    let sk = &keys()[1];
    assert!(format!("{sk:?}").contains("redacted"));
    let (_, ss) = encapsulate(sk.public_key()).unwrap();
    assert_eq!(format!("{ss:?}"), "KemSharedSecret(redacted)");
    let mut pk = sk.public_key().to_bytes();
    pk[4] = 9;
    assert!(
        RecipientPublicKey::from_bytes(&pk)
            .unwrap_err()
            .is_unsupported()
    );
    let mut pk = sk.public_key().to_bytes();
    pk[5] = 0x7f;
    assert!(
        RecipientPublicKey::from_bytes(&pk)
            .unwrap_err()
            .is_unsupported()
    );
    // An ML-KEM key whose coefficients exceed q fails the FIPS 203 check.
    let mut pk = sk.public_key().to_bytes();
    pk[6] = 0xff;
    pk[7] = 0xff;
    assert!(
        RecipientPublicKey::from_bytes(&pk)
            .unwrap_err()
            .is_malformed()
    );
    assert!(KemCiphertext::from_bytes(KemAlgorithm::X25519, &[0; 31]).is_err());
    let mut sb = seal(sk.public_key(), b"m", b"").unwrap().to_bytes();
    sb[7] = 0x09;
    assert!(SealedBox::from_bytes(&sb).unwrap_err().is_malformed());
}

/// Low-order X25519 recipient keys are rejected when parsed, not only when
/// a sender later tries to seal to them.
#[test]
fn low_order_x25519_recipient_keys_are_rejected_at_parse() {
    // u = 0, u = 1 and the order-8 point of RFC 7748 / libsodium's
    // blocklist, plus u = p (a non-canonical encoding of 0).
    let low_order: [[u8; 32]; 4] = [
        [0; 32],
        {
            let mut b = [0u8; 32];
            b[0] = 1;
            b
        },
        hex_decode_array("e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800")
            .unwrap(),
        hex_decode_array("edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f")
            .unwrap(),
    ];
    let hybrid = keys().swap_remove(2);
    for point in low_order {
        for alg in [KemAlgorithm::X25519, KemAlgorithm::X25519MlKem768] {
            let mut bytes = hybrid.public_key().to_bytes();
            bytes[5] = alg.id();
            bytes.truncate(6);
            bytes.extend_from_slice(&point);
            if alg == KemAlgorithm::X25519MlKem768 {
                let (_, mlkem) = hybrid.public_key().components();
                bytes.extend_from_slice(mlkem);
            }
            assert!(
                RecipientPublicKey::from_bytes(&bytes)
                    .unwrap_err()
                    .is_malformed(),
                "{alg} {}",
                crate::encoding::hex_encode(&point)
            );
        }
    }
    // A valid key still parses.
    let pk = keys()[0].public_key().to_bytes();
    assert!(RecipientPublicKey::from_bytes(&pk).is_ok());
}
