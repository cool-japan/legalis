//! Known-answer, round-trip and tamper tests of the signature layer.

use std::convert::Infallible;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand_chacha::rand_core::{TryCryptoRng, TryRng};

use super::algorithm::MlDsaLevel;
use super::primitives::{
    MLDSA_CONTEXT, ed25519_check_public, ed25519_public_from_seed, ed25519_sign, ed25519_verify,
    mldsa_public_from_seed, mldsa_sign, mldsa_verify,
};
use super::*;
use crate::encoding::{hex_decode, hex_decode_array};
use crate::rand::DeterministicRng;

const CTX: &str = "legalis/test/sign/v1";

/// An all-zero `rnd` source: turns hedged ML-DSA into deterministic ML-DSA
/// (FIPS 204 §3.4), which is what the Wycheproof sign vectors use.
struct ZeroRng;

impl TryRng for ZeroRng {
    type Error = Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        Ok(0)
    }
    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        Ok(0)
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        dst.fill(0);
        Ok(())
    }
}

impl TryCryptoRng for ZeroRng {}

fn field(f: &str) -> Vec<u8> {
    if f == "-" {
        Vec::new()
    } else {
        hex_decode(f).unwrap()
    }
}

// ---------------------------------------------------------------- RFC 8032

#[test]
fn rfc8032_ed25519_vectors() {
    let data = include_str!("../../tests/data/rfc8032_ed25519.txt");
    let mut n = 0;
    for line in data.lines().filter(|l| !l.is_empty()) {
        let f: Vec<&str> = line.split(' ').collect();
        let seed: [u8; 32] = hex_decode_array(f[1]).unwrap();
        let public: [u8; 32] = hex_decode_array(f[2]).unwrap();
        let msg = field(f[3]);
        let sig = field(f[4]);
        assert_eq!(ed25519_public_from_seed(&seed), public, "test {}", f[0]);
        assert_eq!(
            ed25519_sign(&seed, &msg).unwrap().to_vec(),
            sig,
            "test {}",
            f[0]
        );
        ed25519_verify(&public, &msg, &sig).unwrap();
        let mut bad = sig.clone();
        bad[10] ^= 1;
        assert!(ed25519_verify(&public, &msg, &bad).is_err());
        // The public API accepts the RFC key and derives the same key.
        let key = SigningKey::from_ed25519_seed(&seed).unwrap();
        assert_eq!(key.public_key().material(), public);
        assert_eq!(PublicKey::from_ed25519(public).unwrap(), *key.public_key());
        n += 1;
    }
    assert_eq!(n, 5);
}

#[test]
fn ed25519_rejects_non_canonical_encodings() {
    // y >= p must fail to decode (RFC 8032 section 5.1.3). ff..ff is
    // y = 2^255 - 1 = p + 18 with the sign bit set; it decompresses to the
    // same point as 12 00..00 80 (y = 18, sign bit set), the canonical form.
    let all_ff = [0xffu8; 32];
    let mut canonical = [0u8; 32];
    canonical[0] = 0x12;
    canonical[31] = 0x80;
    // x = 0 with the sign bit set (y = 1): non-canonical identity.
    let mut neg_zero = [0u8; 32];
    neg_zero[0] = 1;
    neg_zero[31] = 0x80;
    // y = p (encodes y = 0 non-canonically): 0xed, ff.., 0x7f.
    let mut y_is_p = [0xffu8; 32];
    y_is_p[0] = 0xed;
    y_is_p[31] = 0x7f;
    for bytes in [all_ff, neg_zero, y_is_p] {
        assert!(ed25519_check_public(&bytes).is_err(), "{bytes:02x?}");
        assert!(PublicKey::from_ed25519(bytes).is_err(), "{bytes:02x?}");
    }
    // The canonical twin of ff..ff is a valid encoding of a point (of
    // large order), so the check refuses the encoding, not the point.
    let decoded = curve25519_dalek::edwards::CompressedEdwardsY(all_ff).decompress();
    if let Some(point) = decoded {
        assert_eq!(point.compress().to_bytes(), canonical);
        if !point.is_small_order() {
            ed25519_check_public(&canonical).unwrap();
        }
    }
}

