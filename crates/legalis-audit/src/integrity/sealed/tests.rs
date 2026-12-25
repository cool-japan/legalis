#![allow(deprecated)]

use super::*;
use crate::chain::tests::sample;
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::Validity;

fn key(seed: u8) -> SigningKey {
    SigningKey::generate_with(
        SignatureAlgorithm::default(),
        &mut DeterministicRng::from_seed([seed; 32]),
    )
    .unwrap()
}

/// A hash chain of `n` sample records.
fn chain(n: usize) -> Vec<AuditRecord> {
    let mut out: Vec<AuditRecord> = Vec::new();
    for i in 0..n {
        let mut r = sample(i + 1);
        r.relink(out.last().map(|p| p.record_hash.clone()));
        out.push(r);
    }
    out
}

fn noon() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0)
        .single()
        .unwrap()
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(noon()))
}

fn metadata() -> SealMetadata {
    SealMetadata::new("Records Office".into(), "Litigation hold".into())
        .with_jurisdiction("JP".into())
        .with_retention(30)
        .add_custom("case_id".into(), "12345".into())
}

fn manager(seed: u8) -> SealManager {
    SealManager::with_signing_key(key(seed)).with_clock(clock())
}

fn trust_of(key: &PublicKey) -> TrustStore {
    let mut trust = TrustStore::new();
    trust.insert(key.clone(), Validity::unbounded()).unwrap();
    trust
}

fn at_noon() -> SystemTime {
    SystemTime::from(noon())
}

#[test]
fn a_seal_verifies_under_the_sealing_key_only() {
    let mut m = manager(1);
    let sealed = m.seal_records(chain(3), metadata()).unwrap();
    assert!(sealed.merkle_root.starts_with("sha256:"));
    assert!(sealed.seal_signature.starts_with(SEAL_SIGNATURE_PREFIX));
    assert_eq!(sealed.sealed_at, noon());
    assert!(m.verify_seal(&sealed).unwrap());
    let public = m.verifying_key().unwrap().clone();
    assert_eq!(sealed.public_key, public.to_string());
    sealed.verify_with_key(&public).unwrap();
    assert_eq!(
        sealed.verify_with(&trust_of(&public), at_noon()).unwrap(),
        public.key_id()
    );

    // Another manager's key does not accept it.
    let other = manager(2);
    assert!(!other.verify_seal(&sealed).unwrap());
    let err = sealed
        .verify_with(&trust_of(other.verifying_key().unwrap()), at_noon())
        .unwrap_err();
    assert!(!err.is_not_configured(), "{err}");
}

#[test]
fn the_serialized_seal_contains_no_secret() {
    let k = key(3);
    let secret = legalis_crypto::encoding::base64url_encode(k.export_secret().expose());
    let mut m = SealManager::with_private_key(secret.clone()).with_clock(clock());
    let sealed = m.seal_records(chain(2), metadata()).unwrap();
    let json = sealed.to_json().unwrap();
    assert!(!json.contains(&secret));
    assert!(!json.contains("priv_"));
    assert!(!format!("{m:?}").contains(&secret));
    // The text key round-trips to the same public key.
    assert_eq!(m.public_key(), k.public_key().to_string());
    let back = SealedLog::from_json(&json).unwrap();
    back.verify_with_key(k.public_key()).unwrap();
}

#[test]
fn an_attacker_reseal_is_rejected_under_the_pinned_key() {
    let mut m = manager(4);
    let sealed = m.seal_records(chain(3), metadata()).unwrap();

    // The attacker rewrites a record (with a correct record hash) and
    // re-seals everything with a key of their own.
    let mut records = sealed.records.clone();
    records[1].statute_id = "rewritten".into();
    let prev = records[1].previous_hash.clone();
    records[1].relink(prev);
    let attacker = key(66);
    let forged =
        SealedLog::seal_with(records, sealed.metadata.clone(), &attacker, &*clock()).unwrap();

    // It is consistent with its own embedded key ...
    forged.verify_integrity().unwrap();
    // ... and rejected under every key we trust.
    assert!(!m.verify_seal(&forged).unwrap());
    let ours = m.verifying_key().unwrap().clone();
    assert!(matches!(
        forged.verify_with_key(&ours),
        Err(AuditError::TamperDetected(_))
    ));
    assert!(forged.verify_with(&trust_of(&ours), at_noon()).is_err());

    // Pasting our public key into the forged log does not help.
    let mut pasted = forged.clone();
    pasted.public_key = ours.to_string();
    assert!(pasted.verify_with_key(&ours).is_err());
    assert!(pasted.verify_with(&trust_of(&ours), at_noon()).is_err());
    assert!(!m.verify_seal(&pasted).unwrap());
}

