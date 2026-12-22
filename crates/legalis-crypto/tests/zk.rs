//! `legalis_crypto::zk` through its public interface only: the frozen
//! version-1 proofs (also verified by the independent Python reference in
//! `tests/data/zk_ristretto255.py`), the issuer flow across serialisation
//! and storage, and the shapes the four consumer crates need.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use legalis_crypto::encoding::{hex_decode, hex_encode};
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SigningKey, TrustStore, Validity};
use legalis_crypto::zk::range::{
    BitRangeProof, RangeBits, RangeProof, prove_range, prove_range_bitwise, verify_range,
    verify_range_bitwise,
};
use legalis_crypto::zk::sigma::{self, SigmaProof};
use legalis_crypto::zk::{
    AttributeKind, AttributeValue, Commitment, CommittedAttributes, Comparison, Credential,
    CredentialHeader, CredentialId, Opening, Predicate, Presentation, Proof, ProofContext,
    SignedCommitments, Statement, Witness, commit_with, prove, prove_with, verify,
};
use proptest::prelude::*;

const VECTORS: &str = include_str!("data/zk_ristretto255.txt");

fn rng(seed: u8) -> DeterministicRng {
    DeterministicRng::from_seed([seed; 32])
}

fn unhex(text: &str) -> Vec<u8> {
    if text == "-" {
        Vec::new()
    } else {
        hex_decode(text).unwrap()
    }
}

fn hex_or_dash(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        "-".to_owned()
    } else {
        hex_encode(bytes)
    }
}

/// A context from the three fields a vector line carries.
fn vector_context(domain: &str, subject: &str, nonce: &str) -> ProofContext {
    let context = ProofContext::new(domain, unhex(subject)).unwrap();
    if nonce == "-" {
        context
    } else {
        context.with_nonce(unhex(nonce)).unwrap()
    }
}

fn vector_lines(kind: &str) -> Vec<Vec<&'static str>> {
    let lines: Vec<Vec<&str>> = VECTORS
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split(' ').collect::<Vec<_>>())
        .filter(|fields| fields[0] == kind)
        .collect();
    assert!(!lines.is_empty(), "no {kind} vectors");
    lines
}

/// Flips one bit in the middle of an encoding.
fn damaged(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let at = out.len() / 2;
    out[at] ^= 0x04;
    out
}

/// Prints the proof lines that are embedded in
/// `tests/data/zk_ristretto255.py` (which verifies them with its own
/// implementation and writes them to the vector file):
///
/// ```text
/// cargo nextest run -p legalis-crypto --run-ignored ignored-only \
///     -E 'test(print_proof_vectors)' --no-capture
/// ```
///
/// The proofs are version-1 proofs; they must verify for as long as
/// version 1 is supported. Regenerate only when adding vectors.
#[test]
#[ignore = "prints the proof vectors embedded in tests/data/zk_ristretto255.py"]
fn print_proof_vectors() {
    let domain = "legalis-crypto/test-vector/v1";
    let subject = b"JP-CIVIL-709";
    let nonce = [0x5a_u8; 16];

    // sigma-opening <domain> <subject> <nonce> <commitment> <proof>
    for (seed, with_nonce) in [(1u8, false), (2, true)] {
        let mut source = rng(seed);
        let mut context = ProofContext::new(domain, subject).unwrap();
        if with_nonce {
            context = context.with_nonce(nonce).unwrap();
        }
        let (commitment, opening) = commit_with(&mut source, &34u64.into()).unwrap();
        let proof = sigma::prove_opening(&mut source, &context, &commitment, &opening).unwrap();
        println!(
            "sigma-opening {domain} {} {} {} {}",
            hex_encode(subject),
            hex_or_dash(context.nonce().unwrap_or_default()),
            hex_encode(commitment.as_bytes()),
            hex_encode(&proof.to_bytes()),
        );
    }

    // range <domain> <subject> <nonce> <bits> <commitment,..> <proof>
    for (seed, values) in [(3u8, vec![200u64]), (4, vec![0, 255, 77])] {
        let mut source = rng(seed);
        let context = ProofContext::new(domain, subject).unwrap();
        let pairs: Vec<(Commitment, Opening)> = values
            .iter()
            .map(|v| commit_with(&mut source, &(*v).into()).unwrap())
            .collect();
        let entries: Vec<(&Commitment, &Opening)> = pairs.iter().map(|(c, o)| (c, o)).collect();
        let proof = prove_range(&mut source, &context, RangeBits::Bits8, &entries).unwrap();
        let commitments: Vec<String> = pairs
            .iter()
            .map(|(c, _)| hex_encode(c.as_bytes()))
            .collect();
        println!(
            "range {domain} {} - 8 {} {}",
            hex_encode(subject),
            commitments.join(","),
            hex_encode(&proof.to_bytes()),
        );
    }

    // statement <statement> <committed attributes> <proof>
    let mut source = rng(5);
    let mut witness = Witness::new();
    witness.commit_with(&mut source, "age", 34u64).unwrap();
    witness.commit_with(&mut source, "country", "JP").unwrap();
    let context = ProofContext::new(domain, subject)
        .unwrap()
        .with_nonce(nonce)
        .unwrap();
    for predicate in [
        Predicate::at_least("age", 18u64),
        Predicate::knows("country"),
    ] {
        let statement = Statement::new(predicate, context.clone()).unwrap();
        let proof = prove_with(&mut source, &statement, &witness).unwrap();
        println!(
            "statement {} {} {}",
            hex_encode(&statement.to_bytes()),
            hex_encode(&witness.commitments().to_bytes()),
            hex_encode(&proof.to_bytes()),
        );
    }
}