#[test]
fn ed25519_rejects_small_order_and_non_points() {
    // The identity point (y = 1) has order 1.
    let mut identity = [0u8; 32];
    identity[0] = 1;
    assert!(ed25519_check_public(&identity).is_err());
    assert!(
        PublicKey::from_ed25519(identity)
            .unwrap_err()
            .is_malformed()
    );
    // y = 2 is not on the curve.
    let mut not_point = [0u8; 32];
    not_point[0] = 2;
    assert!(
        PublicKey::from_ed25519(not_point)
            .unwrap_err()
            .is_malformed()
    );
}

// ---------------------------------------------------- ML-DSA-65 (Wycheproof)

fn wycheproof_mldsa_keygen_and_deterministic_sign(level: MlDsaLevel, data: &str) {
    let mut n = 0;
    for line in data.lines().filter(|l| !l.is_empty()) {
        let f: Vec<&str> = line.split(' ').collect();
        let seed: [u8; 32] = hex_decode_array(f[1]).unwrap();
        let public = field(f[2]);
        let (msg, ctx, sig) = (field(f[3]), field(f[4]), field(f[5]));
        assert_eq!(
            mldsa_public_from_seed(level, &seed).unwrap(),
            public,
            "tc {}",
            f[0]
        );
        assert_eq!(public.len(), level.public_len());
        assert_eq!(sig.len(), level.signature_len());
        let ours = mldsa_sign(level, &seed, &msg, &ctx, &mut ZeroRng).unwrap();
        assert_eq!(ours, sig, "tc {}", f[0]);
        mldsa_verify(level, &public, &msg, &ctx, &sig).unwrap();
        n += 1;
    }
    assert!(n >= 8, "{n}");
}

fn wycheproof_mldsa_verify(level: MlDsaLevel, data: &str) {
    let (mut valid, mut invalid) = (0, 0);
    for line in data.lines().filter(|l| !l.is_empty()) {
        let f: Vec<&str> = line.split(' ').collect();
        let (public, msg, ctx, sig) = (field(f[2]), field(f[3]), field(f[4]), field(f[5]));
        let result = mldsa_verify(level, &public, &msg, &ctx, &sig);
        match f[1] {
            "valid" => {
                result.unwrap_or_else(|e| panic!("tc {}: {e}", f[0]));
                valid += 1;
            }
            "invalid" => {
                assert!(result.is_err(), "tc {} must be rejected", f[0]);
                invalid += 1;
            }
            other => panic!("unexpected result {other}"),
        }
    }
    assert!(valid >= 8 && invalid >= 10, "{valid} {invalid}");
}

#[test]
fn wycheproof_mldsa65_keygen_and_deterministic_sign() {
    wycheproof_mldsa_keygen_and_deterministic_sign(
        MlDsaLevel::L65,
        include_str!("../../tests/data/mldsa65_sign_seed.txt"),
    );
}

#[test]
fn wycheproof_mldsa65_verify() {
    wycheproof_mldsa_verify(
        MlDsaLevel::L65,
        include_str!("../../tests/data/mldsa65_verify.txt"),
    );
}

#[test]
fn wycheproof_mldsa87_keygen_and_deterministic_sign() {
    wycheproof_mldsa_keygen_and_deterministic_sign(
        MlDsaLevel::L87,
        include_str!("../../tests/data/mldsa87_sign_seed.txt"),
    );
}

#[test]
fn wycheproof_mldsa87_verify() {
    wycheproof_mldsa_verify(
        MlDsaLevel::L87,
        include_str!("../../tests/data/mldsa87_verify.txt"),
    );
}

#[test]
fn ml_dsa_87_runs_on_a_small_stack_thread() {
    // A 256 KiB thread overflows if ML-DSA-87 runs on the caller's stack;
    // the primitives move it to a worker thread with a 2 MiB stack.
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let key = SigningKey::generate_with(
                SignatureAlgorithm::Ed25519MlDsa87,
                &mut DeterministicRng::from_seed([0x87; 32]),
            )
            .unwrap();
            let sig = key.sign(CTX, b"m").unwrap();
            key.public_key().verify(CTX, b"m", &sig).unwrap();
            sig.material().len()
        })
        .unwrap();
    assert_eq!(handle.join().unwrap(), 4691);
}

