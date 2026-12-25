use super::*;
use crate::chain::tests::sample;
use chrono::TimeZone;
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::SignatureAlgorithm;

fn key(seed: u8) -> SigningKey {
    SigningKey::generate_with(
        SignatureAlgorithm::default(),
        &mut DeterministicRng::from_seed([seed; 32]),
    )
    .unwrap()
}

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap()
}

fn setup(threshold: usize) -> (ThresholdConfig, Vec<SigningKey>) {
    let keys: Vec<SigningKey> = (1..=3).map(key).collect();
    let parties = keys
        .iter()
        .enumerate()
        .map(|(i, k)| {
            Party::with_key(
                format!("p{}", i + 1),
                format!("Party {}", i + 1),
                k.public_key(),
            )
        })
        .collect();
    (ThresholdConfig::new(threshold, parties).unwrap(), keys)
}

fn records() -> Vec<AuditRecord> {
    vec![sample(1), sample(2)]
}

#[test]
fn test_party_creation() {
    let party = Party::new(
        "party1".to_string(),
        "Party One".to_string(),
        "pubkey1".to_string(),
    );
    assert_eq!(party.id, "party1");
    assert_eq!(party.name, "Party One");
    assert!(party.parsed_key().is_err());
}

#[test]
fn threshold_config_checks_parties_and_keys() {
    let (config, keys) = setup(2);
    assert_eq!(config.threshold, 2);
    assert_eq!(config.parties.len(), 3);
    let one = vec![Party::with_key("p1", "P1", keys[0].public_key())];
    assert!(ThresholdConfig::new(2, one.clone()).is_err());
    assert!(ThresholdConfig::new(0, one).is_err());
    // 0.1.6 accepted any string as a key.
    let placeholder = vec![Party::new("p1".into(), "P1".into(), "key1".into())];
    assert!(ThresholdConfig::new(1, placeholder).is_err());
    let same_key = vec![
        Party::with_key("p1", "P1", keys[0].public_key()),
        Party::with_key("p2", "P2", keys[0].public_key()),
    ];
    assert!(ThresholdConfig::new(1, same_key).is_err());
    let same_id = vec![
        Party::with_key("p1", "P1", keys[0].public_key()),
        Party::with_key("p1", "P2", keys[1].public_key()),
    ];
    assert!(ThresholdConfig::new(1, same_id).is_err());
}

#[test]
fn two_of_three_parties_approve() {
    let (config, keys) = setup(2);
    let mut verifier = MultiPartyVerifier::new(config);
    let records = records();
    verifier
        .sign_records_at(&records, "p1", &keys[0], at())
        .unwrap();
    let status = verifier.get_signature_status(&records).unwrap();
    assert_eq!(status.current_signatures, 1);
    assert!(!status.is_complete);
    assert!(!verifier.verify_records(&records).unwrap());

    verifier
        .sign_records_at(&records, "p2", &keys[1], at())
        .unwrap();
    let status = verifier.verified_signature_status(&records).unwrap();
    assert_eq!(status.current_signatures, 2);
    assert!(status.is_complete);
    assert_eq!(status.completed_at, Some(at()));
    assert!(verifier.verify_records(&records).unwrap());
}

#[test]
fn sign_records_accepts_an_exported_secret_key() {
    let (config, keys) = setup(1);
    let mut verifier = MultiPartyVerifier::new(config);
    let secret = legalis_crypto::encoding::base64url_encode(keys[0].export_secret().expose());
    verifier.sign_records(&records(), "p1", &secret).unwrap();
    assert!(verifier.verify_records(&records()).unwrap());
    // 0.1.6 ignored the key; a placeholder is now refused.
    assert!(verifier.sign_records(&records(), "p2", "privkey2").is_err());
}

#[test]
fn a_signer_with_another_key_cannot_sign_for_a_party() {
    let (config, keys) = setup(1);
    let mut verifier = MultiPartyVerifier::new(config);
    assert!(
        verifier
            .sign_records_at(&records(), "p1", &keys[1], at())
            .is_err()
    );
    assert!(
        verifier
            .sign_records_at(&records(), "unknown", &keys[0], at())
            .is_err()
    );
}

