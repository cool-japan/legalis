//! Tests of FROST(Ed25519, SHA-512) threshold signing.

use proptest::prelude::*;

use super::*;
use crate::encoding::hex_decode;
use crate::rand::DeterministicRng;
use crate::sign::{SignatureAlgorithm, TrustStore, Validity};

const CTX: &str = "legalis/registry/frost-release/v1";

fn rng(seed: u8) -> DeterministicRng {
    DeterministicRng::from_seed([seed; 32])
}

fn arr(hex: &str) -> [u8; 32] {
    let v = hex_decode(hex).unwrap();
    let mut a = [0u8; 32];
    a.copy_from_slice(&v);
    a
}

/// Runs both rounds for the given signers and aggregates.
fn run(
    group: &FrostGroup,
    keys: &[FrostKeyShare],
    signers: &[usize],
    message: &[u8],
    seed: u8,
) -> crate::Result<crate::sign::Signature> {
    let mut r = rng(seed);
    let mut nonces = Vec::new();
    let mut commitments = Vec::new();
    for &i in signers {
        let (n, c) = keys[i].commit_with(&mut r)?;
        nonces.push((i, n));
        commitments.push(c);
    }
    let package = FrostSigningPackage::new(group, CTX, message, commitments)?;
    let mut shares = Vec::new();
    for (i, n) in nonces {
        shares.push(n.sign(&keys[i], &package)?);
    }
    package.aggregate(group, &shares)
}

// ------------------------------------------------------------ RFC 9591 E.1

#[test]
fn rfc9591_key_shares_and_aggregate() {
    let secret = arr("7b1c33d3f5291d85de664833beb1ad469f7fb6025a0ec78b3a790c6e13a98304");
    let coeff = arr("178199860edd8c62f5212ee91eff1295d0d670ab4ed4506866bae57e7030b204");
    let (group, keys) = FrostGroup::from_coefficients_for_tests(&secret, &[coeff], 3, 2).unwrap();
    assert_eq!(
        group.public_key().material(),
        &hex_decode("15d21ccd7ee42959562fc8aa63224c8851fb3ec85a3faf66040d380fb9738673").unwrap()[..]
    );
    let expected = [
        "929dcc590407aae7d388761cddb0c0db6f5627aea8e217f4a033f2ec83d93509",
        "a91e66e012e4364ac9aaa405fcafd370402d9859f7b6685c07eed76bf409e80d",
        "d3cb090a075eb154e82fdb4b3cb507f110040905468bb9c46da8bdea643a9a02",
    ];
    for (k, e) in keys.iter().zip(expected) {
        assert_eq!(k.secret_share_bytes_for_tests(), arr(e));
    }
    // Signature shares of P1 and P3 over "test" with the RFC commitments
    // verify and aggregate to the RFC signature, which is an ordinary
    // Ed25519 signature.
    let commitments = vec![
        FrostCommitment::from_parts(
            1,
            arr("b5aa8ab305882a6fc69cbee9327e5a45e54c08af61ae77cb8207be3d2ce13de3"),
            arr("67e98ab55aa310c3120418e5050c9cf76cf387cb20ac9e4b6fdb6f82a469f932"),
        )
        .unwrap(),
        FrostCommitment::from_parts(
            3,
            arr("cfbdb165bd8aad6eb79deb8d287bcc0ab6658ae57fdcc98ed12c0669e90aec91"),
            arr("7487bc41a6e712eea2f2af24681b58b1cf1da278ea11fe4e8b78398965f13552"),
        )
        .unwrap(),
    ];
    let shares = [
        FrostSignatureShare::from_parts(
            1,
            arr("001719ab5a53ee1a12095cd088fd149702c0720ce5fd2f29dbecf24b7281b603"),
        )
        .unwrap(),
        FrostSignatureShare::from_parts(
            3,
            arr("bd86125de990acc5e1f13781d8e32c03a9bbd4c53539bbc106058bfd14326007"),
        )
        .unwrap(),
    ];
    let sig = aggregate_raw(&group, &commitments, b"test", &shares).unwrap();
    assert_eq!(
        crate::encoding::hex_encode(&sig),
        "36282629c383bb820a88b71cae937d41f2f2adfcc3d02e55507e2fb9e2dd3cbe\
         bd9d2b0844e49ae0f3fa935161e1419aab7b47d21a37ebeae1f17d4987b3160b"
    );
    crate::sign::primitives::ed25519_verify(group.public_key().material(), b"test", &sig).unwrap();
    // A tampered share is identified before aggregation.
    let bad = [
        shares[0].clone(),
        FrostSignatureShare::from_parts(
            3,
            arr("bd86125de990acc5e1f13781d8e32c03a9bbd4c53539bbc106058bfd14326006"),
        )
        .unwrap(),
    ];
    let err = aggregate_raw(&group, &commitments, b"test", &bad).unwrap_err();
    assert!(err.is_verification_failure(), "{err}");
}

