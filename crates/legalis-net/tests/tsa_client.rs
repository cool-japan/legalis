//! RFC 3161 client and verifier: the mock TSA's real tokens for every key
//! type, every scripted misbehaviour caught, stored-token re-verification,
//! and interoperability with tokens issued by OpenSSL.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use legalis_net::NetError;
use legalis_net::http::HttpClient;
use legalis_net::test_util::tsa::{DEFAULT_POLICY, MockTsa, TsaKeyType, TsaMisbehaviour};
use legalis_net::test_util::{ManualClock, MockHttpServer, MockResponse, ScriptedRandom};
use legalis_net::tsa::{
    FailureInfo, HashAlgorithm, MessageImprint, PkiStatus, TimeStampRequest, TimeStampResponse,
    TimeStampToken, TimeStampVerifier, TsaClient, TsaError,
};
use legalis_net::x509::{Certificate, Crl, RevocationPolicy, RevocationReason, RevocationStatus};
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DATA: &[u8] = include_bytes!("data/tsa/data.txt");
const OPENSSL_CA: &[u8] = include_bytes!("data/tsa/openssl-ca.der");
const OPENSSL_EC_SIGNER: &[u8] = include_bytes!("data/tsa/openssl-ec-signer.der");
const OPENSSL_RSA_SHA256: &[u8] = include_bytes!("data/tsa/openssl-rsa-sha256.tsr");
const OPENSSL_RSA_SHA512_V1: &[u8] = include_bytes!("data/tsa/openssl-rsa-sha512-esscertid-v1.tsr");
const OPENSSL_EC_NOCERTS: &[u8] = include_bytes!("data/tsa/openssl-ecdsa-p384-nocerts.tsr");
const OPENSSL_QUERY: &[u8] = include_bytes!("data/tsa/openssl-sha256.tsq");

/// 2026-12-21 19:13:25 UTC: the second the OpenSSL fixtures were issued.
const FIXTURE_GEN_TIME: u64 = 1_797_880_405;

fn tsa_error(err: &NetError) -> Option<&TsaError> {
    err.as_tsa()
}

async fn happy_path(tsa: &MockTsa) -> TestResult {
    let client = tsa.client_builder()?.build()?;
    let token = client.timestamp(b"audit log segment 7").await?;
    assert_eq!(token.policy(), DEFAULT_POLICY);
    assert_eq!(token.message_imprint().algorithm(), HashAlgorithm::Sha256);
    assert!(token.nonce().is_some_and(|n| n.len() <= 8));
    assert_eq!(token.certificates().len(), 1);
    assert_eq!(token.accuracy(), Some(Duration::from_secs(1)));
    let skew = match token.gen_time().duration_since(SystemTime::now()) {
        Ok(d) => d,
        Err(e) => e.duration(),
    };
    assert!(skew < Duration::from_secs(60));

    // Stored and re-verified later.
    let stored = TimeStampToken::from_der(token.as_der())?;
    assert_eq!(stored, token);
    let verifier = tsa.verifier_builder().build()?;
    let verified = stored.verify_data(&verifier, b"audit log segment 7")?;
    assert_eq!(verified.gen_time(), token.gen_time());
    assert_eq!(verified.signer_certificate(), tsa.signer_certificate_der());
    let err = stored
        .verify_data(&verifier, b"audit log segment 8")
        .err()
        .ok_or("tampered data verified")?;
    assert_eq!(tsa_error(&err), Some(&TsaError::ImprintMismatch));

    // SHA-512 imprints.
    let client = tsa
        .client_builder()?
        .hash_algorithm(HashAlgorithm::Sha512)
        .build()?;
    let token = client.timestamp(b"audit log segment 7").await?;
    assert_eq!(token.message_imprint().digest().len(), 64);
    Ok(())
}

#[tokio::test]
async fn ecdsa_p256_tokens_verify() -> TestResult {
    let tsa = MockTsa::start()?;
    happy_path(&tsa).await?;
    assert_eq!(tsa.issued(), 2);
    Ok(())
}

