//! Mutated valid encodings and round trips for the formats whose samples
//! need a protocol run (data-key descriptors, prime-field shares, commit
//! records and disclosures, quorum policies and certificates, FROST), the
//! fixed-length parsers (secp256k1, field elements, ML-KEM ciphertexts) and
//! the remaining text entry points.

use std::str::FromStr;
use std::sync::LazyLock;

use proptest::prelude::*;

use super::{bytes, config, mutate, mutations, text_of};
use crate::commit::{Disclosure, Opening, RecordBuilder, SignedRecord, SignedRecordRoot};
use crate::kem::Decapsulator;
use crate::keystore::DataKeyDescriptor;
use crate::sharing::{FieldElement, FieldShare};
use crate::sign::quorum::{QuorumCertificate, QuorumPolicy};
use crate::sign::{SignatureAlgorithm, SigningKey};

/// (name, encoding, parser) for every sample of this file.
type Parser = fn(&[u8]) -> bool;

struct Extra {
    samples: Vec<(&'static str, Vec<u8>, Parser)>,
    secp_signature: [u8; 65],
    mlkem_ciphertext: Vec<u8>,
    mlkem_key: crate::kem::RecipientSecretKey,
}

static EXTRA: LazyLock<Extra> = LazyLock::new(|| {
    let mut samples: Vec<(&'static str, Vec<u8>, Parser)> = Vec::new();
    let descriptor = DataKeyDescriptor::generate(crate::aead::AeadAlgorithm::default())
        .expect("descriptor")
        .to_bytes();
    samples.push(("LGDI", descriptor, |b| {
        DataKeyDescriptor::from_bytes(b).is_ok()
    }));
    let field = crate::sharing::split_field(FieldElement::from_u64(42), 2, 3).expect("split");
    samples.push(("LGHF", field[0].to_secret_bytes().expose().to_vec(), |b| {
        FieldShare::from_secret_bytes(b).is_ok()
    }));
    let signer = SigningKey::generate(SignatureAlgorithm::Ed25519).expect("key");
    let record = RecordBuilder::new("legalis/fuzz/record/v1")
        .and_then(|r| r.field("a", b"1"))
        .and_then(|r| r.field("b", b"2"))
        .and_then(RecordBuilder::build)
        .and_then(|r| r.sign(&signer))
        .expect("record");
    samples.push((
        "LGCH",
        record
            .to_secret_bytes()
            .expect("record bytes")
            .expose()
            .to_vec(),
        |b| SignedRecord::from_secret_bytes(b).is_ok(),
    ));
    samples.push(("LGCR", record.root().to_bytes(), |b| {
        SignedRecordRoot::from_bytes(b).is_ok()
    }));
    samples.push((
        "LGCD",
        record.disclose(&["b"]).expect("disclose").to_bytes(),
        |b| Disclosure::from_bytes(b).is_ok(),
    ));
    let (_, opening) = crate::commit::commit("legalis/fuzz/commit/v1", b"value").expect("commit");
    samples.push(("LGCO", opening.to_secret_bytes().expose().to_vec(), |b| {
        Opening::from_secret_bytes(b).is_ok()
    }));
    let members: Vec<SigningKey> = (0..3)
        .map(|_| SigningKey::generate(SignatureAlgorithm::default()).expect("member"))
        .collect();
    let policy = QuorumPolicy::builder("legalis/fuzz/quorum/v1")
        .members(members.iter().map(SigningKey::key_id))
        .threshold(2)
        .build()
        .expect("policy");
    let mut cert = QuorumCertificate::new(&policy);
    for m in &members[..2] {
        cert.add(policy.sign(m, "legalis/fuzz/q/v1", b"m").expect("sign"))
            .expect("add");
    }
    samples.push(("LGQP", policy.to_bytes(), |b| {
        QuorumPolicy::from_bytes(b).is_ok()
    }));
    samples.push(("LGQC", cert.to_bytes(), |b| {
        QuorumCertificate::from_bytes(b).is_ok()
    }));
    #[cfg(feature = "frost-ed25519")]
    {
        use crate::sign::frost::{
            FrostCommitment, FrostGroup, FrostKeyShare, FrostSignatureShare, FrostSigningPackage,
        };
        let (group, shares) = FrostGroup::generate(2, 3).expect("frost");
        let (n0, c0) = shares[0].commit().expect("commit");
        let (_, c1) = shares[1].commit().expect("commit");
        let package =
            FrostSigningPackage::new(&group, "legalis/fuzz/frost/v1", b"m", vec![c0.clone(), c1])
                .expect("package");
        let share = n0.sign(&shares[0], &package).expect("share");
        samples.push(("LGFG", group.to_bytes(), |b| {
            FrostGroup::from_bytes(b).is_ok()
        }));
        samples.push(
            ("LGFS", shares[0].to_secret_bytes().expose().to_vec(), |b| {
                FrostKeyShare::from_secret_bytes(b).is_ok()
            }),
        );
        samples.push(("LGFC", c0.to_bytes(), |b| {
            FrostCommitment::from_bytes(b).is_ok()
        }));
        samples.push(("LGFZ", share.to_bytes(), |b| {
            FrostSignatureShare::from_bytes(b).is_ok()
        }));
    }
    let secp = crate::secp256k1::Secp256k1SigningKey::from_bytes(&[5u8; 32])
        .and_then(|k| k.sign_prehash(&[9u8; 32]))
        .expect("secp256k1")
        .to_bytes();
    let mlkem_key = crate::kem::RecipientSecretKey::generate(crate::kem::KemAlgorithm::MlKem768)
        .expect("ml-kem");
    let (ct, _) = crate::kem::encapsulate(mlkem_key.public_key()).expect("encapsulate");
    Extra {
        samples,
        secp_signature: secp,
        mlkem_ciphertext: ct.as_bytes().to_vec(),
        mlkem_key,
    }
});

proptest! {
    #![proptest_config(config())]

    #[test]
    fn protocol_samples_mutated_never_panic(which in 0usize..32, muts in mutations()) {
        let e = &*EXTRA;
        let (_, sample, parse) = &e.samples[which % e.samples.len()];
        let mutated = mutate(sample, &muts);
        let _ = parse(&mutated);
        super::binary::parse_all(&mutated);
    }

    #[test]
    fn fixed_length_parsers_never_panic(sig in any::<[u8; 65]>(), scalar in any::<[u8; 32]>(), prehash in any::<[u8; 32]>()) {
        if let Ok(s) = crate::secp256k1::RecoverableSignature::from_bytes(&sig) {
            let _ = s.recover_prehash(&prehash);
            let _ = s.recover_eip191_signer(&prehash);
        }
        if let Ok(k) = crate::secp256k1::Secp256k1SigningKey::from_bytes(&scalar) {
            let _ = k.sign_prehash(&prehash);
        }
        let _ = FieldElement::from_bytes(&scalar);
        let _ = crate::kem::raw::X25519Secret::from_bytes(&scalar).diffie_hellman(&prehash);
    }

    #[test]
    fn recoverable_signature_edits_never_panic(index in 0usize..65, value in any::<u8>(), prehash in any::<[u8; 32]>()) {
        let mut sig = EXTRA.secp_signature;
        sig[index] = value;
        if let Ok(s) = crate::secp256k1::RecoverableSignature::from_bytes(&sig) {
            let _ = s.recover_prehash(&prehash);
        }
        let mut v = EXTRA.secp_signature;
        v[64] = value;
        if let Ok(s) = crate::secp256k1::RecoverableSignature::from_bytes(&v) {
            prop_assert!(s.recovery_id() <= 3);
        }
    }

    #[test]
    fn ml_kem_ciphertext_mutations_never_panic(muts in mutations()) {
        let e = &*EXTRA;
        let mutated = mutate(&e.mlkem_ciphertext, &muts);
        if let Ok(ct) = crate::kem::KemCiphertext::from_bytes(crate::kem::KemAlgorithm::MlKem768, &mutated) {
            let _ = e.mlkem_key.decapsulate(&ct);
        }
        let _ = e.mlkem_key.public_key();
        let _ = crate::kem::raw::MlKem768DecapsulationKey::from_seed(&[1u8; 64]).decapsulate(&mutated);
        let _ = crate::kem::raw::ml_kem_768_encapsulate(&mutated);
    }

    #[test]
    fn remaining_text_entry_points_never_panic(raw in bytes(), muts in mutations()) {
        let text = text_of(&raw);
        let _ = crate::hash::PrefixedDigest::from_str(&text);
        let _ = crate::encoding::hex_decode_array::<32>(&text);
        let _ = crate::classical::ClassicalAlgorithm::from_jws_name(&text);
        for base in crate::multiformats::Multibase::ALL {
            let _ = base.decode_body(&text);
        }
        let digest = crate::hash::digest(crate::hash::HashAlgorithm::Sha256, &raw);
        if let Ok(d) = digest {
            let s = d.to_string();
            prop_assert_eq!(crate::hash::PrefixedDigest::from_str(&s).ok(), Some(d));
            let _ = crate::hash::PrefixedDigest::from_str(&text_of(&mutate(s.as_bytes(), &muts)));
        }
    }

    #[test]
    fn segwit_addresses_round_trip_and_never_panic(
        version in 0u8..17,
        program in proptest::collection::vec(any::<u8>(), 2..41),
        muts in mutations(),
    ) {
        if let Ok(address) = crate::encoding::segwit_address_encode("bc", version, &program) {
            let decoded = crate::encoding::segwit_address_decode("bc", &address);
            prop_assert_eq!(decoded.ok(), Some((version, program.clone())));
            let _ = crate::encoding::segwit_address_decode("bc", &text_of(&mutate(address.as_bytes(), &muts)));
        }
    }
}

/// Every sample parses and re-encodes to itself.
#[test]
fn protocol_samples_round_trip() {
    let e = &*EXTRA;
    for (name, sample, parse) in &e.samples {
        assert!(parse(sample), "{name} sample does not parse");
    }
    let find = |n: &str| {
        e.samples
            .iter()
            .find(|(name, _, _)| *name == n)
            .map(|(_, s, _)| s.clone())
            .unwrap_or_default()
    };
    let lgdi = find("LGDI");
    assert_eq!(
        DataKeyDescriptor::from_bytes(&lgdi)
            .map(|d| d.to_bytes())
            .ok(),
        Some(lgdi)
    );
    let lgqp = find("LGQP");
    assert_eq!(
        QuorumPolicy::from_bytes(&lgqp).map(|d| d.to_bytes()).ok(),
        Some(lgqp)
    );
    let lgqc = find("LGQC");
    assert_eq!(
        QuorumCertificate::from_bytes(&lgqc)
            .map(|d| d.to_bytes())
            .ok(),
        Some(lgqc)
    );
    let lgcr = find("LGCR");
    assert_eq!(
        SignedRecordRoot::from_bytes(&lgcr)
            .map(|d| d.to_bytes())
            .ok(),
        Some(lgcr)
    );
    let lgcd = find("LGCD");
    assert_eq!(
        Disclosure::from_bytes(&lgcd).map(|d| d.to_bytes()).ok(),
        Some(lgcd)
    );
    let lghf = find("LGHF");
    assert_eq!(
        FieldShare::from_secret_bytes(&lghf)
            .map(|d| d.to_secret_bytes().expose().to_vec())
            .ok(),
        Some(lghf)
    );
    let lgco = find("LGCO");
    assert_eq!(
        Opening::from_secret_bytes(&lgco)
            .map(|d| d.to_secret_bytes().expose().to_vec())
            .ok(),
        Some(lgco)
    );
    let sig = e.secp_signature;
    assert_eq!(
        crate::secp256k1::RecoverableSignature::from_bytes(&sig)
            .map(|s| s.to_bytes())
            .ok(),
        Some(sig)
    );
}