// ------------------------------------------------------- the state machine

#[test]
fn threshold_signing_produces_a_crate_ed25519_signature() {
    let (group, keys) = FrostGroup::generate_with(&mut rng(1), 2, 3).unwrap();
    assert_eq!(group.threshold(), 2);
    assert_eq!(group.participants(), 3);
    let sig = run(&group, &keys, &[0, 2], b"bundle 2026-12", 2).unwrap();
    assert_eq!(sig.algorithm(), SignatureAlgorithm::Ed25519);
    assert_eq!(sig.key_id(), group.public_key().key_id());
    // An ordinary signature of the group key, verifiable by anyone.
    group
        .public_key()
        .verify(CTX, b"bundle 2026-12", &sig)
        .unwrap();
    let mut trust = TrustStore::new();
    trust
        .insert(group.public_key().clone(), Validity::unbounded())
        .unwrap();
    trust
        .verify_at(std::time::SystemTime::now(), CTX, b"bundle 2026-12", &sig)
        .unwrap();
    assert!(group.public_key().verify(CTX, b"other", &sig).is_err());
    assert!(
        group
            .public_key()
            .verify("legalis/other/v1", b"bundle 2026-12", &sig)
            .is_err()
    );
    // Every 2-subset and the full set work.
    for subset in [&[0usize, 1][..], &[1, 2], &[0, 1, 2]] {
        let sig = run(&group, &keys, subset, b"m", 3).unwrap();
        group.public_key().verify(CTX, b"m", &sig).unwrap();
    }
}

#[test]
fn fewer_than_threshold_or_foreign_commitments_are_refused() {
    let (group, keys) = FrostGroup::generate_with(&mut rng(4), 3, 4).unwrap();
    assert!(
        run(&group, &keys, &[0, 1], b"m", 5)
            .unwrap_err()
            .is_malformed()
    );
    let (other_group, other_keys) = FrostGroup::generate_with(&mut rng(6), 2, 2).unwrap();
    let (_, c0) = keys[0].commit().unwrap();
    let (_, c1) = keys[1].commit().unwrap();
    let (_, c_dup) = keys[1].commit().unwrap();
    // Duplicate participant.
    assert!(
        FrostSigningPackage::new(&group, CTX, b"m", vec![c0.clone(), c1.clone(), c_dup])
            .unwrap_err()
            .is_malformed()
    );
    // A key share of another group cannot sign this group's package.
    let (_, c2) = keys[2].commit().unwrap();
    let package = FrostSigningPackage::new(&group, CTX, b"m", vec![c0, c1, c2]).unwrap();
    let (n, _) = other_keys[0].commit().unwrap();
    assert!(n.sign(&other_keys[0], &package).unwrap_err().is_malformed());
    let _ = other_group;
}

#[test]
fn nonces_are_bound_to_their_commitment_and_used_once() {
    let (group, keys) = FrostGroup::generate_with(&mut rng(7), 2, 3).unwrap();
    let (n0, c0) = keys[0].commit().unwrap();
    let (n0_second, c0_second) = keys[0].commit().unwrap();
    let (n1, c1) = keys[1].commit().unwrap();
    assert_ne!(c0, c0_second);
    // The package lists the second commitment of party 0; signing with the
    // first nonces is refused (they would not match the published
    // commitment, and the share would not verify).
    let package =
        FrostSigningPackage::new(&group, CTX, b"m", vec![c0_second.clone(), c1.clone()]).unwrap();
    assert!(n0.sign(&keys[0], &package).unwrap_err().is_malformed());
    // Nonces of party 1 cannot be used by party 0's key.
    let package2 = FrostSigningPackage::new(&group, CTX, b"m", vec![c0, c1]).unwrap();
    assert!(n1.sign(&keys[0], &package2).unwrap_err().is_malformed());
    // `sign` takes the nonces by value: a second use does not compile
    // (`FrostNonces` is neither `Clone` nor `Copy`).
    let s0 = n0_second.sign(&keys[0], &package).unwrap();
    assert_eq!(s0.index(), 1);
}

#[test]
fn aggregation_checks_coverage_and_every_share() {
    let (group, keys) = FrostGroup::generate_with(&mut rng(8), 2, 3).unwrap();
    let mut r = rng(9);
    let (n0, c0) = keys[0].commit_with(&mut r).unwrap();
    let (n1, c1) = keys[1].commit_with(&mut r).unwrap();
    let package = FrostSigningPackage::new(&group, CTX, b"m", vec![c0, c1]).unwrap();
    let s0 = n0.sign(&keys[0], &package).unwrap();
    let s1 = n1.sign(&keys[1], &package).unwrap();
    // Missing share.
    assert!(
        package
            .aggregate(&group, std::slice::from_ref(&s0))
            .unwrap_err()
            .is_malformed()
    );
    // Repeated share.
    assert!(
        package
            .aggregate(&group, &[s0.clone(), s0.clone()])
            .unwrap_err()
            .is_malformed()
    );
    // Corrupted share value.
    let mut bytes = s1.to_bytes();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    if let Ok(bad) = FrostSignatureShare::from_bytes(&bytes) {
        let err = package.aggregate(&group, &[s0.clone(), bad]).unwrap_err();
        assert!(err.is_verification_failure() || err.is_malformed(), "{err}");
    }
    // In order or not, the honest shares aggregate.
    let sig = package.aggregate(&group, &[s1, s0]).unwrap();
    group.public_key().verify(CTX, b"m", &sig).unwrap();
}