#[tokio::test]
async fn ed25519_tokens_with_ess_v1_and_key_id_verify() -> TestResult {
    let tsa = MockTsa::builder()
        .key_type(TsaKeyType::Ed25519)
        .ess_v1(true)
        .signer_by_key_id(true)
        .start()?;
    happy_path(&tsa).await
}

#[tokio::test]
async fn rsa_tokens_verify() -> TestResult {
    let tsa = MockTsa::builder().key_type(TsaKeyType::Rsa2048).start()?;
    happy_path(&tsa).await?;
    tsa.misbehave(TsaMisbehaviour::BadSignature);
    let err = tsa
        .client_builder()?
        .build()?
        .timestamp(b"x")
        .await
        .err()
        .ok_or("bad RSA signature accepted")?;
    assert_eq!(tsa_error(&err), Some(&TsaError::SignatureInvalid));
    Ok(())
}

fn expected_kind(misbehaviour: &TsaMisbehaviour, err: &NetError) -> bool {
    let tsa = tsa_error(err);
    match misbehaviour {
        TsaMisbehaviour::WrongNonce => tsa == Some(&TsaError::NonceMismatch),
        TsaMisbehaviour::OmitNonce => tsa == Some(&TsaError::NonceMissing),
        TsaMisbehaviour::WrongImprint => tsa == Some(&TsaError::ImprintMismatch),
        TsaMisbehaviour::WrongPolicy => matches!(tsa, Some(TsaError::PolicyMismatch { .. })),
        TsaMisbehaviour::BadSignature => tsa == Some(&TsaError::SignatureInvalid),
        TsaMisbehaviour::WrongMessageDigest | TsaMisbehaviour::WrongContentType => {
            matches!(tsa, Some(TsaError::SignedAttributes { .. }))
        }
        TsaMisbehaviour::WrongSigningCertificate
        | TsaMisbehaviour::WrongIssuerSerial
        | TsaMisbehaviour::OmitSigningCertificate => {
            matches!(tsa, Some(TsaError::SigningCertificateMismatch { .. }))
        }
        TsaMisbehaviour::ExpiredCertificate | TsaMisbehaviour::UntrustedSigner => {
            matches!(tsa, Some(TsaError::CertificateChain { .. }))
        }
        TsaMisbehaviour::WrongPurposeCertificate | TsaMisbehaviour::NonCriticalEku => {
            matches!(tsa, Some(TsaError::CertificatePurpose { .. }))
        }
        TsaMisbehaviour::SkewedGenTime(_) => {
            matches!(tsa, Some(TsaError::GenTimeOutOfTolerance { .. }))
        }
        TsaMisbehaviour::OmitCertificates => tsa == Some(&TsaError::SignerNotFound),
        TsaMisbehaviour::Reject(fail) => matches!(
            tsa,
            Some(TsaError::Rejected { status: PkiStatus::Rejection, fail_info, .. })
                if fail_info.as_slice() == [*fail]
        ),
        TsaMisbehaviour::WrongMediaType => matches!(err, NetError::Protocol { .. }),
        _ => false,
    }
}

#[tokio::test]
async fn every_misbehaviour_is_caught() -> TestResult {
    let tsa = MockTsa::start()?;
    let client = tsa.client_builder()?.policy(DEFAULT_POLICY).build()?;
    client.timestamp(b"baseline").await?;
    let all = [
        TsaMisbehaviour::WrongNonce,
        TsaMisbehaviour::OmitNonce,
        TsaMisbehaviour::WrongImprint,
        TsaMisbehaviour::WrongPolicy,
        TsaMisbehaviour::BadSignature,
        TsaMisbehaviour::WrongMessageDigest,
        TsaMisbehaviour::WrongContentType,
        TsaMisbehaviour::WrongSigningCertificate,
        TsaMisbehaviour::WrongIssuerSerial,
        TsaMisbehaviour::OmitSigningCertificate,
        TsaMisbehaviour::ExpiredCertificate,
        TsaMisbehaviour::WrongPurposeCertificate,
        TsaMisbehaviour::NonCriticalEku,
        TsaMisbehaviour::UntrustedSigner,
        TsaMisbehaviour::SkewedGenTime(Duration::from_secs(3600)),
        TsaMisbehaviour::OmitCertificates,
        TsaMisbehaviour::Reject(FailureInfo::BadAlg),
        TsaMisbehaviour::Reject(FailureInfo::TimeNotAvailable),
        TsaMisbehaviour::WrongMediaType,
    ];
    for misbehaviour in all {
        tsa.misbehave(misbehaviour.clone());
        match client.timestamp(b"payload").await {
            Ok(token) => return Err(format!("{misbehaviour:?} accepted: {token:?}").into()),
            Err(err) => assert!(
                expected_kind(&misbehaviour, &err),
                "{misbehaviour:?} gave {err:?}"
            ),
        }
    }
    tsa.behave();
    client.timestamp(b"recovered").await?;
    Ok(())
}