#[test]
fn forged_0_1_6_signatures_are_rejected() {
    let (config, keys) = setup(1);
    let records = records();
    let data_hash = MultiPartyVerifier::records_digest(&records).unwrap();
    let forged = PartySignature {
        party_id: "p1".into(),
        signature: format!("sig_p1_{data_hash}"),
        signed_at: at(),
    };
    assert!(!forged.verify(&data_hash, &keys[0].public_key().to_string()));
    assert!(forged.verify_for(&config, &data_hash).is_err());
    let mut multi = MultiPartySignature::new(data_hash);
    multi.add_signature(forged, 1);
    assert!(!multi.verify(&config).unwrap());
    #[allow(deprecated)]
    let old = PartySignature::new("p1".into(), "hash123", "privkey1");
    assert!(!old.verify("hash123", &keys[0].public_key().to_string()));
}

#[test]
fn a_share_verifies_only_for_its_message_and_key() {
    let (config, keys) = setup(2);
    let sig = PartySignature::sign(&config, "p1", "sha256:aa", &keys[0], at()).unwrap();
    let p1 = keys[0].public_key().to_string();
    let p2 = keys[1].public_key().to_string();
    assert!(sig.verify("sha256:aa", &p1));
    assert!(!sig.verify("sha256:ab", &p1));
    assert!(!sig.verify("sha256:aa", &p2));
    assert!(sig.verify_for(&config, "sha256:aa").is_ok());
    assert!(sig.verify_for(&config, "sha256:ab").is_err());

    // The same key under another configuration (threshold 1) is another
    // policy: the share does not count there.
    let (other, _) = setup(1);
    assert!(sig.verify_for(&other, "sha256:aa").is_err());

    // A key that is not registered.
    let outsider = key(9);
    let parties = vec![
        Party::with_key("p1", "P1", keys[0].public_key()),
        Party::with_key("p2", "P2", keys[1].public_key()),
    ];
    let small = ThresholdConfig::new(1, parties).unwrap();
    let foreign = PartySignature::sign(&config, "p3", "sha256:aa", &keys[2], at()).unwrap();
    let relabelled = PartySignature {
        party_id: "p2".into(),
        ..foreign
    };
    assert!(relabelled.verify_for(&small, "sha256:aa").is_err());
    assert!(PartySignature::sign(&small, "p1", "sha256:aa", &outsider, at()).is_err());
}

#[test]
fn a_repeated_party_counts_once_and_relabelled_shares_fail() {
    let (config, keys) = setup(2);
    let data_hash = MultiPartyVerifier::records_digest(&records()).unwrap();
    let sig = PartySignature::sign(&config, "p1", &data_hash, &keys[0], at()).unwrap();
    let mut multi = MultiPartySignature::new(data_hash.clone());
    multi.add_signature(sig.clone(), 2);
    multi.add_signature(sig.clone(), 2);
    assert_eq!(multi.signatures.len(), 1);
    assert!(!multi.is_complete(2));
    assert!(!multi.verify(&config).unwrap());

    // The fields are public: a duplicate pushed directly is still not
    // counted twice (and makes the set invalid).
    multi.signatures.push(sig.clone());
    assert!(!multi.verify(&config).unwrap());

    // p1's share presented as p2's.
    let mut relabelled = MultiPartySignature::new(data_hash.clone());
    relabelled.add_signature(sig.clone(), 2);
    relabelled.add_signature(
        PartySignature {
            party_id: "p2".into(),
            ..sig
        },
        2,
    );
    assert!(relabelled.is_complete(2));
    assert!(!relabelled.verify(&config).unwrap());

    let mut checked = MultiPartySignature::new(data_hash.clone());
    let s1 = PartySignature::sign(&config, "p1", &data_hash, &keys[0], at()).unwrap();
    assert!(!checked.try_add_signature(s1.clone(), &config).unwrap());
    assert!(checked.try_add_signature(s1, &config).is_err());
    let s3 = PartySignature::sign(&config, "p3", &data_hash, &keys[2], at()).unwrap();
    assert!(checked.try_add_signature(s3, &config).unwrap());
}

#[test]
fn classical_only_keys_do_not_count() {
    let classical = SigningKey::generate_with(
        SignatureAlgorithm::Ed25519,
        &mut DeterministicRng::from_seed([4; 32]),
    )
    .unwrap();
    let config =
        ThresholdConfig::new(1, vec![Party::with_key("p1", "P1", classical.public_key())]).unwrap();
    let sig = PartySignature::sign(&config, "p1", "sha256:aa", &classical, at()).unwrap();
    assert!(sig.verify_for(&config, "sha256:aa").is_err());
}