#[test]
fn parameter_sets_do_not_cross_verify() {
    // The same ML-DSA seed under 65 and 87 gives unrelated keys, and a
    // signature of one parameter set never parses or verifies as the other.
    let mut e65 = b"LGSK\x01\x02".to_vec();
    e65.extend_from_slice(&[0x55; 32]);
    let mut e87 = b"LGSK\x01\x04".to_vec();
    e87.extend_from_slice(&[0x55; 32]);
    let k65 = SigningKey::from_secret_bytes(&e65).unwrap();
    let k87 = SigningKey::from_secret_bytes(&e87).unwrap();
    assert_ne!(k65.key_id(), k87.key_id());
    let sig = k65.sign(CTX, b"m").unwrap();
    assert!(
        Signature::new(
            SignatureAlgorithm::MlDsa87,
            k87.key_id(),
            sig.material().to_vec()
        )
        .unwrap_err()
        .is_malformed()
    );
    assert!(k87.public_key().verify(CTX, b"m", &sig).is_err());
}

#[test]
fn hedged_mldsa_signatures_differ_but_verify() {
    let seed = [5u8; 32];
    let public = mldsa_public_from_seed(MlDsaLevel::L65, &seed).unwrap();
    let mut rng_a =
        crate::rng_bridge::operation_rng(&mut DeterministicRng::from_seed([1; 32])).unwrap();
    let mut rng_b =
        crate::rng_bridge::operation_rng(&mut DeterministicRng::from_seed([2; 32])).unwrap();
    let a = mldsa_sign(MlDsaLevel::L65, &seed, b"m", MLDSA_CONTEXT, &mut rng_a).unwrap();
    let b = mldsa_sign(MlDsaLevel::L65, &seed, b"m", MLDSA_CONTEXT, &mut rng_b).unwrap();
    assert_ne!(a, b);
    mldsa_verify(MlDsaLevel::L65, &public, b"m", MLDSA_CONTEXT, &a).unwrap();
    mldsa_verify(MlDsaLevel::L65, &public, b"m", MLDSA_CONTEXT, &b).unwrap();
    assert!(mldsa_verify(MlDsaLevel::L65, &public, b"m", b"other", &a).is_err());
}

// ------------------------------------------------------------- public API

/// One key of every algorithm (generated once: SLH-DSA key generation is
/// slow).
fn keys() -> &'static [SigningKey] {
    static KEYS: std::sync::OnceLock<Vec<SigningKey>> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| {
        SignatureAlgorithm::ALL
            .iter()
            .copied()
            .enumerate()
            .map(|(i, alg)| {
                let mut rng = DeterministicRng::from_seed([i as u8 + 10; 32]);
                SigningKey::generate_with(alg, &mut rng).unwrap()
            })
            .collect()
    })
}

#[test]
fn sizes_match_fips_204_and_the_documented_layout() {
    for key in keys() {
        let alg = key.algorithm();
        let sig = key.sign(CTX, b"m").unwrap();
        assert_eq!(sig.material().len(), alg.signature_len());
        assert_eq!(sig.to_bytes().len(), 38 + alg.signature_len());
        assert_eq!(key.public_key().to_bytes().len(), 6 + alg.public_key_len());
        assert_eq!(key.export_secret().len(), 6 + alg.secret_len());
        assert_eq!(&sig.to_bytes()[..4], b"LGSG");
        assert_eq!(sig.to_bytes()[5], alg.id());
        assert_eq!(&sig.to_bytes()[6..38], key.key_id().as_bytes());
    }
}

#[test]
fn round_trips_for_every_algorithm() {
    for key in keys() {
        let sig = key.sign(CTX, b"message").unwrap();
        key.public_key().verify(CTX, b"message", &sig).unwrap();

        let pk2 = PublicKey::from_bytes(&key.public_key().to_bytes()).unwrap();
        assert_eq!(&pk2, key.public_key());
        let pk3: PublicKey = key.public_key().to_string().parse().unwrap();
        assert_eq!(pk3.key_id(), key.key_id());
        let json = serde_json::to_string(&sig).unwrap();
        let sig2: Signature = serde_json::from_str(&json).unwrap();
        pk2.verify(CTX, b"message", &sig2).unwrap();

        let restored = SigningKey::from_secret_bytes(key.export_secret().expose()).unwrap();
        assert_eq!(restored.public_key(), key.public_key());
        let sig3 = restored.sign(CTX, b"message").unwrap();
        key.public_key().verify(CTX, b"message", &sig3).unwrap();
    }
}