#[test]
fn stored_tokens_ignore_the_freshness_tolerance() -> TestResult {
    let clock = Arc::new(ManualClock::starting_at(SystemTime::now()));
    let tsa = MockTsa::builder().clock(clock.clone()).start()?;
    let imprint = MessageImprint::of(HashAlgorithm::Sha256, b"deed")?;
    let request = TimeStampRequest::new(imprint.clone()).with_nonce(&[7, 7, 7]);
    let response = TimeStampResponse::from_der(&tsa.respond(&request)?)?;
    assert_eq!(response.status(), PkiStatus::Granted);
    let token = response.into_token()?;
    assert_eq!(token.nonce(), Some(&[7_u8, 7, 7][..]));

    // A year later the token still proves the time.
    clock.advance(Duration::from_secs(365 * 86_400));
    let verifier = tsa
        .verifier_builder()
        .gen_time_tolerance(Duration::from_secs(1))
        .build()?;
    let verified = token.verify(&verifier, &imprint)?;
    assert_eq!(verified.gen_time(), token.gen_time());
    assert_eq!(verified.policy(), DEFAULT_POLICY);

    // A token without certificates verifies once the signer is configured.
    tsa.misbehave(TsaMisbehaviour::OmitCertificates);
    let bare = TimeStampResponse::from_der(&tsa.respond(&request)?)?.into_token()?;
    assert!(bare.certificates().is_empty());
    let err = bare.verify(&verifier, &imprint).err().ok_or("no signer")?;
    assert_eq!(tsa_error(&err), Some(&TsaError::SignerNotFound));
    let with_signer = tsa
        .verifier_builder()
        .certificate_der(tsa.signer_certificate_der().to_vec())
        .build()?;
    bare.verify(&with_signer, &imprint)?;

    // A verifier trusting another CA rejects the chain.
    let other = MockTsa::start()?;
    let foreign = other.verifier_builder().build()?;
    let err = token.verify(&foreign, &imprint).err().ok_or("foreign CA")?;
    assert!(matches!(
        tsa_error(&err),
        Some(TsaError::CertificateChain { .. })
    ));
    Ok(())
}

fn openssl_verifier() -> Result<TimeStampVerifier, NetError> {
    TimeStampVerifier::builder()
        .trust_anchor_der(OPENSSL_CA.to_vec())
        .clock(Arc::new(ManualClock::starting_at(
            UNIX_EPOCH + Duration::from_secs(FIXTURE_GEN_TIME),
        )))
        .build()
}

#[test]
fn openssl_rsa_sha256_token() -> TestResult {
    let response = TimeStampResponse::from_der(OPENSSL_RSA_SHA256)?;
    assert_eq!(response.status(), PkiStatus::Granted);
    let token = response.into_token()?;
    assert_eq!(token.policy(), "1.3.6.1.4.1.99999.1");
    assert_eq!(
        token.nonce(),
        Some(&[0x81, 0x35, 0x0b, 0x5c, 0xa4, 0xa8, 0x2b, 0x79][..])
    );
    assert_eq!(token.accuracy(), Some(Duration::from_millis(1500)));
    let issued_at = token.gen_time().duration_since(UNIX_EPOCH)?.as_secs();
    assert!(
        (FIXTURE_GEN_TIME..FIXTURE_GEN_TIME + 60).contains(&issued_at),
        "{issued_at}"
    );
    let verified = token.verify_data(&openssl_verifier()?, DATA)?;
    assert_eq!(
        verified.message_imprint().algorithm(),
        HashAlgorithm::Sha256
    );
    assert!(token.verify_data(&openssl_verifier()?, b"other").is_err());
    Ok(())
}

