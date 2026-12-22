//! SLH-DSA (FIPS 205) known-answer tests: NIST ACVP-Server sample vectors
//! (keyGen, sigGen and sigVer, the "external / pure" interface), trimmed by
//! `tests/data/slhdsa_extract.py`.

use super::algorithm::{SignatureAlgorithm, SlhDsaSet};
use super::slhdsa::{slhdsa_check_secret, slhdsa_keygen, slhdsa_sign, slhdsa_verify};
use super::{PublicKey, SigningKey};
use crate::encoding::hex_decode;
use crate::rand::DeterministicRng;

fn field(f: &str) -> Vec<u8> {
    if f == "-" {
        Vec::new()
    } else {
        hex_decode(f).unwrap()
    }
}

fn set_of(name: &str) -> SlhDsaSet {
    SignatureAlgorithm::ALL
        .iter()
        .find_map(|a| match a.components() {
            [super::algorithm::Component::SlhDsa(set)] if set.name() == name => Some(*set),
            _ => None,
        })
        .unwrap_or_else(|| panic!("unknown parameter set {name}"))
}

fn lines(data: &str) -> impl Iterator<Item = Vec<&str>> {
    data.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split(' ').collect())
}

#[test]
fn acvp_keygen() {
    let mut sets = std::collections::BTreeSet::new();
    for f in lines(include_str!("../../tests/data/slhdsa_keygen.txt")) {
        let set = set_of(f[0]);
        let (sk_seed, sk_prf, pk_seed, pk) = (field(f[2]), field(f[3]), field(f[4]), field(f[5]));
        let sk = slhdsa_keygen(set, &sk_seed, &sk_prf, &pk_seed).unwrap();
        assert_eq!(&sk[2 * set.n()..], pk.as_slice(), "tc {}", f[1]);
        assert_eq!(slhdsa_check_secret(set, &sk).unwrap(), pk);
        // A wrong PK.root is refused.
        let mut bad = sk.to_vec();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert!(slhdsa_check_secret(set, &bad).unwrap_err().is_malformed());
        sets.insert(f[0]);
    }
    assert_eq!(sets.len(), 12, "{sets:?}");
}

#[test]
fn acvp_siggen_external_pure() {
    let (mut deterministic, mut hedged) = (0, 0);
    for f in lines(include_str!("../../tests/data/slhdsa_siggen.txt")) {
        let set = set_of(f[0]);
        let (sk, msg, ctx, rand, sig) = (
            field(f[3]),
            field(f[4]),
            field(f[5]),
            field(f[6]),
            field(f[7]),
        );
        let opt_rand = if f[2] == "1" {
            deterministic += 1;
            None
        } else {
            hedged += 1;
            Some(rand.as_slice())
        };
        let ours = slhdsa_sign(set, &sk, &msg, &ctx, opt_rand).unwrap();
        assert_eq!(ours.len(), set.signature_len());
        assert!(ours == sig, "tc {} ({}) signature differs", f[1], f[0]);
        let pk = slhdsa_check_secret(set, &sk).unwrap();
        slhdsa_verify(set, &pk, &msg, &ctx, &sig).unwrap();
    }
    assert_eq!((deterministic, hedged), (12, 4));
}

#[test]
fn acvp_sigver_external_pure() {
    let (mut valid, mut invalid) = (0, 0);
    for f in lines(include_str!("../../tests/data/slhdsa_sigver.txt")) {
        let set = set_of(f[0]);
        let (pk, msg, ctx, sig) = (field(f[3]), field(f[4]), field(f[5]), field(f[6]));
        let result = slhdsa_verify(set, &pk, &msg, &ctx, &sig);
        if f[2] == "1" {
            result.unwrap_or_else(|e| panic!("tc {}: {e}", f[1]));
            valid += 1;
        } else {
            assert!(result.is_err(), "tc {} must be rejected", f[1]);
            invalid += 1;
        }
    }
    assert!(valid >= 4 && invalid >= 12, "{valid} {invalid}");
}

#[test]
fn public_api_round_trip_and_cross_set_refusal() {
    // A 128s key through the public API: hedged signatures differ, both
    // verify, and the secret encoding round-trips with PK.root checked.
    let key = SigningKey::generate_with(
        SignatureAlgorithm::SlhDsaSha2_128f,
        &mut DeterministicRng::from_seed([0x05; 32]),
    )
    .unwrap();
    let a = key
        .sign_with(
            &mut DeterministicRng::from_seed([1; 32]),
            "legalis/test/v1",
            b"m",
        )
        .unwrap();
    let b = key
        .sign_with(
            &mut DeterministicRng::from_seed([2; 32]),
            "legalis/test/v1",
            b"m",
        )
        .unwrap();
    assert_ne!(a, b);
    key.public_key()
        .verify("legalis/test/v1", b"m", &a)
        .unwrap();
    key.public_key()
        .verify("legalis/test/v1", b"m", &b)
        .unwrap();
    let secret = key.export_secret();
    let mut tampered = secret.expose().to_vec();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    assert!(
        SigningKey::from_secret_bytes(&tampered)
            .unwrap_err()
            .is_malformed()
    );
    // The same public key bytes under the SHAKE set are another key.
    let mut other = key.public_key().to_bytes();
    other[5] = SignatureAlgorithm::SlhDsaShake128f.id();
    let other = PublicKey::from_bytes(&other).unwrap();
    assert_ne!(other.key_id(), key.key_id());
    assert!(other.verify("legalis/test/v1", b"m", &a).is_err());
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(24))]

    /// Arbitrary bytes behind a valid header of every algorithm (SLH-DSA
    /// included), at arbitrary and at exactly the expected lengths, never
    /// panic the key, secret and signature parsers.
    #[test]
    fn sign_parsers_never_panic(
        index in 0usize..SignatureAlgorithm::ALL.len(),
        body in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..160),
        exact_seed in proptest::prelude::any::<u8>(),
    ) {
        let alg = SignatureAlgorithm::ALL[index];
        for magic in [b"LGVK", b"LGSK", b"LGSG"] {
            let len = match magic {
                b"LGVK" => alg.public_key_len(),
                b"LGSK" => alg.secret_len(),
                _ => alg.signature_len(),
            };
            let exact: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_mul(31) ^ exact_seed).collect();
            for tail in [&body, &exact] {
                let mut bytes = magic.to_vec();
                bytes.push(1);
                bytes.push(alg.id());
                bytes.extend_from_slice(tail);
                let _ = PublicKey::from_bytes(&bytes);
                let _ = SigningKey::from_secret_bytes(&bytes);
                let _ = super::Signature::from_bytes(&bytes);
            }
        }
        let _ = PublicKey::from_bytes(&body);
        let _ = SigningKey::from_secret_bytes(&body);
        let _ = super::Signature::from_bytes(&body);
    }

    /// Arbitrary text never panics the JWK and JWKS parsers.
    #[test]
    fn jwk_parsers_never_panic(text in "\\PC{0,200}") {
        let _ = crate::jwt::Jwk::from_json(&text);
        let _ = crate::jwt::JwkSet::from_json(&text);
        let wrapped = format!("{{\"kty\":\"EC\",\"crv\":\"P-384\",\"x\":\"{text}\",\"y\":\"{text}\"}}");
        let _ = crate::jwt::Jwk::from_json(&wrapped);
    }
}