#[test]
fn deterministic_generation_is_reproducible() {
    let a = SigningKey::generate_with(
        SignatureAlgorithm::Ed25519MlDsa65,
        &mut DeterministicRng::from_seed([9; 32]),
    )
    .unwrap();
    let b = SigningKey::generate_with(
        SignatureAlgorithm::Ed25519MlDsa65,
        &mut DeterministicRng::from_seed([9; 32]),
    )
    .unwrap();
    assert_eq!(a.public_key(), b.public_key());
    let sa = a
        .sign_with(&mut DeterministicRng::from_seed([1; 32]), CTX, b"m")
        .unwrap();
    let sb = b
        .sign_with(&mut DeterministicRng::from_seed([1; 32]), CTX, b"m")
        .unwrap();
    assert_eq!(sa, sb);
}

#[test]
fn tampering_with_message_context_or_signature_fails() {
    for key in keys() {
        let pk = key.public_key();
        let sig = key.sign(CTX, b"message").unwrap();
        assert!(
            pk.verify(CTX, b"messagf", &sig)
                .unwrap_err()
                .is_verification_failure()
        );
        assert!(
            pk.verify("legalis/test/other/v1", b"message", &sig)
                .unwrap_err()
                .is_verification_failure()
        );
        assert!(pk.verify("", b"message", &sig).unwrap_err().is_malformed());
        // Flip one bit in every 97th byte of the material, one at a time.
        let bytes = sig.to_bytes();
        for i in (38..bytes.len()).step_by(97) {
            let mut b = bytes.clone();
            b[i] ^= 0x01;
            let tampered = Signature::from_bytes(&b).unwrap();
            assert!(pk.verify(CTX, b"message", &tampered).is_err(), "byte {i}");
        }
    }
}

#[test]
fn each_hybrid_component_is_required() {
    let hybrid = &keys()[2];
    let pk = hybrid.public_key();
    let sig = hybrid.sign(CTX, b"m").unwrap();
    let ed_len = 64;
    // Break only the Ed25519 half.
    let mut m = sig.material().to_vec();
    m[3] ^= 0x80;
    let broken_ed = Signature::new(SignatureAlgorithm::Ed25519MlDsa65, sig.key_id(), m).unwrap();
    assert!(
        pk.verify(CTX, b"m", &broken_ed)
            .unwrap_err()
            .is_verification_failure()
    );
    // Break only the ML-DSA half.
    let mut m = sig.material().to_vec();
    m[ed_len + 100] ^= 0x80;
    let broken_ml = Signature::new(SignatureAlgorithm::Ed25519MlDsa65, sig.key_id(), m).unwrap();
    assert!(
        pk.verify(CTX, b"m", &broken_ml)
            .unwrap_err()
            .is_verification_failure()
    );
    // Halves of two different valid hybrid signatures do not recombine
    // across messages.
    let other = hybrid.sign(CTX, b"n").unwrap();
    let mut m = sig.material()[..ed_len].to_vec();
    m.extend_from_slice(&other.material()[ed_len..]);
    let mixed = Signature::new(SignatureAlgorithm::Ed25519MlDsa65, sig.key_id(), m).unwrap();
    assert!(pk.verify(CTX, b"m", &mixed).is_err());
    assert!(pk.verify(CTX, b"n", &mixed).is_err());
}