#[test]
fn encodings_round_trip_and_keep_secrets_out_of_debug() {
    let (group, keys) = FrostGroup::generate_with(&mut rng(10), 2, 3).unwrap();
    let g2 = FrostGroup::from_bytes(&group.to_bytes()).unwrap();
    assert_eq!(g2, group);
    let k2 = FrostKeyShare::from_secret_bytes(keys[1].to_secret_bytes().expose()).unwrap();
    assert_eq!(k2.index(), 2);
    let (n, c) = k2.commit().unwrap();
    assert_eq!(FrostCommitment::from_bytes(&c.to_bytes()).unwrap(), c);
    // A restored key share still signs with the others.
    let (n0, c0) = keys[0].commit().unwrap();
    let package = FrostSigningPackage::new(&group, CTX, b"r", vec![c0, c]).unwrap();
    let shares = [
        n0.sign(&keys[0], &package).unwrap(),
        n.sign(&k2, &package).unwrap(),
    ];
    let sh = FrostSignatureShare::from_bytes(&shares[1].to_bytes()).unwrap();
    assert_eq!(sh, shares[1]);
    package.aggregate(&group, &shares).unwrap();
    let secret_hex = crate::encoding::hex_encode(&keys[1].secret_share_bytes_for_tests());
    assert!(!format!("{:?}", keys[1]).contains(&secret_hex));
    assert!(format!("{:?}", keys[1]).contains("redacted"));
    // Parameter checks.
    assert!(FrostGroup::generate(1, 3).unwrap_err().is_malformed());
    assert!(FrostGroup::generate(4, 3).unwrap_err().is_malformed());
    assert!(
        FrostGroup::generate(2, MAX_FROST_PARTICIPANTS + 1)
            .unwrap_err()
            .is_malformed()
    );
}

/// Points are accepted only in their canonical encoding: for every small
/// `y`, the encoding of `y + p` (p = 2^255 − 19), which `decompress` maps
/// to the same point as `y`, is refused as non-canonical.
#[test]
fn non_canonical_point_encodings_are_refused() {
    use curve25519_dalek::edwards::CompressedEdwardsY;
    // p = 2^255 - 19, little-endian.
    let mut p = [0xffu8; 32];
    p[0] = 0xed;
    p[31] = 0x7f;
    let mut aliases_that_decompress = 0;
    for y in 0u8..19 {
        for sign in [0u8, 0x80] {
            // y + p (< 2^255 for y < 19), with the sign bit.
            let mut alias = p;
            alias[0] = p[0].wrapping_add(y);
            alias[31] |= sign;
            if CompressedEdwardsY(alias).decompress().is_some() {
                aliases_that_decompress += 1;
                let err = keys::decode_point(&alias).unwrap_err();
                assert!(err.to_string().contains("non-canonical"), "y = {y}: {err}");
            } else {
                assert!(keys::decode_point(&alias).is_err());
            }
        }
    }
    assert!(aliases_that_decompress > 0);
    let (group, _) = FrostGroup::generate_with(&mut rng(11), 2, 2).unwrap();
    let bytes = group.to_bytes();
    assert_eq!(FrostGroup::from_bytes(&bytes).unwrap().to_bytes(), bytes);
}

proptest! {
    #[test]
    fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
        let _ = FrostGroup::from_bytes(&bytes);
        let _ = FrostKeyShare::from_secret_bytes(&bytes);
        let _ = FrostCommitment::from_bytes(&bytes);
        let _ = FrostSignatureShare::from_bytes(&bytes);
        for magic in [FROST_GROUP_MAGIC, FROST_KEY_SHARE_MAGIC, FROST_COMMITMENT_MAGIC, FROST_SIGNATURE_SHARE_MAGIC] {
            let mut framed = magic.to_vec();
            framed.push(FROST_FORMAT_VERSION);
            framed.extend_from_slice(&bytes);
            let _ = FrostGroup::from_bytes(&framed);
            let _ = FrostKeyShare::from_secret_bytes(&framed);
            let _ = FrostCommitment::from_bytes(&framed);
            let _ = FrostSignatureShare::from_bytes(&framed);
        }
    }
}