#[test]
fn openssl_rsa_sha512_ess_v1_token() -> TestResult {
    let token = TimeStampResponse::from_der(OPENSSL_RSA_SHA512_V1)?.into_token()?;
    assert_eq!(token.message_imprint().algorithm(), HashAlgorithm::Sha512);
    assert_eq!(
        token.nonce(),
        Some(&[0xe4, 0x8d, 0xc6, 0x40, 0xaf, 0x5b, 0x85, 0xf9][..])
    );
    token.verify_data(&openssl_verifier()?, DATA)?;
    Ok(())
}

#[test]
fn openssl_ecdsa_p384_token_without_certificates() -> TestResult {
    let token = TimeStampResponse::from_der(OPENSSL_EC_NOCERTS)?.into_token()?;
    assert_eq!(token.message_imprint().algorithm(), HashAlgorithm::Sha384);
    assert_eq!(token.nonce(), None);
    assert!(token.certificates().is_empty());
    let err = token
        .verify_data(&openssl_verifier()?, DATA)
        .err()
        .ok_or("verified without the signer certificate")?;
    assert_eq!(tsa_error(&err), Some(&TsaError::SignerNotFound));
    let verifier = TimeStampVerifier::builder()
        .trust_anchor_der(OPENSSL_CA.to_vec())
        .certificate_der(OPENSSL_EC_SIGNER.to_vec())
        .build()?;
    let verified = token.verify_data(&verifier, DATA)?;
    assert_eq!(verified.signer_certificate(), OPENSSL_EC_SIGNER);
    Ok(())
}