#[test]
fn stripped_hybrid_half_is_not_a_standalone_signature() {
    // The same Ed25519 seed used standalone and inside a hybrid key.
    let mut seeds = [0u8; 64];
    seeds[..32].copy_from_slice(&[0x42; 32]);
    seeds[32..].copy_from_slice(&[0x43; 32]);
    let mut enc = b"LGSK\x01\x03".to_vec();
    enc.extend_from_slice(&seeds);
    let hybrid = SigningKey::from_secret_bytes(&enc).unwrap();
    let ed_only = SigningKey::from_ed25519_seed(&[0x42; 32]).unwrap();
    let ml_only = {
        let mut e = b"LGSK\x01\x02".to_vec();
        e.extend_from_slice(&[0x43; 32]);
        SigningKey::from_secret_bytes(&e).unwrap()
    };
    assert_eq!(
        hybrid.public_key().ed25519_component(),
        Some(ed_only.public_key().material())
    );
    let sig = hybrid.sign(CTX, b"m").unwrap();
    // Even with the key id rewritten to the standalone key, the Ed25519
    // half does not verify: the transcript names the hybrid algorithm and
    // the hybrid key id.
    let ed_half = Signature::new(
        SignatureAlgorithm::Ed25519,
        ed_only.key_id(),
        sig.material()[..64].to_vec(),
    )
    .unwrap();
    assert!(ed_only.public_key().verify(CTX, b"m", &ed_half).is_err());
    let ml_half = Signature::new(
        SignatureAlgorithm::MlDsa65,
        ml_only.key_id(),
        sig.material()[64..].to_vec(),
    )
    .unwrap();
    assert!(ml_only.public_key().verify(CTX, b"m", &ml_half).is_err());
}

#[test]
fn algorithm_and_key_id_mismatches_fail() {
    let ks = keys();
    let ed = &ks[0];
    let hybrid = &ks[2];
    let ed_sig = ed.sign(CTX, b"m").unwrap();
    // A hybrid key never accepts a single-algorithm signature.
    assert!(
        hybrid
            .public_key()
            .verify(CTX, b"m", &ed_sig)
            .unwrap_err()
            .is_verification_failure()
    );
    // A signature naming another key id fails even with the right bytes.
    let other = SigningKey::generate(SignatureAlgorithm::Ed25519).unwrap();
    let relabelled = Signature::new(
        SignatureAlgorithm::Ed25519,
        other.key_id(),
        ed_sig.material().to_vec(),
    )
    .unwrap();
    assert!(ed.public_key().verify(CTX, b"m", &relabelled).is_err());
    assert!(other.public_key().verify(CTX, b"m", &relabelled).is_err());
}

#[test]
fn malformed_encodings_are_typed_errors() {
    let key = &keys()[0];
    let sig = key.sign(CTX, b"m").unwrap().to_bytes();
    assert!(
        Signature::from_bytes(&sig[..sig.len() - 1])
            .unwrap_err()
            .is_malformed()
    );
    let mut extra = sig.clone();
    extra.push(0);
    assert!(Signature::from_bytes(&extra).unwrap_err().is_malformed());
    let mut v2 = sig.clone();
    v2[4] = 2;
    assert!(Signature::from_bytes(&v2).unwrap_err().is_unsupported());
    let mut alg = sig.clone();
    alg[5] = 0x7f;
    assert!(Signature::from_bytes(&alg).unwrap_err().is_unsupported());
    let mut magic = sig;
    magic[0] = b'X';
    assert!(Signature::from_bytes(&magic).unwrap_err().is_malformed());

    let pk = key.public_key().to_bytes();
    assert!(PublicKey::from_bytes(&pk[..10]).unwrap_err().is_malformed());
    assert!(
        SigningKey::from_secret_bytes(&pk)
            .unwrap_err()
            .is_malformed()
    );
    assert!("not base64!".parse::<PublicKey>().is_err());
}

#[test]
fn debug_output_is_redacted() {
    let key = &keys()[2];
    let text = format!("{key:?}");
    assert!(text.contains("redacted"));
    let secret_hex = crate::encoding::hex_encode(&key.export_secret().expose()[6..]);
    assert!(!text.contains(&secret_hex[..16]));
}

#[test]
fn traits_are_object_safe() {
    let ks = keys();
    let signers: Vec<&dyn Signer> = ks.iter().map(|k| k as &dyn Signer).collect();
    for s in signers {
        let sig = s.sign(CTX, b"m").unwrap();
        let pk = s.public_key().unwrap();
        let v: &dyn Verifier = &pk;
        assert_eq!(v.verify(CTX, b"m", &sig).unwrap(), s.key_id());
        assert_eq!(sig.algorithm(), s.algorithm());
    }
}