#[test]
fn frozen_sigma_proofs_verify() {
    for fields in vector_lines("sigma-opening") {
        let context = vector_context(fields[1], fields[2], fields[3]);
        let commitment = Commitment::from_bytes(&unhex(fields[4])).unwrap();
        let bytes = unhex(fields[5]);
        let proof = SigmaProof::from_bytes(&bytes).unwrap();
        sigma::verify_opening(&context, &commitment, &proof).unwrap();
        assert_eq!(proof.to_bytes(), bytes);

        // The same bytes are not a proof under another context...
        let other = ProofContext::new(fields[1], b"JP-CIVIL-710").unwrap();
        assert!(sigma::verify_opening(&other, &commitment, &proof).is_err());
        // ...nor after any damage.
        if let Ok(proof) = SigmaProof::from_bytes(&damaged(&bytes)) {
            assert!(sigma::verify_opening(&context, &commitment, &proof).is_err());
        }
    }
}

#[test]
fn frozen_range_proofs_verify() {
    for fields in vector_lines("range") {
        let context = vector_context(fields[1], fields[2], fields[3]);
        let bits = RangeBits::from_bits(fields[4].parse().unwrap()).unwrap();
        let commitments: Vec<Commitment> = fields[5]
            .split(',')
            .map(|c| Commitment::from_bytes(&unhex(c)).unwrap())
            .collect();
        let bytes = unhex(fields[6]);
        let proof = RangeProof::from_bytes(&bytes).unwrap();
        verify_range(&context, bits, &commitments, &proof).unwrap();
        assert_eq!(proof.to_bytes(), bytes);
        assert_eq!(proof.value_count(), commitments.len());

        if commitments.len() > 1 {
            let mut swapped = commitments.clone();
            swapped.swap(0, 1);
            assert!(verify_range(&context, bits, &swapped, &proof).is_err());
        }
        assert!(verify_range(&context, RangeBits::Bits16, &commitments, &proof).is_err());
        if let Ok(proof) = RangeProof::from_bytes(&damaged(&bytes)) {
            assert!(verify_range(&context, bits, &commitments, &proof).is_err());
        }
    }
}