#[test]
fn request_encoding_matches_openssl() -> TestResult {
    let imprint = MessageImprint::of(HashAlgorithm::Sha256, DATA)?;
    let request = TimeStampRequest::new(imprint.clone())
        .with_nonce(&[0x81, 0x35, 0x0b, 0x5c, 0xa4, 0xa8, 0x2b, 0x79]);
    assert_eq!(request.to_der(), OPENSSL_QUERY);
    let parsed = TimeStampRequest::from_der(OPENSSL_QUERY)?;
    assert_eq!(parsed, request);
    assert!(parsed.cert_req());

    let random = ScriptedRandom::new([0x0102_0304_0506_0708]);
    let with_policy = TimeStampRequest::new(imprint)
        .with_random_nonce(&random)?
        .with_policy("1.2.3.4")?
        .with_cert_req(false);
    let reparsed = TimeStampRequest::from_der(&with_policy.to_der())?;
    assert_eq!(reparsed, with_policy);
    assert_eq!(reparsed.nonce(), Some(&[1_u8, 2, 3, 4, 5, 6, 7, 8][..]));
    assert!(
        TimeStampRequest::new(MessageImprint::of(HashAlgorithm::Sha256, b"")?)
            .with_policy("not an oid")
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn nonces_with_leading_zeros_and_zero_round_trip() -> TestResult {
    let tsa = MockTsa::start()?;
    for (value, magnitude) in [
        (0x00ff_0000_0000_0001_u64, &[0xff_u8, 0, 0, 0, 0, 0, 1][..]),
        (0x0000_0000_0000_0080, &[0x80][..]),
        (0, &[][..]),
    ] {
        let random = ScriptedRandom::constant(value);
        let request = TimeStampRequest::new(MessageImprint::of(HashAlgorithm::Sha256, b"n")?)
            .with_random_nonce(&random)?;
        assert_eq!(request.nonce(), Some(magnitude));
        assert_eq!(TimeStampRequest::from_der(&request.to_der())?, request);

        let client = tsa
            .client_builder()?
            .random_source(Arc::new(ScriptedRandom::constant(value)))
            .build()?;
        let token = client.timestamp(b"n").await?;
        assert_eq!(token.nonce(), Some(magnitude));
    }
    Ok(())
}

#[test]
fn validity_is_checked_at_gen_time_not_now() -> TestResult {
    // A TSA whose certificates (valid for ten years) expired a decade ago.
    let long_ago = SystemTime::now()
        .checked_sub(Duration::from_secs(20 * 365 * 86_400))
        .ok_or("clock")?;
    let tsa = MockTsa::builder()
        .clock(Arc::new(ManualClock::starting_at(long_ago)))
        .start()?;
    let imprint = MessageImprint::of(HashAlgorithm::Sha256, b"old deed")?;
    let response = tsa.respond(&TimeStampRequest::new(imprint.clone()))?;
    let token = TimeStampResponse::from_der(&response)?.into_token()?;
    let verifier = TimeStampVerifier::builder()
        .trust_anchor_der(tsa.ca_der().to_vec())
        .build()?;
    let verified = token.verify(&verifier, &imprint)?;
    assert!(verified.gen_time() < long_ago + Duration::from_secs(60));
    Ok(())
}

#[test]
fn revocation_of_the_tsa_certificate_is_checked_at_gen_time() -> TestResult {
    let start = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let day = Duration::from_secs(86_400);
    let clock = Arc::new(ManualClock::starting_at(start));
    let tsa = MockTsa::builder().clock(clock.clone()).start()?;
    let imprint = MessageImprint::of(HashAlgorithm::Sha256, b"deed")?;
    let response = tsa.respond(&TimeStampRequest::new(imprint.clone()))?;
    let token = TimeStampResponse::from_der(&response)?.into_token()?;
    clock.advance(2 * day);
    let signer = Certificate::from_der(tsa.signer_certificate_der())?;
    let verify = |policy: Option<RevocationPolicy>, crl: Option<Crl>| {
        let mut builder = tsa.verifier_builder().crls(crl);
        if let Some(policy) = policy {
            builder = builder.revocation(policy);
        }
        token.verify(&builder.build()?, &imprint)
    };

    // No policy: nothing is checked, and the result says so.
    let unchecked = verify(None, None)?;
    assert_eq!(unchecked.revocation(), [RevocationStatus::NotChecked]);
    // CRLs without a policy would be ignored silently: refused.
    let ignored = verify(None, Some(tsa.crl().build()?));
    assert!(ignored.is_err_and(|e| e.is_not_configured()));

    // A current CRL that does not list the signer.
    let good = verify(Some(RevocationPolicy::Required), Some(tsa.crl().build()?))?;
    assert!(matches!(good.revocation(), [RevocationStatus::Good { .. }]));
    // No CRL: an error when required, reported when optional.
    let missing = verify(Some(RevocationPolicy::Required), None);
    assert!(
        missing
            .is_err_and(|e| matches!(tsa_error(&e), Some(TsaError::RevocationUnavailable { .. })))
    );
    let optional = verify(Some(RevocationPolicy::IfAvailable), None)?;
    assert!(matches!(
        optional.revocation(),
        [RevocationStatus::Unavailable { .. }]
    ));

    // Revoked before genTime; after it for a key compromise; after it
    // without a reason: the token no longer counts.
    for (time, reason) in [
        (start - day, Some(RevocationReason::Superseded)),
        (start + day, Some(RevocationReason::KeyCompromise)),
        (start + day, None),
    ] {
        let crl = tsa.crl().revoke(&signer, time, reason).build()?;
        for policy in [RevocationPolicy::IfAvailable, RevocationPolicy::Required] {
            let revoked = verify(Some(policy), Some(crl.clone()));
            assert!(
                revoked.is_err_and(|e| matches!(
                    tsa_error(&e),
                    Some(TsaError::CertificateRevoked { .. })
                )),
                "{reason:?} {policy:?}"
            );
        }
    }
    // Retired after genTime: the older token stays valid, and it is said.
    let retired = tsa
        .crl()
        .revoke(&signer, start + day, Some(RevocationReason::Superseded))
        .build()?;
    let kept = verify(Some(RevocationPolicy::Required), Some(retired))?;
    assert!(matches!(
        kept.revocation(),
        [RevocationStatus::RevokedAfterValidationTime { .. }]
    ));

    // A CRL of another CA proves nothing.
    let other = MockTsa::builder().clock(clock).start()?;
    let foreign = verify(Some(RevocationPolicy::Required), Some(other.crl().build()?));
    assert!(
        foreign
            .is_err_and(|e| matches!(tsa_error(&e), Some(TsaError::RevocationUnavailable { .. })))
    );
    Ok(())
}

#[derive(Debug)]
struct FailingRandom;

impl legalis_net::http::RandomSource for FailingRandom {
    fn next_u64(&self) -> Option<u64> {
        None
    }
}

#[tokio::test]
async fn a_failed_random_source_sends_nothing() -> TestResult {
    let tsa = MockTsa::start()?;
    let client = tsa
        .client_builder()?
        .random_source(Arc::new(FailingRandom))
        .build()?;
    let err = client
        .timestamp(b"x")
        .await
        .err()
        .ok_or("sent without nonce")?;
    assert!(matches!(err, NetError::Crypto { .. }), "{err:?}");
    assert_eq!(tsa.requests(), 0);
    Ok(())
}

#[test]
fn configuration_errors_are_typed() -> TestResult {
    let err = TimeStampVerifier::builder()
        .build()
        .err()
        .ok_or("no anchors")?;
    assert!(err.is_not_configured());
    let err = TimeStampVerifier::builder()
        .trust_anchor_der(vec![0x30, 0x00])
        .build()
        .err()
        .ok_or("garbage anchor")?;
    assert!(matches!(
        tsa_error(&err),
        Some(TsaError::CertificateChain { .. })
    ));
    let err = TsaClient::builder("http://127.0.0.1:9/tsa")
        .build()
        .err()
        .ok_or("no verifier")?;
    assert!(err.is_not_configured());
    let verifier = TimeStampVerifier::builder()
        .trust_anchor_der(OPENSSL_CA.to_vec())
        .build()?;
    let err = TsaClient::builder("  ")
        .verifier(verifier.clone())
        .build()
        .err()
        .ok_or("no url")?;
    assert!(err.is_not_configured());
    assert!(
        TsaClient::builder("http://127.0.0.1:9/tsa")
            .verifier(verifier)
            .policy("x.y")
            .build()
            .is_err()
    );
    assert!(MessageImprint::from_digest(HashAlgorithm::Sha512, &[0; 32]).is_err());
    Ok(())
}

#[tokio::test]
async fn credentials_never_appear_in_errors() -> TestResult {
    const SECRET: &str = "tsa-api-key-5ecr3t";
    let server = MockHttpServer::start()?;
    server
        .on("POST", "/tsa")
        .respond(MockResponse::text(401, "unauthorized"));
    let verifier = TimeStampVerifier::builder()
        .trust_anchor_der(OPENSSL_CA.to_vec())
        .build()?;
    let url = server
        .url("/tsa")
        .replacen("http://", &format!("http://user:{SECRET}@"), 1);
    let client = TsaClient::builder(url)
        .verifier(verifier)
        .http_client(HttpClient::new(&server.client_options())?)
        .header("authorization", format!("Bearer {SECRET}"))
        .build()?;
    assert!(!format!("{client:?}").contains(SECRET));
    let err = client.timestamp(b"x").await.err().ok_or("401 accepted")?;
    assert!(!format!("{err:?} {err}").contains(SECRET), "{err:?}");
    let recorded = server.requests();
    assert_eq!(
        recorded[0].header("content-type"),
        Some("application/timestamp-query")
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = TimeStampResponse::from_der(&bytes);
        let _ = TimeStampToken::from_der(&bytes);
        let _ = TimeStampRequest::from_der(&bytes);
    }

    #[test]
    fn corrupted_fixtures_never_panic(index in any::<prop::sample::Index>(), bit in 0_u8..8) {
        let mut bytes = OPENSSL_RSA_SHA256.to_vec();
        let at = index.index(bytes.len());
        bytes[at] ^= 1 << bit;
        if let Ok(response) = TimeStampResponse::from_der(&bytes)
            && let Ok(token) = response.into_token()
            && let Ok(verifier) = openssl_verifier()
        {
            let _ = token.verify_data(&verifier, DATA);
        }
    }
}