#[test]
fn trust_store_windows_revocation_and_lookup() {
    let ks = keys();
    let t0 = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let day = Duration::from_secs(86_400);
    let mut store = TrustStore::new();
    let id0 = store
        .insert(
            ks[0].public_key().clone(),
            Validity::unbounded().starting(t0).until(t0 + day),
        )
        .unwrap();
    let id2 = store
        .insert(ks[2].public_key().clone(), Validity::unbounded())
        .unwrap();
    assert_eq!(store.len(), 2);

    let s0 = ks[0].sign(CTX, b"m").unwrap();
    let s2 = ks[2].sign(CTX, b"m").unwrap();
    assert_eq!(store.verify_at(t0, CTX, b"m", &s0).unwrap(), id0);
    assert_eq!(store.at(t0).verify(CTX, b"m", &s2).unwrap(), id2);
    // Outside the window.
    assert!(
        store
            .verify_at(t0 - day, CTX, b"m", &s0)
            .unwrap_err()
            .is_key_unusable()
    );
    assert!(
        store
            .verify_at(t0 + day, CTX, b"m", &s0)
            .unwrap_err()
            .is_key_unusable()
    );
    // Unknown signer.
    let s1 = ks[1].sign(CTX, b"m").unwrap();
    assert!(
        store
            .verify_at(t0, CTX, b"m", &s1)
            .unwrap_err()
            .is_key_not_found()
    );
    // A bad signature by a trusted key.
    assert!(
        store
            .verify_at(t0, CTX, b"x", &s2)
            .unwrap_err()
            .is_verification_failure()
    );
    // Revocation applies from its time on.
    store.revoke(&id2, t0 + day).unwrap();
    assert!(store.verify_at(t0, CTX, b"m", &s2).is_ok());
    assert!(
        store
            .verify_at(t0 + day, CTX, b"m", &s2)
            .unwrap_err()
            .is_key_unusable()
    );
    assert!(
        store
            .revoke(&ks[1].key_id(), SystemTime::now())
            .unwrap_err()
            .is_key_not_found()
    );
    assert!(store.remove(&id0).is_some());
    assert!(!store.contains(&id0));
}

/// Re-inserting a revoked key must not bring it back to life, and a
/// validity change keeps the revocation.
#[test]
fn trust_store_reinsert_cannot_unrevoke() {
    let ks = keys();
    let now = SystemTime::now();
    let mut store = TrustStore::new();
    let id = store
        .insert(ks[0].public_key().clone(), Validity::unbounded())
        .unwrap();
    let sig = ks[0].sign(CTX, b"m").unwrap();
    store.revoke(&id, UNIX_EPOCH).unwrap();
    assert!(
        store
            .verify_at(now, CTX, b"m", &sig)
            .unwrap_err()
            .is_key_unusable()
    );
    assert!(
        store
            .insert(ks[0].public_key().clone(), Validity::unbounded())
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        store
            .verify_at(now, CTX, b"m", &sig)
            .unwrap_err()
            .is_key_unusable()
    );
    store.set_validity(&id, Validity::unbounded()).unwrap();
    assert_eq!(store.get(&id).unwrap().revoked_at(), Some(UNIX_EPOCH));
    assert!(
        store
            .verify_at(now, CTX, b"m", &sig)
            .unwrap_err()
            .is_key_unusable()
    );
    // Validity of an unrevoked key can be narrowed or widened explicitly.
    let id1 = store
        .insert(ks[1].public_key().clone(), Validity::unbounded())
        .unwrap();
    let s1 = ks[1].sign(CTX, b"m").unwrap();
    store
        .set_validity(&id1, Validity::unbounded().until(UNIX_EPOCH))
        .unwrap();
    assert!(
        store
            .verify_at(now, CTX, b"m", &s1)
            .unwrap_err()
            .is_key_unusable()
    );
    store.set_validity(&id1, Validity::unbounded()).unwrap();
    assert_eq!(store.verify_at(now, CTX, b"m", &s1).unwrap(), id1);
    // Unknown ids are typed errors; removal then re-insertion is explicit.
    let id2 = ks[2].public_key().key_id();
    assert!(
        store
            .set_validity(&id2, Validity::unbounded())
            .unwrap_err()
            .is_key_not_found()
    );
    assert!(store.remove(&id).is_some());
    store
        .insert(ks[0].public_key().clone(), Validity::unbounded())
        .unwrap();
}