#[test]
fn altered_metadata_records_and_order_are_detected() {
    let mut m = manager(5);
    let sealed = m.seal_records(chain(3), metadata()).unwrap();
    let public = m.verifying_key().unwrap().clone();

    let mut changes: Vec<SealedLog> = Vec::new();
    let mut s = sealed.clone();
    s.metadata.jurisdiction = Some("US".into());
    changes.push(s);
    let mut s = sealed.clone();
    s.metadata.custom.insert("case_id".into(), "99999".into());
    changes.push(s);
    let mut s = sealed.clone();
    s.metadata.retention_days = Some(3650);
    changes.push(s);
    let mut s = sealed.clone();
    s.metadata.purpose = "other".into();
    changes.push(s);
    let mut s = sealed.clone();
    s.sealed_at += chrono::Duration::nanoseconds(1);
    changes.push(s);
    let mut s = sealed.clone();
    s.seal_id = "another".into();
    changes.push(s);
    // A record edited without re-hashing.
    let mut s = sealed.clone();
    s.records[0].statute_id = "edited".into();
    changes.push(s);
    // A record edited and re-hashed.
    let mut s = sealed.clone();
    s.records[2].statute_id = "edited".into();
    let prev = s.records[2].previous_hash.clone();
    s.records[2].relink(prev);
    changes.push(s);
    // Reordered, removed, duplicated records.
    let mut s = sealed.clone();
    s.records.swap(0, 1);
    changes.push(s);
    let mut s = sealed.clone();
    s.records.pop();
    changes.push(s);
    let mut s = sealed.clone();
    let first = s.records[0].clone();
    s.records.push(first);
    changes.push(s);

    for (i, changed) in changes.iter().enumerate() {
        assert!(
            changed.verify_with_key(&public).is_err(),
            "change {i} accepted"
        );
        assert!(changed.verify_integrity().is_err(), "change {i} consistent");
        assert!(!m.verify_seal(changed).unwrap(), "change {i} accepted");
    }
}

/// The root recomputed from the documented layout with SHA-256 alone
/// (RFC 6962 section 2.1: leaf = H(0x00 || data), node = H(0x01 || l || r),
/// three leaves split 2 + 1).
#[test]
fn the_merkle_root_follows_rfc6962_over_the_documented_leaves() {
    use legalis_crypto::hash::sha256;
    let records = chain(3);
    let leaves: Vec<[u8; 32]> = records
        .iter()
        .map(|r| {
            let mut data = vec![0u8];
            data.extend_from_slice(SEALED_LOG_RECORDS_DOMAIN.as_bytes());
            data.push(0);
            data.extend_from_slice(r.id.as_bytes());
            data.extend_from_slice(r.record_hash.as_bytes());
            *sha256(&data).as_bytes()
        })
        .collect();
    let node = |a: &[u8; 32], b: &[u8; 32]| {
        let mut data = vec![1u8];
        data.extend_from_slice(a);
        data.extend_from_slice(b);
        *sha256(&data).as_bytes()
    };
    let root = node(&node(&leaves[0], &leaves[1]), &leaves[2]);
    let expected = format!("sha256:{}", legalis_crypto::encoding::hex_encode(&root));
    let sealed = SealedLog::seal_with(records, metadata(), &key(6), &*clock()).unwrap();
    assert_eq!(sealed.merkle_root, expected);
}

#[test]
fn text_keys_must_be_signing_keys() {
    assert!(SealedLog::seal(chain(1), metadata(), "test_private_key").is_err());
    let bad = SealManager::with_private_key("my_private_key".into());
    assert_eq!(bad.public_key(), "");
    let mut bad = bad;
    let err = bad.seal_records(chain(1), metadata()).unwrap_err();
    assert!(err.is_not_configured(), "{err}");
    assert!(
        bad.verify_seal(&SealedLog::seal_with(chain(1), metadata(), &key(7), &*clock()).unwrap())
            .is_err()
    );
    assert!(SealManager::try_with_private_key("my_private_key").is_err());

    let k = key(8);
    let text = legalis_crypto::encoding::base64url_encode(k.export_secret().expose());
    let sealed = SealedLog::seal(chain(2), metadata(), &text).unwrap();
    sealed.verify_with_key(k.public_key()).unwrap();
}

#[test]
fn empty_and_unhashable_sets_are_not_sealed() {
    assert!(SealedLog::seal_with(Vec::new(), metadata(), &key(9), &*clock()).is_err());
    let mut records = chain(2);
    records[1].record_hash = "sha256:00".into();
    assert!(SealedLog::seal_with(records, metadata(), &key(9), &*clock()).is_err());
}

/// The layout 0.1.6 wrote (the "public key" was the private key itself).
const SEAL_V016: &str = r#"{
  "seal_id": "4f0c1ad2-7d3a-4a62-9a55-21b1e4c3f0aa",
  "sealed_at": "2025-06-01T10:00:00Z",
  "records": [],
  "merkle_root": "1c9a7e3b5d",
  "seal_signature": "seal_sig_3f2a_1c9a7e3b5d",
  "public_key": "pub_priv_1234abcd",
  "metadata": {"sealing_authority": "a", "purpose": "b", "jurisdiction": null,
               "retention_days": null, "custom": {}}
}"#;

