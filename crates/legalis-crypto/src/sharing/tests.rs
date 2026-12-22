//! Tests of Shamir sharing over GF(2^8) and over the prime field.

use proptest::prelude::*;

use super::gf256;
use super::*;
use crate::rand::DeterministicRng;

fn rng(seed: u8) -> DeterministicRng {
    DeterministicRng::from_seed([seed; 32])
}

// ------------------------------------------------------------------ GF(2^8)

#[test]
fn gf256_arithmetic() {
    // FIPS 197 §4.2: {57} · {83} = {c1}, {57} · {13} = {fe}.
    assert_eq!(gf256::mul(0x57, 0x83), 0xc1);
    assert_eq!(gf256::mul(0x57, 0x13), 0xfe);
    for a in 1..=255u8 {
        assert_eq!(gf256::mul(a, gf256::inv(a)), 1, "{a}");
        assert_eq!(gf256::mul(a, 1), a);
        assert_eq!(gf256::mul(a, 0), 0);
    }
    // Distributivity on a sample.
    for (a, b, c) in [(3u8, 7u8, 200u8), (0x53, 0xca, 0x01), (255, 254, 253)] {
        assert_eq!(gf256::mul(a, b ^ c), gf256::mul(a, b) ^ gf256::mul(a, c));
    }
}

// ------------------------------------------------------------ byte sharing

#[test]
fn any_k_shares_reconstruct() {
    let secret = b"master key for the 2026 statute archive";
    let shares = split_with(&mut rng(1), secret, 3, 5).unwrap();
    assert_eq!(shares.len(), 5);
    for s in &shares {
        assert_eq!(s.threshold(), 3);
        assert!(!s.is_authenticated());
    }
    // Every 3-subset, in any order.
    for a in 0..5 {
        for b in 0..5 {
            for c in 0..5 {
                if a == b || b == c || a == c {
                    continue;
                }
                let subset = [shares[a].clone(), shares[b].clone(), shares[c].clone()];
                assert_eq!(combine(&subset).unwrap().expose(), secret);
            }
        }
    }
    // All five also work, and extra shares are checked for consistency.
    assert_eq!(combine(&shares).unwrap().expose(), secret);
    // Two shares are not enough.
    assert!(combine(&shares[..2]).unwrap_err().is_malformed());
    // Empty secret.
    let empty = split(b"", 2, 2).unwrap();
    assert_eq!(combine(&empty).unwrap().expose(), b"");
}

#[test]
fn duplicate_mixed_and_malformed_shares_are_typed_errors() {
    let shares = split_with(&mut rng(2), b"secret", 2, 3).unwrap();
    let dup = [shares[0].clone(), shares[0].clone()];
    assert!(combine(&dup).unwrap_err().is_malformed());
    let other = split_with(&mut rng(3), b"secret", 2, 3).unwrap();
    let mixed = [shares[0].clone(), other[1].clone()];
    assert!(combine(&mixed).unwrap_err().is_malformed());
    assert!(split(b"x", 1, 3).unwrap_err().is_malformed());
    assert!(split(b"x", 4, 3).unwrap_err().is_malformed());
    assert!(split(b"x", 2, 0).unwrap_err().is_malformed());
    // Encodings.
    let bytes = shares[1].to_secret_bytes();
    let parsed = Share::from_secret_bytes(bytes.expose()).unwrap();
    assert_eq!(parsed.index(), shares[1].index());
    assert_eq!(&parsed, &shares[1]);
    let mut bad = bytes.expose().to_vec();
    bad[4] = 2; // version
    assert!(Share::from_secret_bytes(&bad).unwrap_err().is_unsupported());
    let mut bad = bytes.expose().to_vec();
    bad[23] = 0; // index 0 is the secret itself
    assert!(Share::from_secret_bytes(&bad).unwrap_err().is_malformed());
    let mut bad = bytes.expose().to_vec();
    bad.push(0);
    assert!(Share::from_secret_bytes(&bad).unwrap_err().is_malformed());
    // Debug never shows share data.
    let dbg = format!("{:?}", shares[0]);
    assert!(dbg.contains("redacted"), "{dbg}");
}

#[test]
fn an_inconsistent_extra_share_is_detected() {
    let mut shares = split_with(&mut rng(4), b"abc", 2, 4).unwrap();
    shares[3] = shares[3].with_corrupted_byte_for_tests(1);
    assert!(combine(&shares).unwrap_err().is_verification_failure());
    // With exactly k shares a plain share cannot be checked: the result is
    // simply wrong. That is what the authenticated variant is for.
    let wrong = combine(&[shares[0].clone(), shares[3].clone()]).unwrap();
    assert_ne!(wrong.expose(), b"abc");
}

