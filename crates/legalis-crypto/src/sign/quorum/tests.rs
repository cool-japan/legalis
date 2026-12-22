//! Tests of k-of-n quorum certificates.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use proptest::prelude::*;

use super::*;
use crate::rand::DeterministicRng;
use crate::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};

const POLICY: &str = "legalis/registry/release-board/v1";
const CTX: &str = "legalis/registry/release/v1";
const MSG: &[u8] = b"release statute bundle 2026-12";

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn key(alg: SignatureAlgorithm, seed: u8) -> SigningKey {
    SigningKey::generate_with(alg, &mut DeterministicRng::from_seed([seed; 32])).unwrap()
}

struct Board {
    keys: Vec<SigningKey>,
    trust: TrustStore,
}

fn board(alg: SignatureAlgorithm, n: u8) -> Board {
    let keys: Vec<SigningKey> = (1..=n).map(|i| key(alg, i)).collect();
    let mut trust = TrustStore::new();
    for k in &keys {
        trust
            .insert(k.public_key().clone(), Validity::unbounded())
            .unwrap();
    }
    Board { keys, trust }
}

fn policy(b: &Board, k: u16) -> QuorumPolicyBuilder {
    QuorumPolicy::builder(POLICY)
        .members(b.keys.iter().map(SigningKey::key_id))
        .threshold(k)
}

#[test]
fn two_of_three_verifies_and_reports_signers() {
    let b = board(SignatureAlgorithm::default(), 3);
    let p = policy(&b, 2).build().unwrap();
    let mut cert = QuorumCertificate::new(&p);
    cert.add(p.sign(&b.keys[2], CTX, MSG).unwrap()).unwrap();
    cert.add(p.sign(&b.keys[0], CTX, MSG).unwrap()).unwrap();
    let v = p.verify(&b.trust, now(), CTX, MSG, &cert).unwrap();
    let mut expected = vec![b.keys[0].key_id(), b.keys[2].key_id()];
    expected.sort();
    assert_eq!(v.signers(), expected.as_slice());
    assert!(v.rejected().is_empty());
    assert!(v.is_satisfied());
    // Round trips.
    let back = QuorumCertificate::from_bytes(&cert.to_bytes()).unwrap();
    assert_eq!(back, cert);
    let text: QuorumCertificate = cert.to_string().parse().unwrap();
    assert_eq!(text, cert);
    let p2 = QuorumPolicy::from_bytes(&p.to_bytes()).unwrap();
    assert_eq!(p2, p);
    assert_eq!(p2.digest(), p.digest());
    p2.verify(&b.trust, now(), CTX, MSG, &back).unwrap();
}

#[test]
fn below_threshold_is_a_verification_failure() {
    let b = board(SignatureAlgorithm::Ed25519MlDsa65, 3);
    let p = policy(&b, 2).build().unwrap();
    let mut cert = QuorumCertificate::new(&p);
    cert.add(p.sign(&b.keys[1], CTX, MSG).unwrap()).unwrap();
    let err = p.verify(&b.trust, now(), CTX, MSG, &cert).unwrap_err();
    assert!(err.is_verification_failure(), "{err}");
    let report = p.examine(&b.trust, now(), CTX, MSG, &cert).unwrap();
    assert!(!report.is_satisfied());
    assert_eq!(report.signers().len(), 1);
    let empty = QuorumCertificate::new(&p);
    assert!(p.verify(&b.trust, now(), CTX, MSG, &empty).is_err());
}

#[test]
fn one_key_counts_once() {
    let b = board(SignatureAlgorithm::MlDsa65, 3);
    let p = policy(&b, 2).build().unwrap();
    let s1 = p.sign(&b.keys[0], CTX, MSG).unwrap();
    let s2 = p.sign(&b.keys[0], CTX, MSG).unwrap(); // hedged: different bytes
    assert_ne!(s1, s2);
    let mut cert = QuorumCertificate::new(&p);
    cert.add(s1.clone()).unwrap();
    assert!(cert.add(s2.clone()).unwrap_err().is_malformed());
    // Even a certificate assembled around the check counts the key once.
    let forged = QuorumCertificate::assemble_for_tests(p.digest(), vec![s1, s2]);
    assert!(
        QuorumCertificate::from_bytes(&forged.to_bytes())
            .unwrap_err()
            .is_malformed()
    );
    let report = p.examine(&b.trust, now(), CTX, MSG, &forged).unwrap();
    assert_eq!(report.signers(), &[b.keys[0].key_id()]);
    assert_eq!(report.rejected()[0].reason(), RejectionReason::Duplicate);
    assert!(!report.is_satisfied());
    // Ignoring invalid entries does not make the duplicate count.
    let lenient = policy(&b, 2)
        .invalid_signatures(InvalidSignatures::Ignore)
        .build()
        .unwrap();
    let forged =
        QuorumCertificate::assemble_for_tests(lenient.digest(), forged.signatures().to_vec());
    assert!(lenient.verify(&b.trust, now(), CTX, MSG, &forged).is_err());
}