#[test]
fn records_digest_binds_order_and_content() {
    let a = sample(1);
    let b = sample(2);
    let ab = MultiPartyVerifier::records_digest(&[a.clone(), b.clone()]).unwrap();
    assert!(ab.starts_with("sha256:"));
    assert_ne!(
        ab,
        MultiPartyVerifier::records_digest(&[b.clone(), a.clone()]).unwrap()
    );
    assert_ne!(
        ab,
        MultiPartyVerifier::records_digest(std::slice::from_ref(&a)).unwrap()
    );
    assert!(MultiPartyVerifier::records_digest(&[]).is_err());

    // The leaf layout, recomputed by hand from the RFC 6962 definition.
    let leaf = |r: &AuditRecord| {
        let mut data = MULTIPARTY_RECORDS_DOMAIN.as_bytes().to_vec();
        data.push(0);
        data.extend_from_slice(r.id.as_bytes());
        data.extend_from_slice(r.record_hash.as_bytes());
        let mut prefixed = vec![0u8];
        prefixed.extend_from_slice(&data);
        legalis_crypto::hash::sha256(&prefixed)
    };
    let mut node = vec![1u8];
    node.extend_from_slice(leaf(&a).as_bytes());
    node.extend_from_slice(leaf(&b).as_bytes());
    assert_eq!(
        ab,
        format!("sha256:{}", legalis_crypto::hash::sha256(&node).to_hex())
    );

    // An edited record with its old hash is refused.
    let (config, keys) = setup(1);
    let mut verifier = MultiPartyVerifier::new(config);
    verifier
        .sign_records_at(&[a.clone(), b.clone()], "p1", &keys[0], at())
        .unwrap();
    let mut edited = b;
    edited.statute_id = "statute-edited".into();
    assert!(verifier.verify_records(&[a, edited]).is_err());
}

#[test]
fn export_is_versioned_and_0_1_6_exports_never_verify() {
    let (config, keys) = setup(2);
    let mut verifier = MultiPartyVerifier::new(config.clone());
    let records = records();
    verifier
        .sign_records_at(&records, "p1", &keys[0], at())
        .unwrap();
    verifier
        .sign_records_at(&records, "p2", &keys[1], at())
        .unwrap();
    let exported = verifier.export_signatures().unwrap();
    let value: serde_json::Value = serde_json::from_str(&exported).unwrap();
    assert_eq!(value["format"], MULTIPARTY_EXPORT_FORMAT);
    assert_eq!(value["version"], MULTIPARTY_EXPORT_VERSION);

    let mut imported = MultiPartyVerifier::new(config.clone());
    imported.import_signatures(&exported).unwrap();
    assert!(imported.verify_records(&records).unwrap());

    let data_hash = MultiPartyVerifier::records_digest(&records).unwrap();
    let legacy = serde_json::json!({
        data_hash.clone(): {
            "data_hash": data_hash,
            "signatures": [
                {"party_id": "p1", "signature": format!("sig_p1_{data_hash}"), "signed_at": "2026-03-01T12:00:00Z"},
                {"party_id": "p2", "signature": format!("sig_p2_{data_hash}"), "signed_at": "2026-03-01T12:00:00Z"}
            ],
            "completed_at": "2026-03-01T12:00:00Z"
        }
    });
    let mut old = MultiPartyVerifier::new(config);
    old.import_signatures(&legacy.to_string()).unwrap();
    assert!(!old.verify_records(&records).unwrap());
    assert!(
        old.import_signatures(
            r#"{"format":"legalis-audit-multiparty","version":9,"signatures":{}}"#
        )
        .is_err()
    );
}

#[test]
fn malformed_signature_texts_never_panic() {
    let (config, keys) = setup(1);
    let good = PartySignature::sign(&config, "p1", "sha256:aa", &keys[0], at()).unwrap();
    let pk = keys[0].public_key().to_string();
    let bytes = good.signature.as_bytes();
    for i in (0..bytes.len()).step_by(7) {
        let mut mutated = bytes.to_vec();
        mutated[i] = if mutated[i] == b'A' { b'B' } else { b'A' };
        let Ok(text) = String::from_utf8(mutated) else {
            continue;
        };
        let sig = PartySignature {
            signature: text,
            ..good.clone()
        };
        assert!(!sig.verify("sha256:aa", &pk) || sig.signature == good.signature);
        let _ = sig.verify_for(&config, "sha256:aa");
    }
    for cut in [0, 5, 6, 10, bytes.len() / 2, bytes.len() - 1] {
        let sig = PartySignature {
            signature: good.signature[..cut].to_string(),
            ..good.clone()
        };
        assert!(!sig.verify("sha256:aa", &pk));
    }
}