#[test]
fn authenticated_sharing_detects_a_corrupted_share() {
    const CTX: &str = "legalis/keystore/escrow/v1";
    let shares = split_authenticated_with(&mut rng(5), CTX, b"escrowed key", 2, 3).unwrap();
    assert!(shares.iter().all(Share::is_authenticated));
    let c = shares[0].commitment().unwrap();
    assert!(shares.iter().all(|s| s.commitment() == Some(c)));
    let got = combine_authenticated(CTX, &shares[1..]).unwrap();
    assert_eq!(got.expose(), b"escrowed key");
    // A corrupted share among exactly k.
    for byte in [0usize, 5, 40] {
        let bad = shares[2].with_corrupted_byte_for_tests(byte);
        let err = combine_authenticated(CTX, &[shares[0].clone(), bad]).unwrap_err();
        assert!(err.is_verification_failure(), "{err}");
    }
    // Wrong context.
    let err = combine_authenticated("legalis/other/v1", &shares[..2]).unwrap_err();
    assert!(err.is_verification_failure());
    // Plain and authenticated entry points do not mix.
    assert!(combine(&shares).unwrap_err().is_malformed());
    let plain = split(b"x", 2, 2).unwrap();
    assert!(
        combine_authenticated(CTX, &plain)
            .unwrap_err()
            .is_malformed()
    );
    // A pinned commitment (published by the dealer) is checked too.
    combine_verified(CTX, &shares[..2], &c).unwrap();
    let other = split_authenticated(CTX, b"escrowed key", 2, 3).unwrap();
    let c2 = other[0].commitment().unwrap();
    assert!(
        combine_verified(CTX, &shares[..2], &c2)
            .unwrap_err()
            .is_verification_failure()
    );
    // Round trip of an authenticated share.
    let parsed = Share::from_secret_bytes(shares[0].to_secret_bytes().expose()).unwrap();
    assert_eq!(parsed.commitment(), Some(c));
}

/// k − 1 shares reveal nothing: for k = 2 a single share byte is a
/// bijective function of the random coefficient, and for k = 3 the pair of
/// share bytes at x = 1, 2 is a bijective function of the two random
/// coefficients — whatever the secret. Checked exhaustively on the
/// production polynomial evaluation.
#[test]
fn k_minus_one_shares_are_uniform_exhaustively() {
    for secret in [0u8, 1, 0x5a, 0xff] {
        let mut seen = [false; 256];
        for a in 0..=255u8 {
            let y = gf256::horner(&[secret, a], 7);
            assert!(!seen[usize::from(y)]);
            seen[usize::from(y)] = true;
        }
        let mut seen = vec![false; 65_536];
        for a1 in 0..=255u8 {
            for a2 in 0..=255u8 {
                let y1 = gf256::horner(&[secret, a1, a2], 1);
                let y2 = gf256::horner(&[secret, a1, a2], 2);
                let slot = usize::from(y1) << 8 | usize::from(y2);
                assert!(!seen[slot]);
                seen[slot] = true;
            }
        }
    }
}

/// The same property statistically, through `split` itself: the
/// distribution of one share byte is indistinguishable for secrets 0x00
/// and 0xff (chi-squared with 255 degrees of freedom, p = 0.001 critical
/// value 330.5).
#[test]
fn one_share_of_two_is_statistically_uniform() {
    const N: usize = 25_600;
    for secret in [0x00u8, 0xff] {
        let mut counts = [0usize; 256];
        let mut r = rng(secret);
        for _ in 0..N {
            let shares = split_with(&mut r, &[secret], 2, 2).unwrap();
            counts[usize::from(shares[0].data_for_tests()[0])] += 1;
        }
        let expected = (N / 256) as f64;
        let chi2: f64 = counts
            .iter()
            .map(|&c| {
                let d = c as f64 - expected;
                d * d / expected
            })
            .sum();
        assert!(chi2 < 330.5, "secret {secret:#x}: chi2 = {chi2}");
    }
}

// ----------------------------------------------------- prime-field sharing

#[test]
fn field_element_conversions() {
    assert_eq!(FieldElement::from_u64(7).to_u128().unwrap(), 7);
    assert_eq!(FieldElement::from_i128(-5).to_i128().unwrap(), -5);
    assert_eq!(
        FieldElement::from_i128(i128::MIN + 1).to_i128().unwrap(),
        i128::MIN + 1
    );
    assert_eq!(
        FieldElement::from_u128(u128::MAX).to_u128().unwrap(),
        u128::MAX
    );
    assert!(
        FieldElement::from_i128(-1)
            .to_u128()
            .unwrap_err()
            .is_limit_exceeded()
    );
    let x = FieldElement::from_u64(1234);
    assert_eq!(FieldElement::from_bytes(&x.to_bytes()).unwrap(), x);
    // The order ℓ itself is not canonical.
    let mut l = [0u8; 32];
    l.copy_from_slice(&crate::encoding::hex_decode(FIELD_ORDER_LE_HEX).unwrap());
    assert!(FieldElement::from_bytes(&l).unwrap_err().is_malformed());
    assert_eq!(
        (FieldElement::from_u64(3) * FieldElement::from_u64(5) - FieldElement::one())
            .to_u128()
            .unwrap(),
        14
    );
    assert!(!format!("{x:?}").contains("1234"));
}