#[test]
fn invalid_members_are_rejected_or_ignored_per_policy() {
    let b = board(SignatureAlgorithm::Ed25519MlDsa65, 3);
    let outsider = key(SignatureAlgorithm::Ed25519MlDsa65, 40);
    let mut trust = b.trust.clone();
    trust
        .insert(outsider.public_key().clone(), Validity::unbounded())
        .unwrap();
    for mode in [InvalidSignatures::Reject, InvalidSignatures::Ignore] {
        let p = policy(&b, 2).invalid_signatures(mode).build().unwrap();
        let mut cert = QuorumCertificate::new(&p);
        cert.add(p.sign(&b.keys[0], CTX, MSG).unwrap()).unwrap();
        cert.add(p.sign(&b.keys[1], CTX, MSG).unwrap()).unwrap();
        cert.add(p.sign(&outsider, CTX, MSG).unwrap()).unwrap();
        // A member signature over another message.
        cert.add(p.sign(&b.keys[2], CTX, b"something else").unwrap())
            .unwrap();
        let report = p.examine(&trust, now(), CTX, MSG, &cert).unwrap();
        assert_eq!(report.signers().len(), 2);
        let mut reasons: Vec<_> = report.rejected().iter().map(|r| r.reason()).collect();
        reasons.sort();
        let mut expected = vec![
            RejectionReason::NotAMember,
            RejectionReason::InvalidSignature,
        ];
        expected.sort();
        assert_eq!(reasons, expected);
        let rejected_ids: Vec<_> = report.rejected().iter().map(|r| r.key_id()).collect();
        assert!(rejected_ids.contains(&outsider.key_id()));
        assert!(rejected_ids.contains(&b.keys[2].key_id()));
        let result = p.verify(&trust, now(), CTX, MSG, &cert);
        match mode {
            InvalidSignatures::Reject => {
                assert!(result.unwrap_err().is_verification_failure());
            }
            _ => assert_eq!(result.unwrap().signers().len(), 2),
        }
    }
}

#[test]
fn signatures_are_bound_to_policy_context_and_framing() {
    let b = board(SignatureAlgorithm::Ed25519MlDsa65, 2);
    let p = policy(&b, 2).build().unwrap();
    let other = policy(&b, 1).build().unwrap();
    assert_ne!(p.digest(), other.digest());
    // Signed for the other policy.
    let mut cert = QuorumCertificate::new(&p);
    cert.add(other.sign(&b.keys[0], CTX, MSG).unwrap()).unwrap();
    cert.add(p.sign(&b.keys[1], CTX, MSG).unwrap()).unwrap();
    assert!(p.verify(&b.trust, now(), CTX, MSG, &cert).is_err());
    // A plain signature over the message is not a quorum share.
    let mut cert = QuorumCertificate::new(&p);
    cert.add(b.keys[0].sign(CTX, MSG).unwrap()).unwrap();
    cert.add(p.sign(&b.keys[1], CTX, MSG).unwrap()).unwrap();
    assert!(p.verify(&b.trust, now(), CTX, MSG, &cert).is_err());
    // Another context.
    let mut cert = QuorumCertificate::new(&p);
    cert.add(p.sign(&b.keys[0], CTX, MSG).unwrap()).unwrap();
    cert.add(p.sign(&b.keys[1], CTX, MSG).unwrap()).unwrap();
    assert!(
        p.verify(&b.trust, now(), "legalis/other/v1", MSG, &cert)
            .is_err()
    );
    // A certificate for another policy is refused outright.
    let err = other.examine(&b.trust, now(), CTX, MSG, &cert).unwrap_err();
    assert!(err.is_verification_failure(), "{err}");
}