#[test]
fn frozen_statement_proofs_verify() {
    for fields in vector_lines("statement") {
        let statement = Statement::from_bytes(&unhex(fields[1])).unwrap();
        let attributes = CommittedAttributes::from_bytes(&unhex(fields[2])).unwrap();
        let bytes = unhex(fields[3]);
        let proof = Proof::from_bytes(&bytes).unwrap();
        verify(&statement, &attributes, &proof).unwrap();
        assert_eq!(proof.to_bytes(), bytes);
        assert_eq!(statement.to_bytes(), unhex(fields[1]));
        assert_eq!(attributes.to_bytes(), unhex(fields[2]));

        let elsewhere = statement.clone().with_context(
            ProofContext::new(statement.context().domain(), statement.context().subject()).unwrap(),
        );
        assert!(verify(&elsewhere, &attributes, &proof).is_err());
        if let Ok(proof) = Proof::from_bytes(&damaged(&bytes)) {
            assert!(verify(&statement, &attributes, &proof).is_err());
        }
    }
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// Issuer, holder and verifier as three parties that only exchange text,
/// with the holder's credential kept in a file between sessions.
#[test]
fn issuer_holder_verifier_exchange_text_only() {
    // Issuer.
    let office = SigningKey::generate(Default::default()).unwrap();
    let mut attributes = Witness::new();
    attributes.commit("age", 34u64).unwrap();
    attributes
        .commit(
            "income",
            AttributeValue::Amount {
                minor_units: 2_400_000,
                scale: 0,
            },
        )
        .unwrap();
    attributes.commit("prefecture", "Tokyo").unwrap();
    attributes.commit("resident", true).unwrap();
    attributes
        .commit("registered", AttributeValue::date(2019, 4, 1).unwrap())
        .unwrap();
    let header = CredentialHeader::new(
        CredentialId::new("resident-2026-000017").unwrap(),
        at(1_700_000_000),
        at(1_800_000_000),
    )
    .unwrap();
    let credential = Credential::issue(&office, header, attributes).unwrap();

    // Holder: keeps the credential in a file.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("credential.bin");
    std::fs::write(&path, credential.to_secret_bytes().unwrap().expose()).unwrap();
    drop(credential);

    // Verifier: sends the statement as JSON.
    let nonce: [u8; 32] = legalis_crypto::rand::random_array().unwrap();
    let asked = Statement::new(
        Predicate::at_least("age", 18u64)
            .and(Predicate::is_in("prefecture", ["Tokyo", "Kanagawa"]))
            .and(Predicate::equals("resident", true))
            .and(Predicate::less_than(
                "income",
                AttributeValue::Amount {
                    minor_units: 3_000_000,
                    scale: 0,
                },
            ))
            .and(Predicate::at_most(
                "registered",
                AttributeValue::date(2024, 12, 31).unwrap(),
            )),
        ProofContext::new("legalis/example/housing-benefit/v1", "JP-HOUSING-ACT-12")
            .unwrap()
            .with_nonce(nonce)
            .unwrap(),
    )
    .unwrap();
    let request = serde_json::to_string(&asked).unwrap();

    // Holder: reads the request, answers with JSON.
    let stored = std::fs::read(&path).unwrap();
    let credential = Credential::from_secret_bytes(&stored).unwrap();
    let received: Statement = serde_json::from_str(&request).unwrap();
    assert_eq!(received, asked);
    let answer = serde_json::to_string(&credential.present(&received).unwrap()).unwrap();

    // Nothing the holder sent contains an attribute value in the clear.
    assert!(!answer.contains("Tokyo"));

    // Verifier.
    let mut trust = TrustStore::new();
    trust
        .insert(office.public_key().clone(), Validity::unbounded())
        .unwrap();
    let presentation: Presentation = serde_json::from_str(&answer).unwrap();
    let verified = presentation
        .verify(&trust, at(1_750_000_000), &asked)
        .unwrap();
    assert_eq!(verified.issuer(), office.public_key().key_id());
    assert_eq!(verified.credential_id().as_str(), "resident-2026-000017");
    assert_eq!(verified.expires_at(), at(1_800_000_000));

    // After expiry, with another nonce, or from an unknown office: no.
    assert!(matches!(
        presentation.verify(&trust, at(1_800_000_000), &asked),
        Err(legalis_crypto::CryptoError::ClaimRejected {
            claim: "expires_at",
            ..
        })
    ));
    let replayed = asked.clone().with_context(
        ProofContext::new("legalis/example/housing-benefit/v1", "JP-HOUSING-ACT-12")
            .unwrap()
            .with_nonce([7u8; 32])
            .unwrap(),
    );
    assert!(
        presentation
            .verify(&trust, at(1_750_000_000), &replayed)
            .unwrap_err()
            .is_verification_failure()
    );
    assert!(
        presentation
            .verify(&TrustStore::new(), at(1_750_000_000), &asked)
            .unwrap_err()
            .is_key_not_found()
    );

    // The holder cannot answer a statement that is false for it.
    let minor =
        Statement::new(Predicate::less_than("age", 18u64), asked.context().clone()).unwrap();
    assert!(credential.present(&minor).unwrap_err().is_not_satisfied());
}

/// `legalis-core`: a statute condition becomes a predicate; the proof
/// bytes and the committed attributes travel in its `proof_data` and
/// `public_inputs`; constructs without a proof are refused by name.
#[test]
fn consumer_core_conditions_become_predicates() {
    let mut witness = Witness::new();
    witness.commit("age", 34u64).unwrap();
    witness.commit("income", -5i64).unwrap();
    witness.commit("status", "active").unwrap();

    // Age >= 18 AND (status == "active" OR income > 0) AND NOT status in {..}
    let predicate = Predicate::compare("age", Comparison::GreaterOrEqual, 18u64)
        .and(Predicate::equals("status", "active").or(Predicate::greater_than("income", 0i64)))
        .and(Predicate::is_in("status", ["suspended", "revoked"]).negate());
    let context = ProofContext::new("legalis/core/zkp/v1", "JP-EXAMPLE-ACT-3").unwrap();
    let statement = Statement::new(predicate, context.clone()).unwrap();

    let proof_data = prove(&statement, &witness).unwrap().to_bytes();
    let public_inputs = witness.commitments().to_bytes();

    let proof = Proof::from_bytes(&proof_data).unwrap();
    let attributes = CommittedAttributes::from_bytes(&public_inputs).unwrap();
    verify(&statement, &attributes, &proof).unwrap();

    // A condition this module cannot prove is named, not approximated.
    let error = Statement::new(
        Predicate::at_least("age", 18u64).and(Predicate::unsupported("Condition::Custom")),
        context,
    )
    .unwrap_err();
    assert!(error.is_unsupported());
    assert!(error.to_string().contains("Condition::Custom"), "{error}");
}

/// `legalis-verifier`: a proof that the prover knows the statute text
/// behind a public commitment, tied to the claim it supports.
#[test]
fn consumer_verifier_knowledge_of_a_committed_statute() {
    let statute_digest = legalis_crypto::hash::sha256(b"Art. 709 ...").to_hex();
    let mut witness = Witness::new();
    witness.commit("statute", statute_digest.as_str()).unwrap();
    let published = witness.commitments();

    let claim = ProofContext::new(
        "legalis/verifier/zkp/v1",
        "statute JP-CIVIL-709 is consistent",
    )
    .unwrap();
    let statement = Statement::new(Predicate::knows("statute"), claim).unwrap();
    let proof = prove(&statement, &witness).unwrap();
    verify(&statement, &published, &proof).unwrap();

    // Not a proof of another claim, and not for another commitment.
    let other_claim = statement.clone().with_context(
        ProofContext::new(
            "legalis/verifier/zkp/v1",
            "statute JP-CIVIL-710 is consistent",
        )
        .unwrap(),
    );
    assert!(verify(&other_claim, &published, &proof).is_err());
    let mut other = Witness::new();
    other.commit("statute", "something else").unwrap();
    assert!(verify(&statement, &other.commitments(), &proof).is_err());

    // The auditor who is later shown the text can check it against the
    // commitment: proving that the commitment opens to this digest.
    let reveal = Statement::new(
        Predicate::equals("statute", statute_digest.as_str()),
        statement.context().clone(),
    )
    .unwrap();
    verify(&reveal, &published, &prove(&reveal, &witness).unwrap()).unwrap();
}

/// `legalis-audit`: count in a range, membership in a set, and a
/// compliance flag attested by the auditor.
#[test]
fn consumer_audit_counts_membership_and_attested_compliance() {
    let auditor = SigningKey::generate(Default::default()).unwrap();
    let mut findings = Witness::new();
    findings.commit("record_count", 1_204u64).unwrap();
    findings.commit("jurisdiction", "JP").unwrap();
    findings.commit("compliant", true).unwrap();
    let credential = Credential::issue(
        &auditor,
        CredentialHeader::new(
            CredentialId::new("audit-2026-Q4").unwrap(),
            at(1_700_000_000),
            at(1_800_000_000),
        )
        .unwrap(),
        findings,
    )
    .unwrap();
    let mut trust = TrustStore::new();
    trust
        .insert(auditor.public_key().clone(), Validity::unbounded())
        .unwrap();

    let context = ProofContext::new("legalis/audit/privacy/v1", "trail 7f3a").unwrap();
    for predicate in [
        Predicate::between("record_count", 1_000u64, 5_000u64),
        Predicate::is_in("jurisdiction", ["JP", "DE", "FR"]),
        Predicate::equals("compliant", true),
    ] {
        let statement = Statement::new(predicate, context.clone()).unwrap();
        let presentation = credential.present(&statement).unwrap();
        presentation
            .verify(&trust, at(1_750_000_000), &statement)
            .unwrap();
    }
    // The count is not in another range, and the prover says so.
    let wrong =
        Statement::new(Predicate::between("record_count", 0u64, 1_000u64), context).unwrap();
    assert!(credential.present(&wrong).unwrap_err().is_not_satisfied());
}

/// `legalis-registry`: ownership of a registered entry (knowledge of the
/// opening, fresh per challenge) and a version in a range.
#[test]
fn consumer_registry_ownership_and_version_range() {
    let mut owner = Witness::new();
    owner
        .commit("owner_secret", "correct horse battery staple")
        .unwrap();
    owner.commit("version", 7u64).unwrap();
    let on_chain = owner.commitments();

    let challenge: [u8; 16] = legalis_crypto::rand::random_array().unwrap();
    let context = ProofContext::new("legalis/registry/zkp/v1", "statute JP-CIVIL-709")
        .unwrap()
        .with_nonce(challenge)
        .unwrap();
    let statement = Statement::new(
        Predicate::knows("owner_secret").and(Predicate::between("version", 5u64, 9u64)),
        context,
    )
    .unwrap();
    let proof = prove(&statement, &owner).unwrap();
    verify(&statement, &on_chain, &proof).unwrap();

    // Someone who only has the public commitments cannot make it.
    let mut impostor = Witness::new();
    impostor.commit("owner_secret", "guess").unwrap();
    impostor.commit("version", 7u64).unwrap();
    let forged = prove(&statement, &impostor).unwrap();
    assert!(
        verify(&statement, &on_chain, &forged)
            .unwrap_err()
            .is_verification_failure()
    );
}

/// The two range proofs agree, through the public interface, on values in
/// and out of range.
#[test]
fn the_two_range_proofs_agree() {
    let context = ProofContext::new("legalis-crypto/test/v1", "range").unwrap();
    let mut source = rng(9);
    for value in [0u64, 1, 254, 255, 256, 65_535, 65_536, u64::MAX] {
        let (commitment, opening) = commit_with(&mut source, &value.into()).unwrap();
        for bits in [RangeBits::Bits8, RangeBits::Bits16, RangeBits::Bits64] {
            let logarithmic = prove_range(&mut source, &context, bits, &[(&commitment, &opening)]);
            let bitwise = prove_range_bitwise(&mut source, &context, bits, &commitment, &opening);
            assert_eq!(
                logarithmic.is_ok(),
                value <= bits.max_value(),
                "{value} {bits:?}"
            );
            assert_eq!(logarithmic.is_ok(), bitwise.is_ok(), "{value} {bits:?}");
            if let (Ok(logarithmic), Ok(bitwise)) = (logarithmic, bitwise) {
                verify_range(&context, bits, &[commitment], &logarithmic).unwrap();
                verify_range_bitwise(&context, bits, &commitment, &bitwise).unwrap();
                if bits == RangeBits::Bits64 {
                    // The sizes the documentation states.
                    assert_eq!(logarithmic.to_bytes().len(), 680);
                    assert_eq!(bitwise.to_bytes().len(), 8266);
                }
            }
        }
    }
}

/// Kinds are part of the statement: a value of another kind is an error
/// of the caller, never a silent conversion.
#[test]
fn kinds_do_not_convert() {
    let mut witness = Witness::new();
    witness.commit("n", 5u64).unwrap();
    assert_eq!(
        witness.commitments().get("n").map(|(kind, _)| kind),
        Some(AttributeKind::Unsigned)
    );
    let context = ProofContext::new("legalis-crypto/test/v1", "kinds").unwrap();
    let signed = Statement::new(Predicate::at_least("n", 5i64), context.clone()).unwrap();
    assert!(prove(&signed, &witness).unwrap_err().is_malformed());
    let missing = Statement::new(Predicate::at_least("m", 5u64), context).unwrap();
    assert!(prove(&missing, &witness).unwrap_err().is_malformed());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// No parser of the module panics, whatever it is given, in binary or
    /// in text form.
    #[test]
    fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..600), magic in 0usize..10) {
        let magics: [&[u8; 4]; 10] = [
            b"LGZO", b"LGZA", b"LGZS", b"LGZP", b"LGZC", b"LGZH", b"LGZV", b"LGZG", b"LGZR", b"LGZB",
        ];
        let mut framed = magics[magic].to_vec();
        framed.push(1);
        framed.extend_from_slice(&bytes);
        for input in [&bytes, &framed] {
            let _ = Opening::from_secret_bytes(input);
            let _ = CommittedAttributes::from_bytes(input);
            let _ = Statement::from_bytes(input);
            let _ = Proof::from_bytes(input);
            let _ = SignedCommitments::from_bytes(input);
            let _ = Credential::from_secret_bytes(input);
            let _ = Presentation::from_bytes(input);
            let _ = SigmaProof::from_bytes(input);
            let _ = RangeProof::from_bytes(input);
            let _ = BitRangeProof::from_bytes(input);
            let _ = Commitment::from_bytes(input);
        }
        let text = String::from_utf8_lossy(&bytes);
        let _ = text.parse::<Proof>();
        let _ = text.parse::<Statement>();
        let _ = text.parse::<Presentation>();
        let _ = text.parse::<Commitment>();
        let _ = text.parse::<CredentialId>();
    }

}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// A proof made for one random statement verifies for it and for no
    /// neighbouring bound.
    #[test]
    fn a_bound_proof_is_a_proof_of_that_bound_only(value in any::<u64>(), bound in any::<u64>(), seed in any::<u8>()) {
        let mut source = rng(seed);
        let mut witness = Witness::new();
        witness.commit_with(&mut source, "v", value).unwrap();
        let context = ProofContext::new("legalis-crypto/test/v1", "bound").unwrap();
        let statement = Statement::new(Predicate::at_least("v", bound), context.clone()).unwrap();
        let outcome = prove_with(&mut source, &statement, &witness);
        prop_assert_eq!(outcome.is_ok(), value >= bound);
        if let Ok(proof) = outcome {
            verify(&statement, &witness.commitments(), &proof).unwrap();
            if let Some(higher) = bound.checked_add(1) {
                let stricter = Statement::new(Predicate::at_least("v", higher), context).unwrap();
                prop_assert!(verify(&stricter, &witness.commitments(), &proof).is_err());
            }
        }
    }
}