#[test]
fn prime_field_shamir() {
    let secret = FieldElement::from_i128(-987_654_321_000);
    let shares = split_field_with(&mut rng(6), secret, 3, 6).unwrap();
    let got = combine_field(&[shares[5].clone(), shares[0].clone(), shares[2].clone()]).unwrap();
    assert_eq!(got.to_i128().unwrap(), -987_654_321_000);
    assert_eq!(combine_field(&shares).unwrap(), secret);
    assert!(combine_field(&shares[..2]).unwrap_err().is_malformed());
    let dup = [shares[0].clone(), shares[0].clone(), shares[1].clone()];
    assert!(combine_field(&dup).unwrap_err().is_malformed());
    // Extra shares are checked.
    let mut bad = shares.clone();
    bad[4] = bad[4].with_value_for_tests(FieldElement::from_u64(1));
    assert!(combine_field(&bad).unwrap_err().is_verification_failure());
    // Shares are additively homomorphic: share-wise sums reconstruct sums.
    let a = split_field_with(&mut rng(7), FieldElement::from_u64(40), 2, 3).unwrap();
    let b = split_field_with(&mut rng(8), FieldElement::from_u64(2), 2, 3).unwrap();
    let sum: Vec<FieldShare> = a
        .iter()
        .zip(&b)
        .map(|(x, y)| x.add_share(y).unwrap())
        .collect();
    assert_eq!(combine_field(&sum[1..]).unwrap().to_u128().unwrap(), 42);
    // Encoding round trip.
    let bytes = shares[3].to_secret_bytes();
    assert_eq!(
        FieldShare::from_secret_bytes(bytes.expose()).unwrap(),
        shares[3]
    );
}

proptest! {
    #[test]
    fn byte_sharing_round_trips(
        secret in proptest::collection::vec(any::<u8>(), 0..64),
        k in 2u8..6,
        extra in 0u8..4,
        seed in any::<u8>(),
    ) {
        let n = k + extra;
        let shares = split_with(&mut rng(seed), &secret, k, n).unwrap();
        let start = usize::from(extra);
        let got = combine(&shares[start..]).unwrap();
        prop_assert_eq!(got.expose(), secret.as_slice());
    }

    #[test]
    fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        let _ = Share::from_secret_bytes(&bytes);
        let _ = FieldShare::from_secret_bytes(&bytes);
        for magic in [SHARE_MAGIC, FIELD_SHARE_MAGIC] {
            let mut framed = magic.to_vec();
            framed.push(SHARING_FORMAT_VERSION);
            framed.extend_from_slice(&bytes);
            let _ = Share::from_secret_bytes(&framed);
            let _ = FieldShare::from_secret_bytes(&framed);
        }
    }
}

#[test]
fn share_equality_compares_header_and_secret_data() {
    // `==` on shares compares the secret part in constant time (manual
    // implementations with `subtle`, not derived slice equality); the
    // timing cannot be asserted here, the semantics can.
    let a = split_with(&mut rng(40), b"secret payload", 2, 3).unwrap();
    let b = split_with(&mut rng(40), b"secret payload", 2, 3).unwrap();
    assert!(a == b, "identical splits are equal");
    assert!(a[0] != a[1], "different indices differ");
    let other = split_with(&mut rng(41), b"secret payload", 2, 3).unwrap();
    assert!(a[0] != other[0], "different set ids / data differ");
    // Same header, different data: re-encode with one data byte flipped.
    let mut bytes = a[0].to_secret_bytes().expose().to_vec();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    let tampered = Share::from_secret_bytes(&bytes).unwrap();
    assert!(tampered != a[0], "different data differ");
    assert_eq!(tampered.index(), a[0].index());
    // Data of another length never compares equal.
    let short = split_with(&mut rng(40), b"secret", 2, 3).unwrap();
    assert!(short[0] != a[0]);

    let f = split_field_with(&mut rng(42), FieldElement::from_u64(7), 2, 3).unwrap();
    let g = split_field_with(&mut rng(42), FieldElement::from_u64(7), 2, 3).unwrap();
    assert!(f == g);
    assert!(f[0] != f[1]);
    let h = split_field_with(&mut rng(42), FieldElement::from_u64(8), 2, 3).unwrap();
    assert!(f[0] != h[0], "same header, different value");
}