#[test]
fn classical_members_need_an_explicit_opt_in() {
    let b = board(SignatureAlgorithm::Ed25519, 2);
    let strict = policy(&b, 2).build().unwrap();
    assert!(!strict.allows_classical());
    let mut cert = QuorumCertificate::new(&strict);
    cert.add(strict.sign(&b.keys[0], CTX, MSG).unwrap())
        .unwrap();
    cert.add(strict.sign(&b.keys[1], CTX, MSG).unwrap())
        .unwrap();
    let report = strict.examine(&b.trust, now(), CTX, MSG, &cert).unwrap();
    assert!(report.signers().is_empty());
    assert!(
        report
            .rejected()
            .iter()
            .all(|r| r.reason() == RejectionReason::ClassicalAlgorithm)
    );
    let open = policy(&b, 2).allow_classical(true).build().unwrap();
    let mut cert = QuorumCertificate::new(&open);
    cert.add(open.sign(&b.keys[0], CTX, MSG).unwrap()).unwrap();
    cert.add(open.sign(&b.keys[1], CTX, MSG).unwrap()).unwrap();
    assert_eq!(
        open.verify(&b.trust, now(), CTX, MSG, &cert)
            .unwrap()
            .signers()
            .len(),
        2
    );
}

#[test]
fn trust_store_state_is_applied_per_member() {
    let b = board(SignatureAlgorithm::Ed25519MlDsa65, 3);
    let p = policy(&b, 2)
        .invalid_signatures(InvalidSignatures::Ignore)
        .build()
        .unwrap();
    let mut cert = QuorumCertificate::new(&p);
    for k in &b.keys {
        cert.add(p.sign(k, CTX, MSG).unwrap()).unwrap();
    }
    let mut trust = b.trust.clone();
    trust
        .revoke(&b.keys[0].key_id(), now() - Duration::from_secs(60))
        .unwrap();
    trust.remove(&b.keys[1].key_id());
    let report = p.examine(&trust, now(), CTX, MSG, &cert).unwrap();
    assert_eq!(report.signers(), &[b.keys[2].key_id()]);
    let mut reasons: Vec<_> = report.rejected().iter().map(|r| r.reason()).collect();
    reasons.sort();
    let mut expected = vec![RejectionReason::KeyUnusable, RejectionReason::KeyNotFound];
    expected.sort();
    assert_eq!(reasons, expected);
    assert!(p.verify(&trust, now(), CTX, MSG, &cert).is_err());
    // Before the revocation the revoked key still counts.
    let earlier = now() - Duration::from_secs(3600);
    let mut trust = b.trust.clone();
    trust
        .revoke(&b.keys[0].key_id(), now() - Duration::from_secs(60))
        .unwrap();
    assert_eq!(
        p.verify(&trust, earlier, CTX, MSG, &cert)
            .unwrap()
            .signers()
            .len(),
        3
    );
}

#[test]
fn policy_construction_rules() {
    let b = board(SignatureAlgorithm::Ed25519, 3);
    assert!(policy(&b, 0).build().unwrap_err().is_malformed());
    assert!(policy(&b, 4).build().unwrap_err().is_malformed());
    let dup = QuorumPolicy::builder(POLICY)
        .member(b.keys[0].key_id())
        .member(b.keys[0].key_id())
        .threshold(1)
        .build();
    assert!(dup.unwrap_err().is_malformed());
    assert!(
        QuorumPolicy::builder("no spaces allowed")
            .threshold(1)
            .build()
            .is_err()
    );
    let many = QuorumPolicy::builder(POLICY)
        .members((0..=MAX_QUORUM_MEMBERS).map(|i| {
            let mut id = [0u8; 32];
            id[..8].copy_from_slice(&(i as u64).to_be_bytes());
            crate::sign::PublicKeyId::from_bytes(id)
        }))
        .threshold(1)
        .build();
    assert!(many.unwrap_err().is_limit_exceeded());
    // Member order does not change the policy.
    let p1 = policy(&b, 2).build().unwrap();
    let p2 = QuorumPolicy::builder(POLICY)
        .members(b.keys.iter().rev().map(SigningKey::key_id))
        .threshold(2)
        .build()
        .unwrap();
    assert_eq!(p1.digest(), p2.digest());
    assert_eq!(p1.threshold(), 2);
    assert_eq!(p1.members().count(), 3);
    assert_eq!(p1.name(), POLICY);
    assert_eq!(p1.invalid_signatures(), InvalidSignatures::Reject);
}

proptest! {
    #[test]
    fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
        let _ = QuorumPolicy::from_bytes(&bytes);
        let _ = QuorumCertificate::from_bytes(&bytes);
        for magic in [QUORUM_POLICY_MAGIC, QUORUM_CERTIFICATE_MAGIC] {
            let mut framed = magic.to_vec();
            framed.push(QUORUM_FORMAT_VERSION);
            framed.extend_from_slice(&bytes);
            let _ = QuorumPolicy::from_bytes(&framed);
            let _ = QuorumCertificate::from_bytes(&framed);
        }
    }
}
