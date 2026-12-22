//! Tests of the issuer flow: credentials and presentations.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use proptest::prelude::*;

use super::*;
use crate::rand::DeterministicRng;
use crate::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
use crate::zk::proof::Proof;
use crate::zk::{AttributeValue, Predicate, ProofContext, Statement, Witness};

fn rng(seed: u8) -> DeterministicRng {
    DeterministicRng::from_seed([seed; 32])
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

const ISSUED: u64 = 1_800_000_000;
const EXPIRES: u64 = 1_900_000_000;
const NOW: u64 = 1_850_000_000;

fn issuer(seed: u8, algorithm: SignatureAlgorithm) -> SigningKey {
    SigningKey::generate_with(algorithm, &mut rng(seed)).unwrap()
}

fn trust(keys: &[&SigningKey]) -> TrustStore {
    let mut store = TrustStore::new();
    for key in keys {
        store
            .insert(key.public_key().clone(), Validity::unbounded())
            .unwrap();
    }
    store
}

fn subject(seed: u8) -> Witness {
    let mut source = rng(seed);
    let mut witness = Witness::new();
    witness.commit_with(&mut source, "age", 34u64).unwrap();
    witness.commit_with(&mut source, "country", "JP").unwrap();
    witness
        .commit_with(
            &mut source,
            "income",
            AttributeValue::Amount {
                minor_units: 2_400_000,
                scale: 0,
            },
        )
        .unwrap();
    witness.commit_with(&mut source, "resident", true).unwrap();
    witness
}

fn header(id: &str) -> CredentialHeader {
    CredentialHeader::new(CredentialId::new(id).unwrap(), at(ISSUED), at(EXPIRES)).unwrap()
}

fn credential(key: &SigningKey, id: &str, seed: u8) -> Credential {
    Credential::issue(key, header(id), subject(seed)).unwrap()
}

fn statement(nonce: u8) -> Statement {
    Statement::new(
        Predicate::at_least("age", 18u64)
            .and(Predicate::is_in("country", ["JP", "US"]))
            .and(Predicate::equals("resident", true)),
        ProofContext::new("legalis/test/benefit/v1", "JP-NENKIN-26")
            .unwrap()
            .with_nonce([nonce; 16])
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn issue_present_verify_with_the_default_hybrid_key() {
    let key = issuer(1, SignatureAlgorithm::default());
    assert_eq!(key.algorithm(), SignatureAlgorithm::Ed25519MlDsa65);
    let credential = credential(&key, "cred-2026-000017", 2);
    assert_eq!(credential.id().as_str(), "cred-2026-000017");
    assert_eq!(credential.signed_commitments().expires_at(), at(EXPIRES));
    assert_eq!(credential.signed_commitments().not_before(), at(ISSUED));
    assert_eq!(
        credential.signed_commitments().issuer(),
        key.public_key().key_id()
    );
    assert_eq!(credential.signed_commitments().attributes().len(), 4);

    let statement = statement(7);
    let presentation = credential.present_with(&mut rng(3), &statement).unwrap();
    let verified = presentation
        .verify(&trust(&[&key]), at(NOW), &statement)
        .unwrap();
    assert_eq!(verified.issuer(), key.public_key().key_id());
    assert_eq!(verified.credential_id().as_str(), "cred-2026-000017");
    assert_eq!(verified.expires_at(), at(EXPIRES));
    assert_eq!(verified.not_before(), at(ISSUED));

    // Over the wire.
    let bytes = presentation.to_bytes();
    assert_eq!(&bytes[..5], b"LGZV\x01");
    let received = Presentation::from_bytes(&bytes).unwrap();
    assert_eq!(received, presentation);
    received
        .verify(&trust(&[&key]), at(NOW), &statement)
        .unwrap();
    let text: Presentation = presentation.to_string().parse().unwrap();
    assert_eq!(text, presentation);
    let json = serde_json::to_string(&presentation).unwrap();
    assert_eq!(
        serde_json::from_str::<Presentation>(&json).unwrap(),
        presentation
    );
    assert_eq!(received.statement(), &statement);
    assert_eq!(
        received.signed_commitments(),
        credential.signed_commitments()
    );

    // The system random number generator works too.
    let fresh = credential.present(&statement).unwrap();
    assert_ne!(fresh, presentation);
    fresh.verify(&trust(&[&key]), at(NOW), &statement).unwrap();
}

#[test]
fn every_signature_algorithm_can_issue() {
    for algorithm in [
        SignatureAlgorithm::Ed25519,
        SignatureAlgorithm::MlDsa65,
        SignatureAlgorithm::Ed25519MlDsa65,
    ] {
        let key = issuer(4, algorithm);
        let credential = credential(&key, "c1", 2);
        let presentation = credential.present_with(&mut rng(3), &statement(1)).unwrap();
        presentation
            .verify(&trust(&[&key]), at(NOW), &statement(1))
            .unwrap();
    }
}

#[test]
fn the_issuer_must_be_trusted_and_the_credential_in_its_validity_window() {
    let key = issuer(1, SignatureAlgorithm::Ed25519);
    let other = issuer(2, SignatureAlgorithm::Ed25519);
    let credential = credential(&key, "c1", 2);
    let statement = statement(1);
    let presentation = credential.present_with(&mut rng(3), &statement).unwrap();

    // Unknown issuer.
    let error = presentation
        .verify(&trust(&[&other]), at(NOW), &statement)
        .unwrap_err();
    assert!(error.is_key_not_found(), "{error}");
    assert!(
        presentation
            .verify(&TrustStore::new(), at(NOW), &statement)
            .is_err()
    );

    // Validity window of the credential: [not_before, expires_at).
    let store = trust(&[&key]);
    presentation.verify(&store, at(ISSUED), &statement).unwrap();
    presentation
        .verify(&store, at(EXPIRES - 1), &statement)
        .unwrap();
    for (time, claim) in [
        (ISSUED - 1, "not_before"),
        (0, "not_before"),
        (EXPIRES, "expires_at"),
        (EXPIRES + 1, "expires_at"),
    ] {
        match presentation
            .verify(&store, at(time), &statement)
            .unwrap_err()
        {
            crate::CryptoError::ClaimRejected { claim: c, .. } => assert_eq!(c, claim),
            other => panic!("unexpected {other}"),
        }
    }
    credential
        .signed_commitments()
        .verify(&store, at(NOW))
        .unwrap();
    assert!(
        credential
            .signed_commitments()
            .verify(&store, at(EXPIRES))
            .unwrap_err()
            .is_claim_rejected()
    );

    // The issuer's key is revoked, or not yet valid.
    let mut revoked = trust(&[&key]);
    revoked
        .revoke(&key.public_key().key_id(), at(NOW - 10))
        .unwrap();
    assert!(
        presentation
            .verify(&revoked, at(NOW), &statement)
            .unwrap_err()
            .is_key_unusable()
    );
    let mut later = TrustStore::new();
    later
        .insert(
            key.public_key().clone(),
            Validity::unbounded().starting(at(NOW + 5)),
        )
        .unwrap();
    assert!(
        presentation
            .verify(&later, at(NOW), &statement)
            .unwrap_err()
            .is_key_unusable()
    );
}

#[test]
fn the_verifier_decides_what_must_be_proven() {
    let key = issuer(1, SignatureAlgorithm::Ed25519);
    let store = trust(&[&key]);
    let credential = credential(&key, "c1", 2);
    let presentation = credential.present_with(&mut rng(3), &statement(1)).unwrap();
    // Another nonce: a replay of an old presentation.
    let error = presentation
        .verify(&store, at(NOW), &statement(2))
        .unwrap_err();
    assert!(error.is_verification_failure(), "{error}");
    // A weaker predicate than the verifier asked for.
    let weaker = Statement::new(
        Predicate::at_least("age", 18u64),
        statement(1).context().clone(),
    )
    .unwrap();
    let weak = credential.present_with(&mut rng(3), &weaker).unwrap();
    weak.verify(&store, at(NOW), &weaker).unwrap();
    assert!(
        weak.verify(&store, at(NOW), &statement(1))
            .unwrap_err()
            .is_verification_failure()
    );
    // Swapping the statement inside the presentation does not help: the
    // proof was made for the other one.
    let mut forged = weak.clone();
    forged.statement = statement(1);
    assert!(
        forged
            .verify(&store, at(NOW), &statement(1))
            .unwrap_err()
            .is_verification_failure()
    );

    // A false statement is never presented.
    let minor = Statement::new(
        Predicate::less_than("age", 18u64),
        statement(1).context().clone(),
    )
    .unwrap();
    assert!(
        credential
            .present_with(&mut rng(3), &minor)
            .unwrap_err()
            .is_not_satisfied()
    );
    // An attribute the credential does not have.
    let missing =
        Statement::new(Predicate::knows("height"), statement(1).context().clone()).unwrap();
    assert!(
        credential
            .present_with(&mut rng(3), &missing)
            .unwrap_err()
            .is_malformed()
    );
}

#[test]
fn a_proof_is_bound_to_its_credential() {
    let key = issuer(1, SignatureAlgorithm::Ed25519);
    let store = trust(&[&key]);
    let statement = statement(1);
    let first = credential(&key, "c1", 2);
    let presentation = first.present_with(&mut rng(3), &statement).unwrap();

    // The same commitments signed again under another identifier and
    // another expiry: the old proof does not carry over.
    let resigned = SignedCommitments::sign(
        &key,
        &CredentialHeader::new(
            CredentialId::new("c2").unwrap(),
            at(ISSUED),
            at(EXPIRES + 1_000_000),
        )
        .unwrap(),
        first.signed_commitments().attributes(),
    )
    .unwrap();
    resigned.verify(&store, at(NOW)).unwrap();
    let mut spliced = presentation.clone();
    spliced.signed = resigned.clone();
    assert!(
        spliced
            .verify(&store, at(NOW), &statement)
            .unwrap_err()
            .is_verification_failure()
    );
    // The holder can make a new one for the new credential.
    let second = Credential::from_parts(resigned, subject(2)).unwrap();
    second
        .present_with(&mut rng(3), &statement)
        .unwrap()
        .verify(&store, at(NOW), &statement)
        .unwrap();

    // Another person's credential with the same values: other commitments.
    let neighbour = credential(&key, "c3", 9);
    let mut borrowed = presentation.clone();
    borrowed.signed = neighbour.signed_commitments().clone();
    assert!(
        borrowed
            .verify(&store, at(NOW), &statement)
            .unwrap_err()
            .is_verification_failure()
    );

    // A plain proof (no credential) is not a presentation proof and vice
    // versa, even for the same statement and commitments.
    let plain = crate::zk::prove_with(&mut rng(3), &statement, first.witness()).unwrap();
    crate::zk::verify(&statement, first.signed_commitments().attributes(), &plain).unwrap();
    let mut downgraded = presentation.clone();
    downgraded.proof = plain;
    assert!(downgraded.verify(&store, at(NOW), &statement).is_err());
    assert!(
        crate::zk::verify(
            &statement,
            first.signed_commitments().attributes(),
            presentation.proof()
        )
        .is_err()
    );
}

#[test]
fn signed_commitments_cannot_be_altered() {
    let key = issuer(1, SignatureAlgorithm::Ed25519);
    let store = trust(&[&key]);
    let credential = credential(&key, "c1", 2);
    let signed = credential.signed_commitments();
    let bytes = signed.to_bytes();
    assert_eq!(&bytes[..5], b"LGZC\x01");
    assert_eq!(SignedCommitments::from_bytes(&bytes).unwrap(), *signed);
    assert_eq!(
        signed.to_string().parse::<SignedCommitments>().unwrap(),
        *signed
    );
    // Every single-byte change is caught by the parser or the signature.
    for index in 0..bytes.len() {
        let mut mutated = bytes.clone();
        mutated[index] ^= 1 << (index % 8);
        let accepted = SignedCommitments::from_bytes(&mutated)
            .and_then(|s| s.verify(&store, at(NOW)))
            .is_ok();
        assert!(!accepted, "byte {index}");
    }
    for cut in 0..bytes.len() {
        assert!(SignedCommitments::from_bytes(&bytes[..cut]).is_err());
    }
    // A signature by the same key under another context is not accepted.
    let other_context = key
        .sign("legalis-crypto/zk/other/v1", &signed.signed_bytes())
        .unwrap();
    let mut wrong = signed.clone();
    wrong.signature = other_context;
    assert!(
        wrong
            .verify(&store, at(NOW))
            .unwrap_err()
            .is_verification_failure()
    );
}

#[test]
fn every_single_byte_mutation_of_a_presentation_is_rejected() {
    let key = issuer(1, SignatureAlgorithm::Ed25519);
    let store = trust(&[&key]);
    let credential = credential(&key, "c1", 2);
    let statement = Statement::new(
        Predicate::equals("resident", true).and(Predicate::is_in("country", ["JP", "US"])),
        ProofContext::new("legalis/test/benefit/v1", "S").unwrap(),
    )
    .unwrap();
    let presentation = credential.present_with(&mut rng(3), &statement).unwrap();
    let bytes = presentation.to_bytes();
    for index in 0..bytes.len() {
        let mut mutated = bytes.clone();
        mutated[index] ^= 1 << (index % 8);
        let accepted = Presentation::from_bytes(&mutated)
            .and_then(|p| p.verify(&store, at(NOW), &statement))
            .is_ok();
        assert!(!accepted, "byte {index} of {}", bytes.len());
    }
    for cut in (0..bytes.len()).step_by(3) {
        assert!(Presentation::from_bytes(&bytes[..cut]).is_err());
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(
        Presentation::from_bytes(&longer)
            .unwrap_err()
            .is_malformed()
    );
}

#[test]
fn a_presentation_shows_commitments_but_no_values() {
    let key = issuer(1, SignatureAlgorithm::Ed25519);
    let mut witness = Witness::new();
    let secret_income = 0x0011_2233_4455_6677u64;
    witness
        .commit_with(&mut rng(5), "income", secret_income)
        .unwrap();
    witness
        .commit_with(&mut rng(6), "diagnosis", "a private diagnosis")
        .unwrap();
    let income_opening = witness.opening("income").unwrap().clone();
    let credential = Credential::issue(&key, header("c9"), witness).unwrap();
    let statement = Statement::new(
        Predicate::less_than("income", u64::MAX),
        ProofContext::new("legalis/test/benefit/v1", "S").unwrap(),
    )
    .unwrap();
    let a = credential.present_with(&mut rng(7), &statement).unwrap();
    let b = credential.present_with(&mut rng(8), &statement).unwrap();
    let needles: Vec<Vec<u8>> = vec![
        secret_income.to_le_bytes().to_vec(),
        secret_income.to_be_bytes().to_vec(),
        b"a private diagnosis".to_vec(),
        income_opening.value_scalar.to_bytes().to_vec(),
        income_opening.blinding.to_bytes().to_vec(),
    ];
    for presentation in [&a, &b] {
        let bytes = presentation.to_bytes();
        for needle in &needles {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle.as_slice()));
        }
        let debug = format!("{presentation:?}");
        assert!(!debug.contains("private diagnosis"));
    }
    // What the documentation says is visible, is: the names of every
    // attribute of the credential, and the same commitments each time
    // (two presentations of one credential are linkable).
    assert_eq!(
        a.signed_commitments()
            .attributes()
            .names()
            .collect::<Vec<_>>(),
        ["diagnosis", "income"]
    );
    assert_eq!(a.signed_commitments(), b.signed_commitments());
    assert_ne!(a.proof(), b.proof());
    // The credential itself is secret and says so.
    let debug = format!("{credential:?}");
    assert!(debug.contains("redacted") && !debug.contains("private diagnosis"));
    assert!(!debug.contains(&secret_income.to_string()));
}

#[test]
fn a_credential_is_stored_and_restored() {
    let key = issuer(1, SignatureAlgorithm::Ed25519);
    let credential = credential(&key, "c1", 2);
    let secret = credential.to_secret_bytes().unwrap();
    assert_eq!(&secret.expose()[..5], b"LGZH\x01");
    let restored = Credential::from_secret_bytes(secret.expose()).unwrap();
    assert_eq!(
        restored.signed_commitments(),
        credential.signed_commitments()
    );
    let statement = statement(1);
    restored
        .present_with(&mut rng(3), &statement)
        .unwrap()
        .verify(&trust(&[&key]), at(NOW), &statement)
        .unwrap();
    for cut in (0..secret.len()).step_by(5) {
        assert!(Credential::from_secret_bytes(&secret.expose()[..cut]).is_err());
    }
    // Openings that do not match the signed commitments are refused.
    let error =
        Credential::from_parts(credential.signed_commitments().clone(), subject(3)).unwrap_err();
    assert!(error.is_malformed(), "{error}");
    let mut fewer = Witness::new();
    fewer.commit("age", 34u64).unwrap();
    assert!(Credential::from_parts(credential.signed_commitments().clone(), fewer).is_err());
}

#[test]
fn identifiers_and_headers_are_validated() {
    for good in [
        "a",
        "cred-2026-000017",
        "urn:legalis:credential:17",
        "A.b_c-d",
        &"x".repeat(64),
    ] {
        assert_eq!(CredentialId::new(good).unwrap().as_str(), good);
        assert_eq!(good.parse::<CredentialId>().unwrap().to_string(), good);
    }
    for bad in ["", " ", "a b", "é", "a\n", "a/b", &"x".repeat(65)] {
        assert!(
            CredentialId::new(bad).unwrap_err().is_malformed(),
            "{bad:?}"
        );
    }
    let id = CredentialId::new("c").unwrap();
    assert!(
        CredentialHeader::new(id.clone(), at(10), at(10))
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        CredentialHeader::new(id.clone(), at(11), at(10))
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        CredentialHeader::new(id.clone(), UNIX_EPOCH - Duration::from_secs(1), at(10))
            .unwrap_err()
            .is_malformed()
    );
    let header = CredentialHeader::new(id, at(10) + Duration::from_millis(999), at(20)).unwrap();
    assert_eq!(header.not_before(), at(10));
    assert_eq!(header.expires_at(), at(20));
    assert_eq!(header.id().as_str(), "c");
    // A credential needs at least one attribute.
    let key = issuer(1, SignatureAlgorithm::Ed25519);
    assert!(
        Credential::issue(&key, header, Witness::new())
            .unwrap_err()
            .is_malformed()
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_bytes_never_panic(
        tail in proptest::collection::vec(any::<u8>(), 0..800),
        which in 0usize..4,
    ) {
        // Raw bytes, and bytes behind each valid header.
        let mut bytes = match which {
            0 => Vec::new(),
            1 => b"LGZC\x01".to_vec(),
            2 => b"LGZH\x01".to_vec(),
            _ => b"LGZV\x01".to_vec(),
        };
        bytes.extend_from_slice(&tail);
        let store = TrustStore::new();
        if let Ok(signed) = SignedCommitments::from_bytes(&bytes) {
            prop_assert!(signed.verify(&store, at(NOW)).is_err());
        }
        let _ = Credential::from_secret_bytes(&bytes);
        if let Ok(presentation) = Presentation::from_bytes(&bytes) {
            prop_assert!(presentation.verify(&store, at(NOW), &statement(1)).is_err());
        }
        let _ = Proof::from_bytes(&bytes);
    }
}
