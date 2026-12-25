//! RFC 3161 time-stamps against legalis-net's in-process mock TSA, which
//! issues real signed tokens and misbehaves on request.

use super::*;
use crate::AuditError;
use crate::chain::tests::sample;
use base64::Engine;
use legalis_net::test_util::ManualClock;
use legalis_net::test_util::tsa::{MockTsa, TsaMisbehaviour};
use legalis_net::tsa::TimeStampVerifier;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// 2026-05-28T00:26:40Z.
fn fixed_time() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_779_928_000)
}

fn mock() -> MockTsa {
    MockTsa::builder()
        .clock(Arc::new(ManualClock::starting_at(fixed_time())))
        .start()
        .unwrap()
}

fn config() -> TsaConfig {
    TsaConfig::new("mock".into(), "Mock TSA".into(), String::new())
}

fn timestamper(tsa: &MockTsa) -> TsaTimestamper {
    TsaTimestamper::from_client(&config(), tsa.client_builder().unwrap().build().unwrap()).unwrap()
}

fn verifier(tsa: &MockTsa) -> TimeStampVerifier {
    tsa.verifier_builder().build().unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn a_token_from_the_authority_verifies_for_its_record() {
    let tsa = mock();
    let record = sample(1);
    let token = timestamper(&tsa).timestamp(&record).await.unwrap();
    assert_eq!(tsa.issued(), 1);
    assert_eq!(
        token.metadata.get(TIMESTAMP_FORMAT_KEY).map(String::as_str),
        Some(TIMESTAMP_FORMAT_RFC3161)
    );
    assert_eq!(token.hash_algorithm, "SHA-256");
    assert_eq!(token.timestamp, DateTime::<Utc>::from(fixed_time()));

    let verified = token.verify_with(&record, &verifier(&tsa)).unwrap();
    assert_eq!(verified.record_id(), record.id);
    assert_eq!(verified.gen_time(), DateTime::<Utc>::from(fixed_time()));
    assert_eq!(verified.revocation(), [RevocationStatus::NotChecked]);
    assert_eq!(
        Some(verified.serial_number()),
        token.serial_number.as_deref()
    );

    // The imprint is the SHA-256 of the record binding, recomputed here
    // from the documented layout.
    let mut data = crate::contexts::RECORD_TIMESTAMP_DOMAIN.as_bytes().to_vec();
    data.push(0);
    data.extend_from_slice(record.id.as_bytes());
    data.extend_from_slice(record.record_hash.as_bytes());
    let parsed = token.rfc3161_token().unwrap();
    assert_eq!(
        parsed.message_imprint().digest(),
        legalis_crypto::hash::sha256(&data).as_bytes()
    );

    // A stored token survives serialisation.
    let json = serde_json::to_string(&token).unwrap();
    let back: TimestampToken = serde_json::from_str(&json).unwrap();
    assert!(back.verify_with(&record, &verifier(&tsa)).is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn a_token_of_a_revoked_authority_is_refused() {
    use legalis_net::x509::{Certificate, RevocationPolicy, RevocationReason};

    let tsa = mock();
    let record = sample(1);
    let token = timestamper(&tsa).timestamp(&record).await.unwrap();
    let checked = |crl| {
        tsa.verifier_builder()
            .revocation(RevocationPolicy::Required)
            .crls(crl)
            .build()
            .unwrap()
    };
    let good = checked(Some(tsa.crl().build().unwrap()));
    let verified = token.verify_with(&record, &good).unwrap();
    assert!(matches!(
        verified.revocation(),
        [RevocationStatus::Good { .. }]
    ));

    let signer = Certificate::from_der(tsa.signer_certificate_der()).unwrap();
    let crl = tsa
        .crl()
        .revoke(&signer, fixed_time(), Some(RevocationReason::KeyCompromise))
        .build()
        .unwrap();
    let mut registry = TimestampRegistry::new();
    registry.add_token(token.clone());
    for refusing in [checked(Some(crl)), checked(None)] {
        assert!(matches!(
            token.verify_with(&record, &refusing),
            Err(AuditError::TamperDetected(_))
        ));
        assert!(matches!(
            registry.verify_record_with(&record, &refusing),
            TimestampVerification::Invalid(_)
        ));
        assert!(registry.verified_timestamps(&record, &refusing).is_empty());
    }
}

#[test]
fn the_blocking_path_works_outside_a_runtime() {
    let tsa = mock();
    let record = sample(2);
    let token = timestamper(&tsa).timestamp_blocking(&record).unwrap();
    assert!(token.verify_with(&record, &verifier(&tsa)).is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn the_blocking_path_works_inside_a_runtime() {
    let tsa = mock();
    let record = sample(3);
    let stamper = timestamper(&tsa);
    let token = stamper.timestamp_blocking(&record).unwrap();
    assert!(token.verify_with(&record, &verifier(&tsa)).is_ok());
    let batch = stamper
        .timestamp_batch(&[sample(4), sample(5)])
        .await
        .unwrap();
    assert_eq!(batch.len(), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn misbehaving_authorities_give_errors_not_tokens() {
    let tsa = mock();
    let stamper = timestamper(&tsa);
    for fault in [
        TsaMisbehaviour::WrongNonce,
        TsaMisbehaviour::WrongImprint,
        TsaMisbehaviour::BadSignature,
        TsaMisbehaviour::UntrustedSigner,
        TsaMisbehaviour::ExpiredCertificate,
        TsaMisbehaviour::WrongPurposeCertificate,
    ] {
        tsa.misbehave(fault.clone());
        assert!(
            stamper.timestamp(&sample(1)).await.is_err(),
            "{fault:?} was accepted"
        );
    }
    tsa.behave();
    assert!(stamper.timestamp(&sample(1)).await.is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn stored_tokens_are_bound_to_record_anchor_and_fields() {
    let tsa = mock();
    let record = sample(1);
    let token = timestamper(&tsa).timestamp(&record).await.unwrap();
    let v = verifier(&tsa);

    // Another authority's CA is not a trust anchor for this token.
    let other = mock();
    assert!(token.verify_with(&record, &verifier(&other)).is_err());

    // An edited record with its old hash.
    let mut edited = record.clone();
    edited.statute_id = "statute-edited".into();
    assert!(token.verify_with(&edited, &v).is_err());

    // The token presented for another record.
    let other_record = sample(2);
    let mut moved = token.clone();
    moved.record_id = other_record.id;
    moved.record_hash = other_record.record_hash.clone();
    assert!(matches!(
        moved.verify_with(&other_record, &v),
        Err(AuditError::TamperDetected(_))
    ));
    assert!(token.verify_with(&other_record, &v).is_err());

    // Stored fields that differ from the verified token.
    let mut earlier = token.clone();
    earlier.timestamp -= chrono::Duration::days(1);
    assert!(earlier.verify_with(&record, &v).is_err());
    let mut serial = token.clone();
    serial.serial_number = token.serial_number.as_ref().map(|s| format!("{s}00"));
    assert!(serial.verify_with(&record, &v).is_err());
    let mut policy = token.clone();
    policy.policy_oid = Some("1.2.3".into());
    assert!(policy.verify_with(&record, &v).is_err());
}

#[test]
fn tokens_of_0_1_6_and_unsubmitted_tokens_never_verify() {
    let tsa = mock();
    let record = sample(1);
    let legacy_text = base64::engine::general_purpose::STANDARD
        .encode(format!("{}:1700000000:default-tsa", record.record_hash));
    let legacy = TimestampToken::new(
        record.id,
        "default-tsa".into(),
        "Default TSA".into(),
        "SHA-256".into(),
        record.record_hash.clone(),
        legacy_text,
    );
    assert!(legacy.verify_with(&record, &verifier(&tsa)).is_err());
    let marked = legacy.with_metadata(TIMESTAMP_FORMAT_KEY.into(), TIMESTAMP_FORMAT_RFC3161.into());
    assert!(marked.verify_with(&record, &verifier(&tsa)).is_err());

    #[allow(deprecated)]
    let unsubmitted = SimpleTimestampAuthority::new(config()).timestamp(&record);
    assert!(unsubmitted.verify_with(&record, &verifier(&tsa)).is_err());
}

#[test]
fn an_authority_without_url_is_not_configured() {
    let tsa = mock();
    let err = TsaTimestamper::new(&TsaConfig::default(), verifier(&tsa)).unwrap_err();
    assert!(err.is_not_configured(), "{err}");
    let bad_hash =
        TsaConfig::new("t".into(), "T".into(), tsa.url()).with_hash_algorithm("MD5".into());
    assert!(TsaTimestamper::new(&bad_hash, verifier(&tsa)).is_err());
    assert_eq!(
        parse_hash_algorithm("sha512").unwrap(),
        legalis_net::tsa::HashAlgorithm::Sha512
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_configuration_selects_hash_and_policy() {
    let tsa = mock();
    let config = TsaConfig::new("cfg".into(), "Configured".into(), tsa.url())
        .with_hash_algorithm("SHA-512".into())
        .with_policy_oid("1.2.3.4.5".into());
    let http =
        legalis_net::http::HttpClient::new(&legalis_net::HttpClientOptions::new().no_proxy())
            .unwrap();
    let stamper = TsaTimestamper::with_http_client(&config, verifier(&tsa), http).unwrap();
    let record = sample(6);
    let token = stamper.timestamp(&record).await.unwrap();
    assert_eq!(token.hash_algorithm, "SHA-512");
    assert_eq!(token.policy_oid.as_deref(), Some("1.2.3.4.5"));
    assert_eq!(token.tsa_id, "cfg");
    let verified = token.verify_with(&record, &verifier(&tsa)).unwrap();
    assert_eq!(verified.hash_algorithm(), "SHA-512");
    assert_eq!(verified.policy(), "1.2.3.4.5");
    // A token under another policy than the configured one is refused.
    tsa.misbehave(TsaMisbehaviour::WrongPolicy);
    assert!(stamper.timestamp(&record).await.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn the_registry_counts_only_verified_tokens() {
    let tsa = mock();
    let record = sample(1);
    let v = verifier(&tsa);
    let mut registry = TimestampRegistry::new();
    assert_eq!(
        registry.verify_record_with(&record, &v),
        TimestampVerification::NoTimestamp
    );

    let token = timestamper(&tsa).timestamp(&record).await.unwrap();
    registry.add_token(token);
    assert_eq!(
        registry.verify_record_with(&record, &v),
        TimestampVerification::Valid
    );

    // A claim of an earlier time that no authority signed.
    let mut claim = TimestampToken::new(
        record.id,
        "self".into(),
        "Self".into(),
        "SHA-256".into(),
        record.record_hash.clone(),
        "c2VsZg==".into(),
    );
    claim.timestamp = DateTime::<Utc>::from(fixed_time()) - chrono::Duration::days(365);
    registry.add_token(claim.clone());
    assert_eq!(
        registry.earliest_timestamp(record.id),
        Some(claim.timestamp)
    );
    assert_eq!(
        registry.earliest_verified_timestamp(&record, &v),
        Some(DateTime::<Utc>::from(fixed_time()))
    );
    assert_eq!(registry.verified_timestamps(&record, &v).len(), 1);
    assert!(matches!(
        registry.verify_record_with(&record, &v),
        TimestampVerification::Invalid(_)
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn mutated_tokens_never_verify_and_never_panic() {
    let tsa = mock();
    let record = sample(1);
    let token = timestamper(&tsa).timestamp(&record).await.unwrap();
    let v = verifier(&tsa);
    let der = token.rfc3161_token().unwrap().into_der();
    let mut rng = legalis_core::sim_rng::SimRng::seed_from_u64(3161);
    for _ in 0..300 {
        let mut mutated = der.clone();
        let flips = 1 + rng.gen_index(3).unwrap_or(0);
        for _ in 0..flips {
            if let Some(i) = rng.gen_index(mutated.len()) {
                mutated[i] ^= 1 << rng.gen_index(8).unwrap_or(0);
            }
        }
        if rng.gen_bool(0.2) == Some(true) {
            let cut = rng.gen_index(mutated.len()).unwrap_or(0);
            mutated.truncate(cut);
        }
        if mutated == der {
            continue;
        }
        let mut copy = token.clone();
        copy.token = base64::engine::general_purpose::STANDARD.encode(&mutated);
        // A flip inside an unsigned part (e.g. a carried certificate that
        // is not on the path) may leave the token valid; a valid answer
        // must still be the original time and serial.
        if let Ok(verified) = copy.verify_with(&record, &v) {
            assert_eq!(verified.gen_time(), DateTime::<Utc>::from(fixed_time()));
            assert_eq!(
                Some(verified.serial_number()),
                token.serial_number.as_deref()
            );
        }
    }
}