#[test]
fn seals_written_by_0_1_6_never_verify() {
    let legacy = SealedLog::from_json(SEAL_V016).unwrap();
    assert!(legacy.is_legacy_v016());
    let err = legacy.verify_integrity().unwrap_err();
    assert!(err.is_legacy_hash(), "{err}");
    assert!(
        legacy
            .verify_with_key(key(1).public_key())
            .unwrap_err()
            .is_legacy_hash()
    );
    assert!(!legacy.verify().unwrap());
    assert!(!manager(1).verify_seal(&legacy).unwrap());
    // A forged 0.1.6-style signature on a current log is refused too.
    let mut current = SealedLog::seal_with(chain(1), metadata(), &key(1), &*clock()).unwrap();
    current.seal_signature = "seal_sig_3f2a_1c9a".into();
    assert!(current.verify_with_key(key(1).public_key()).is_err());
}

#[test]
fn the_old_entry_points_never_claim_authenticity() {
    let sealed = SealedLog::seal_with(chain(2), metadata(), &key(10), &*clock()).unwrap();
    let err = sealed.verify().unwrap_err();
    assert!(err.is_not_configured(), "{err}");
    let report = SealVerificationReport::verify(&sealed);
    assert!(!report.is_valid);
    assert!(
        report
            .error
            .as_deref()
            .is_some_and(|e| e.contains("verify_with"))
    );

    let mut tampered = sealed.clone();
    tampered.metadata.purpose = "x".into();
    assert!(!tampered.verify().unwrap());
}

#[test]
fn reports_use_the_trusted_key_and_the_given_time() {
    let k = key(11);
    let sealed = SealedLog::seal_with(chain(2), metadata(), &k, &*clock()).unwrap();
    let later = noon() + chrono::Duration::days(31);
    let report = SealVerificationReport::verify_with(&sealed, &trust_of(k.public_key()), later);
    assert!(report.is_valid, "{:?}", report.error);
    assert!(report.is_expired);
    assert_eq!(report.age_days, 31);
    assert_eq!(report.verified_at, later);
    assert_eq!(report.record_count, 2);

    let wrong = SealVerificationReport::verify_with_key(&sealed, key(12).public_key(), noon());
    assert!(!wrong.is_valid);
    assert!(wrong.error.is_some());
    assert!(!wrong.is_expired);
}

#[test]
fn a_revoked_sealing_key_is_refused_after_revocation() {
    let k = key(13);
    let sealed = SealedLog::seal_with(chain(1), metadata(), &k, &*clock()).unwrap();
    let mut trust = trust_of(k.public_key());
    let revoked_at = at_noon() + std::time::Duration::from_secs(60);
    trust.revoke(&k.key_id(), revoked_at).unwrap();
    assert!(sealed.verify_with(&trust, at_noon()).is_ok());
    assert!(
        sealed
            .verify_with(&trust, revoked_at + std::time::Duration::from_secs(1))
            .is_err()
    );
}

#[test]
fn expiry_follows_the_injected_clock() {
    let c = clock();
    let mut m = SealManager::with_signing_key(key(14)).with_clock(c.clone());
    let sealed = m
        .seal_records(
            chain(1),
            SealMetadata::new("a".into(), "b".into()).with_retention(1),
        )
        .unwrap();
    assert!(!sealed.is_expired_at(noon()));
    assert_eq!(sealed.age_days_at(noon()), 0);
    assert!(m.get_expired_seals().is_empty());
    c.advance(chrono::Duration::days(2));
    assert_eq!(m.get_expired_seals().len(), 1);
    assert!(sealed.is_expired_at(noon() + chrono::Duration::days(2)));
    // No retention: never expires.
    let forever = m
        .seal_records(chain(1), SealMetadata::new("a".into(), "b".into()))
        .unwrap();
    assert!(!forever.is_expired_at(noon() + chrono::Duration::days(100_000)));
}

#[test]
fn a_fresh_manager_seals_with_a_post_quantum_hybrid_key() {
    let mut m = SealManager::try_new().unwrap();
    let k = m.verifying_key().unwrap().clone();
    assert_eq!(k.algorithm(), SignatureAlgorithm::Ed25519MlDsa65);
    assert!(k.algorithm().is_post_quantum());
    let sealed = m.seal_records(chain(1), metadata()).unwrap();
    assert!(m.verify_seal(&sealed).unwrap());
    assert_eq!(
        SealManager::new().verifying_key().map(PublicKey::algorithm),
        Some(SignatureAlgorithm::Ed25519MlDsa65)
    );
}

#[test]
fn many_seals_by_one_manager_each_verify() {
    let mut m = manager(15);
    for i in 0..3 {
        let md = SealMetadata::new(format!("Authority{i}"), format!("Purpose{i}"));
        m.seal_records(chain(i + 1), md).unwrap();
    }
    assert_eq!(m.get_all_seals().len(), 3);
    for seal in m.get_all_seals() {
        assert!(m.verify_seal(seal).unwrap());
    }
}
