//! DER: SPKI, PKCS#8, PKCS#1 RSA keys and ECDSA signatures.

use std::sync::LazyLock;

use proptest::prelude::*;

use super::{bytes, config, mutate, mutations};
use crate::classical::{
    ClassicalAlgorithm, ClassicalKeySpec, ClassicalPrivateKey, ClassicalPublicKey,
    ClassicalSignature,
};
use crate::external::{
    ExternalKeyPolicy, ExternalPrivateKey, ExternalPublicKey, MlDsaParameterSet,
};

/// DER samples: (SPKI, PKCS#8, an ECDSA DER signature or empty, PKCS#1).
struct DerSamples {
    spki: Vec<Vec<u8>>,
    pkcs8: Vec<Vec<u8>>,
    ecdsa: Vec<(ClassicalAlgorithm, Vec<u8>)>,
    pkcs1: Vec<Vec<u8>>,
}

static DER: LazyLock<DerSamples> = LazyLock::new(|| {
    let mut spki = Vec::new();
    let mut pkcs8 = Vec::new();
    let mut ecdsa = Vec::new();
    let mut pkcs1 = Vec::new();
    for (spec, alg) in [
        (
            ClassicalKeySpec::EcP256,
            ClassicalAlgorithm::EcdsaP256Sha256,
        ),
        (
            ClassicalKeySpec::EcP384,
            ClassicalAlgorithm::EcdsaP384Sha384,
        ),
        (
            ClassicalKeySpec::EcP521,
            ClassicalAlgorithm::EcdsaP521Sha512,
        ),
        (
            ClassicalKeySpec::Rsa2048,
            ClassicalAlgorithm::RsaPkcs1v15Sha256,
        ),
    ] {
        let key = ClassicalPrivateKey::generate(spec).expect("classical key");
        spki.push(key.public_key().to_spki_der().to_vec());
        pkcs8.push(key.to_pkcs8_der().expect("pkcs8").expose().to_vec());
        let sig = key.sign(alg, b"message").expect("sign");
        if ECDSA.contains(&alg) {
            ecdsa.push((alg, sig.to_der().expect("ecdsa der")));
        }
        if let Some(der) =
            ExternalPublicKey::from_classical(key.public_key().clone()).rsa_pkcs1_der()
        {
            pkcs1.push(der);
        }
    }
    let ed = ExternalPrivateKey::ed25519_from_seed(&[9u8; 32]);
    let ml = ExternalPrivateKey::ml_dsa_from_seed(MlDsaParameterSet::MlDsa44, &[3u8; 32])
        .expect("ml-dsa key");
    for key in [ed, ml] {
        spki.push(
            key.public_key()
                .expect("public")
                .to_spki_der()
                .expect("spki"),
        );
        pkcs8.push(key.to_pkcs8_der().expect("pkcs8").expose().to_vec());
    }
    DerSamples {
        spki,
        pkcs8,
        ecdsa,
        pkcs1,
    }
});

const ECDSA: [ClassicalAlgorithm; 3] = [
    ClassicalAlgorithm::EcdsaP256Sha256,
    ClassicalAlgorithm::EcdsaP384Sha384,
    ClassicalAlgorithm::EcdsaP521Sha512,
];

fn parse_all_der(input: &[u8]) {
    let policy = ExternalKeyPolicy::legacy();
    let _ = ClassicalPublicKey::from_spki_der(input);
    let _ = ClassicalPrivateKey::from_pkcs8_der(input);
    let _ = ClassicalPrivateKey::rsa_from_pkcs1_der(input);
    let _ = ExternalPublicKey::from_spki_der(input);
    let _ = ExternalPublicKey::rsa_from_pkcs1_der(input);
    let _ = ExternalPrivateKey::from_pkcs8_der(input, &policy);
    let _ = ExternalPrivateKey::rsa_from_pkcs1_der(input, &policy);
    for alg in ECDSA {
        let _ = ClassicalSignature::from_ecdsa_der(alg, input);
        let _ = ClassicalSignature::from_ecdsa_fixed(alg, input);
        let _ = ClassicalSignature::from_bytes(alg, input);
    }
    let _ = ClassicalSignature::from_bytes(ClassicalAlgorithm::RsaPkcs1v15Sha256, input);
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn arbitrary_bytes_never_panic_any_der_parser(input in bytes()) {
        parse_all_der(&input);
        let mut seq = vec![0x30, 0x82];
        seq.extend_from_slice(&u16::try_from(input.len()).unwrap_or(0).to_be_bytes());
        seq.extend_from_slice(&input);
        parse_all_der(&seq);
    }

    #[test]
    fn mutated_der_never_panics(muts in mutations(), which in 0usize..32) {
        let d = &*DER;
        let mut all: Vec<&[u8]> = Vec::new();
        all.extend(d.spki.iter().map(Vec::as_slice));
        all.extend(d.pkcs8.iter().map(Vec::as_slice));
        all.extend(d.pkcs1.iter().map(Vec::as_slice));
        all.extend(d.ecdsa.iter().map(|(_, s)| s.as_slice()));
        let sample = all[which % all.len()];
        parse_all_der(&mutate(sample, &muts));
    }

}

#[test]
fn der_round_trips() {
    let d = &*DER;
    let policy = ExternalKeyPolicy::default();
    for s in &d.spki {
        let parsed = ExternalPublicKey::from_spki_der(s);
        assert_eq!(
            parsed.ok().and_then(|k| k.to_spki_der().ok()),
            Some(s.clone())
        );
    }
    for p in &d.pkcs8 {
        let parsed = ExternalPrivateKey::from_pkcs8_der(p, &policy);
        assert!(parsed.is_ok());
    }
    for (alg, s) in &d.ecdsa {
        let parsed = ClassicalSignature::from_ecdsa_der(*alg, s);
        assert_eq!(parsed.ok().and_then(|x| x.to_der().ok()), Some(s.clone()));
    }
    for p in &d.pkcs1 {
        let parsed = ExternalPublicKey::rsa_from_pkcs1_der(p);
        assert_eq!(parsed.ok().and_then(|k| k.rsa_pkcs1_der()), Some(p.clone()));
    }
}
