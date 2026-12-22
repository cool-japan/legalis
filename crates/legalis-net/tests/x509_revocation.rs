//! Revocation is never implied: CRLs supplied by the caller or fetched from
//! distribution points, every policy, every status.

use std::time::{Duration, SystemTime};

use legalis_net::NetError;
use legalis_net::http::HttpClient;
use legalis_net::test_util::x509::{KeyKind, TestCa, serve_crls};
use legalis_net::x509::{
    AlgorithmPolicy, Crl, CrlFetcher, PathCheck, PathValidator, Purpose, RevocationPolicy,
    RevocationReason, RevocationSource, RevocationStatus, ValidationPolicy,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DAY: Duration = Duration::from_secs(86_400);

fn policy(revocation: RevocationPolicy) -> Result<ValidationPolicy, NetError> {
    ValidationPolicy::builder(Purpose::document_signing())
        .revocation(revocation)
        .build()
}

fn check_of(err: &NetError) -> Option<(PathCheck, usize)> {
    err.as_x509()
        .and_then(|e| e.path_error())
        .map(|p| (p.check(), p.index()))
}

struct Pki {
    root: TestCa,
    issuing: TestCa,
    leaf: legalis_net::test_util::x509::TestEndEntity,
}

fn pki() -> Result<Pki, NetError> {
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let issuing = root.issue_intermediate("CN=Issuing CA", KeyKind::Ed25519)?;
    let leaf =
        issuing.issue_end_entity("CN=Signer", KeyKind::MlDsa44, Purpose::document_signing())?;
    Ok(Pki {
        root,
        issuing,
        leaf,
    })
}

fn validator(pki: &Pki, crls: Vec<Crl>) -> Result<PathValidator, NetError> {
    PathValidator::builder()
        .trust_anchor(pki.root.certificate().clone())
        .intermediate(pki.issuing.certificate().clone())
        .crls(crls)
        .build()
}

#[test]
fn current_crls_establish_good_status() -> TestResult {
    let pki = pki()?;
    let crls = vec![pki.root.crl().build()?, pki.issuing.crl().build()?];
    let path = validator(&pki, crls)?.validate_offline(
        pki.leaf.certificate(),
        &[],
        SystemTime::now(),
        &policy(RevocationPolicy::Required)?,
    )?;
    assert_eq!(path.revocation().len(), 2);
    for status in path.revocation() {
        assert!(
            matches!(
                status,
                RevocationStatus::Good {
                    source: RevocationSource::ProvidedCrl,
                    ..
                }
            ),
            "{status:?}"
        );
    }
    Ok(())
}

#[test]
fn a_revoked_end_entity_fails_and_names_the_certificate() -> TestResult {
    let pki = pki()?;
    let revoked_at = SystemTime::now() - DAY;
    let crls = vec![
        pki.root.crl().build()?,
        pki.issuing
            .crl()
            .revoke(
                pki.leaf.certificate(),
                revoked_at,
                Some(RevocationReason::KeyCompromise),
            )
            .build()?,
    ];
    let crl = &crls[1];
    let entry = crl
        .find(pki.leaf.certificate().serial_number())
        .ok_or("entry missing")?;
    assert_eq!(entry.reason(), Some(RevocationReason::KeyCompromise));
    for policy_kind in [RevocationPolicy::Required, RevocationPolicy::IfAvailable] {
        let err = validator(&pki, crls.clone())?
            .validate_offline(
                pki.leaf.certificate(),
                &[],
                SystemTime::now(),
                &policy(policy_kind)?,
            )
            .err()
            .ok_or("a revoked certificate validated")?;
        assert_eq!(check_of(&err), Some((PathCheck::Revoked, 0)), "{err}");
    }
    // Without revocation checking nothing is implied (and nothing fails).
    let path = validator(&pki, crls)?.validate_offline(
        pki.leaf.certificate(),
        &[],
        SystemTime::now(),
        &policy(RevocationPolicy::None)?,
    )?;
    assert!(
        path.revocation()
            .iter()
            .all(|s| *s == RevocationStatus::NotChecked)
    );
    Ok(())
}

#[test]
fn a_revoked_intermediate_fails_at_index_one() -> TestResult {
    let pki = pki()?;
    let crls = vec![
        pki.root
            .crl()
            .revoke(pki.issuing.certificate(), SystemTime::now() - DAY, None)
            .build()?,
        pki.issuing.crl().build()?,
    ];
    let err = validator(&pki, crls)?
        .validate_offline(
            pki.leaf.certificate(),
            &[],
            SystemTime::now(),
            &policy(RevocationPolicy::Required)?,
        )
        .err()
        .ok_or("a revoked CA validated")?;
    assert_eq!(check_of(&err), Some((PathCheck::Revoked, 1)), "{err}");
    Ok(())
}

#[test]
fn revocation_after_the_validation_time_depends_on_the_reason() -> TestResult {
    let pki = pki()?;
    let revoked_at = SystemTime::now() - Duration::from_secs(3600);
    let validation_time = SystemTime::now() - 2 * Duration::from_secs(3600);
    let make = |reason| -> Result<Vec<Crl>, NetError> {
        Ok(vec![
            pki.root.crl().build()?,
            pki.issuing
                .crl()
                .revoke(pki.leaf.certificate(), revoked_at, Some(reason))
                .build()?,
        ])
    };
    // Superseded later: the earlier signature stands, the caller sees it.
    let path = validator(&pki, make(RevocationReason::Superseded)?)?.validate_offline(
        pki.leaf.certificate(),
        &[],
        validation_time,
        &policy(RevocationPolicy::Required)?,
    )?;
    assert!(matches!(
        path.revocation()[0],
        RevocationStatus::RevokedAfterValidationTime {
            reason: RevocationReason::Superseded,
            ..
        }
    ));
    // Key compromise casts doubt on every use of the key.
    let err = validator(&pki, make(RevocationReason::KeyCompromise)?)?
        .validate_offline(
            pki.leaf.certificate(),
            &[],
            validation_time,
            &policy(RevocationPolicy::Required)?,
        )
        .err()
        .ok_or("a compromised key validated")?;
    assert_eq!(check_of(&err), Some((PathCheck::Revoked, 0)));
    Ok(())
}

#[test]
fn missing_or_unusable_crls_are_reported_per_policy() -> TestResult {
    let pki = pki()?;
    let root_crl = pki.root.crl().build()?;
    let expired = pki
        .issuing
        .crl()
        .this_update(SystemTime::now() - 10 * DAY)
        .next_update(Some(SystemTime::now() - 5 * DAY))
        .build()?;
    let wrong_signer = pki.root.crl().build()?;
    for crls in [
        vec![root_crl.clone()],
        vec![root_crl.clone(), expired],
        vec![root_crl.clone(), wrong_signer],
    ] {
        let err = validator(&pki, crls.clone())?
            .validate_offline(
                pki.leaf.certificate(),
                &[],
                SystemTime::now(),
                &policy(RevocationPolicy::Required)?,
            )
            .err()
            .ok_or("validated without a usable CRL")?;
        assert_eq!(
            check_of(&err),
            Some((PathCheck::RevocationUnavailable, 0)),
            "{err}"
        );
        let path = validator(&pki, crls)?.validate_offline(
            pki.leaf.certificate(),
            &[],
            SystemTime::now(),
            &policy(RevocationPolicy::IfAvailable)?,
        )?;
        assert!(
            matches!(path.revocation()[0], RevocationStatus::Unavailable { .. }),
            "{:?}",
            path.revocation()
        );
        assert!(matches!(
            path.revocation()[1],
            RevocationStatus::Good { .. }
        ));
    }
    Ok(())
}

#[test]
fn crls_round_trip_through_der_and_pem() -> TestResult {
    let pki = pki()?;
    let crl = pki
        .issuing
        .crl()
        .number(42)
        .revoke(
            pki.leaf.certificate(),
            SystemTime::now() - DAY,
            Some(RevocationReason::CessationOfOperation),
        )
        .build()?;
    assert_eq!(crl.version(), 2);
    assert_eq!(crl.issuer(), pki.issuing.certificate().subject());
    assert_eq!(crl.crl_number(), Some(&[42_u8][..]));
    assert_eq!(crl.revoked_certificates().len(), 1);
    crl.verify_issued_by(pki.issuing.certificate(), &AlgorithmPolicy::default())?;
    assert!(
        crl.verify_issued_by(pki.root.certificate(), &AlgorithmPolicy::default())
            .is_err()
    );
    let again = Crl::all_from_pem(crl.to_pem().as_bytes())?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].as_der(), crl.as_der());
    assert_eq!(Crl::from_der_or_pem(crl.as_der())?.as_der(), crl.as_der());
    Ok(())
}

#[tokio::test]
async fn crls_are_fetched_from_distribution_points_and_recorded() -> TestResult {
    let root = TestCa::new(KeyKind::EcdsaP256)?;
    // Reserve the server first so the certificates can name its URLs.
    let placeholder = root.crl().build()?;
    let server = serve_crls(&[("/root.crl", &placeholder)])?;
    let issuing = root
        .clone()
        .with_crl_url(server.url("/root.crl"))
        .issue_intermediate("CN=Issuing CA", KeyKind::EcdsaP256)?
        .with_crl_url(server.url("/issuing.crl"));
    let leaf =
        issuing.issue_end_entity("CN=Signer", KeyKind::EcdsaP256, Purpose::document_signing())?;
    let issuing_crl = issuing.crl().build()?;
    server.on("GET", "/issuing.crl").respond(
        legalis_net::test_util::MockResponse::new(200)
            .header("content-type", "application/pkix-crl")
            .body(issuing_crl.as_der().to_vec()),
    );
    let client = HttpClient::new(&server.client_options())?;
    let validator = PathValidator::builder()
        .trust_anchor(root.certificate().clone())
        .intermediate(issuing.certificate().clone())
        .crl_fetcher(CrlFetcher::new(&client)?)
        .build()?;
    let path = validator
        .validate(
            leaf.certificate(),
            &[],
            SystemTime::now(),
            &policy(RevocationPolicy::Required)?,
        )
        .await?;
    assert_eq!(path.crl_fetches().len(), 2, "{:?}", path.crl_fetches());
    assert!(path.crl_fetches().iter().all(|f| f.error().is_none()));
    assert!(matches!(
        &path.revocation()[0],
        RevocationStatus::Good {
            source: RevocationSource::FetchedCrl { url },
            ..
        } if url.ends_with("/issuing.crl")
    ));

    // A distribution point that answers 404 is recorded and, under
    // Required, fails the path.
    let broken = root
        .clone()
        .with_crl_url(server.url("/root.crl"))
        .issue_intermediate("CN=Broken CA", KeyKind::EcdsaP256)?
        .with_crl_url(server.url("/missing.crl"));
    let leaf =
        broken.issue_end_entity("CN=Signer", KeyKind::EcdsaP256, Purpose::document_signing())?;
    let err = validator
        .validate(
            leaf.certificate(),
            &[broken.certificate().clone()],
            SystemTime::now(),
            &policy(RevocationPolicy::Required)?,
        )
        .await
        .err()
        .ok_or("validated with an unreachable CRL")?;
    assert_eq!(
        check_of(&err),
        Some((PathCheck::RevocationUnavailable, 0)),
        "{err}"
    );
    let path = validator
        .validate(
            leaf.certificate(),
            &[broken.certificate().clone()],
            SystemTime::now(),
            &policy(RevocationPolicy::IfAvailable)?,
        )
        .await?;
    assert!(
        path.crl_fetches()
            .iter()
            .any(|f| f.url().ends_with("/missing.crl") && f.error().is_some()),
        "{:?}",
        path.crl_fetches()
    );
    // Redirects are not followed: a distribution point answering 302 to
    // the real CRL yields no status, and the attempt is recorded.
    server.on("GET", "/moved.crl").respond(
        legalis_net::test_util::MockResponse::new(302)
            .header("location", &server.url("/issuing.crl")),
    );
    let moved = root
        .clone()
        .with_crl_url(server.url("/root.crl"))
        .issue_intermediate("CN=Moved CA", KeyKind::EcdsaP256)?
        .with_crl_url(server.url("/moved.crl"));
    let moved_leaf =
        moved.issue_end_entity("CN=Signer", KeyKind::EcdsaP256, Purpose::document_signing())?;
    let path = validator
        .validate(
            moved_leaf.certificate(),
            &[moved.certificate().clone()],
            SystemTime::now(),
            &policy(RevocationPolicy::IfAvailable)?,
        )
        .await?;
    assert!(
        path.crl_fetches()
            .iter()
            .any(|f| f.url().ends_with("/moved.crl") && f.error().is_some()),
        "{:?}",
        path.crl_fetches()
    );
    assert!(matches!(
        path.revocation()[0],
        RevocationStatus::Unavailable { .. }
    ));

    // Responses are bounded: a CRL larger than the fetcher's limit is
    // refused and recorded.
    let tiny = PathValidator::builder()
        .trust_anchor(root.certificate().clone())
        .intermediate(issuing.certificate().clone())
        .crl_fetcher(CrlFetcher::new(&client)?.max_bytes(64))
        .build()?;
    let fresh =
        issuing.issue_end_entity("CN=Fresh", KeyKind::EcdsaP256, Purpose::document_signing())?;
    let err = tiny
        .validate(
            fresh.certificate(),
            &[],
            SystemTime::now(),
            &policy(RevocationPolicy::Required)?,
        )
        .await
        .err()
        .ok_or("a CRL above the size limit was used")?;
    assert_eq!(
        check_of(&err),
        Some((PathCheck::RevocationUnavailable, 0)),
        "{err}"
    );

    // The offline variant never fetches.
    let err = validator
        .validate_offline(
            leaf.certificate(),
            &[broken.certificate().clone()],
            SystemTime::now(),
            &policy(RevocationPolicy::Required)?,
        )
        .err()
        .ok_or("validated offline without CRLs")?;
    assert_eq!(
        check_of(&err),
        Some((PathCheck::RevocationUnavailable, 0)),
        "{err}"
    );
    Ok(())
}

#[test]
fn ocsp_is_a_typed_unsupported_error() -> TestResult {
    let client = HttpClient::new(&legalis_net::http::HttpClientOptions::new().no_proxy())?;
    let err = CrlFetcher::new(&client)?
        .ocsp()
        .err()
        .ok_or("OCSP claimed to be supported")?;
    assert!(
        matches!(
            err.as_x509(),
            Some(legalis_net::x509::X509Error::Unsupported { .. })
        ),
        "{err}"
    );
    Ok(())
}

const HOUR: Duration = Duration::from_secs(3600);

/// A one-level PKI whose CA names a distribution point on a mock server
/// that serves `fresh`, a current CRL listing the signer for key
/// compromise two hours ago, and `stale`, an older CRL of the same CA that
/// was current twelve hours ago and does not list the signer.
struct CompromisedSigner {
    root: TestCa,
    leaf: legalis_net::test_util::x509::TestEndEntity,
    stale: Crl,
    _server: legalis_net::test_util::MockHttpServer,
    client: HttpClient,
}

fn compromised_signer() -> Result<CompromisedSigner, NetError> {
    let now = SystemTime::now();
    let root0 = TestCa::new(KeyKind::EcdsaP256)?;
    let placeholder = root0.crl().build()?;
    let server = serve_crls(&[("/placeholder.crl", &placeholder)])?;
    let root = root0.with_crl_url(server.url("/fresh.crl"));
    let leaf =
        root.issue_end_entity("CN=Signer", KeyKind::EcdsaP256, Purpose::document_signing())?;
    let stale = root
        .crl()
        .this_update(now - 13 * HOUR)
        .next_update(Some(now - 11 * HOUR))
        .number(1)
        .build()?;
    let fresh = root
        .crl()
        .this_update(now - HOUR)
        .next_update(Some(now + 24 * HOUR))
        .number(2)
        .revoke(
            leaf.certificate(),
            now - 2 * HOUR,
            Some(RevocationReason::KeyCompromise),
        )
        .build()?;
    server.on("GET", "/fresh.crl").respond(
        legalis_net::test_util::MockResponse::new(200)
            .header("content-type", "application/pkix-crl")
            .body(fresh.as_der().to_vec()),
    );
    let client = HttpClient::new(&server.client_options())?;
    Ok(CompromisedSigner {
        root,
        leaf,
        stale,
        _server: server,
        client,
    })
}

/// A stale CRL carried inside a CMS message, current only at a past
/// validation time, must not stop the fetch of the distribution point's
/// current CRL nor turn its key-compromise listing into Good.
#[tokio::test]
async fn a_stale_crl_in_the_message_does_not_hide_a_fetched_revocation() -> TestResult {
    use legalis_net::test_util::ManualClock;
    use legalis_net::x509::cms::{
        CmsSigner, CmsVerifier, SignedData, SignedDataBuilder, ValidationTime,
    };
    use std::sync::Arc;

    let pki = compromised_signer()?;
    let now = SystemTime::now();
    let required = policy(RevocationPolicy::Required)?;
    let validator = || -> Result<PathValidator, NetError> {
        PathValidator::builder()
            .trust_anchor(pki.root.certificate().clone())
            .crl_fetcher(CrlFetcher::new(&pki.client)?)
            .build()
    };
    let signer = || -> Result<CmsSigner, NetError> {
        Ok(CmsSigner::new(
            Arc::new(pki.leaf.signer()?),
            pki.leaf.certificate().clone(),
        ))
    };
    // The signer claims to have signed twelve hours ago.
    let backdated = SignedData::from_der(
        SignedDataBuilder::new(b"pay 1000000".to_vec())
            .signer(signer()?)
            .clock(Arc::new(ManualClock::starting_at(now - 12 * HOUR)))
            .crl(pki.stale.clone())
            .build()
            .await?
            .as_der(),
    )?;
    let honest = SignedData::from_der(
        SignedDataBuilder::new(b"pay 1000000".to_vec())
            .signer(signer()?)
            .crl(pki.stale.clone())
            .build()
            .await?
            .as_der(),
    )?;
    for (label, message, time) in [
        ("signing time", &backdated, ValidationTime::SigningTime),
        ("caller time", &honest, ValidationTime::At(now - 12 * HOUR)),
    ] {
        let verifier = CmsVerifier::new(validator()?, required.clone()).validation_time(time);
        let err = match verifier.verify(message, None).await {
            Ok(verified) => {
                return Err(format!(
                    "{label}: accepted with {:?}, fetches {:?}",
                    verified.signers()[0].path().revocation(),
                    verified.signers()[0].path().crl_fetches()
                )
                .into());
            }
            Err(err) => err,
        };
        let path_error = err
            .as_x509()
            .and_then(|e| e.path_error())
            .ok_or_else(|| format!("{label}: not a path error: {err}"))?;
        assert_eq!(path_error.check(), PathCheck::Revoked, "{label}: {err}");
        assert!(
            path_error.detail().contains("KeyCompromise"),
            "{label}: {err}"
        );
    }
    // Under IfAvailable the stale message CRL establishes nothing either.
    let offline = CmsVerifier::new(
        PathValidator::builder()
            .trust_anchor(pki.root.certificate().clone())
            .build()?,
        policy(RevocationPolicy::IfAvailable)?,
    )
    .validation_time(ValidationTime::At(now - 12 * HOUR));
    let verified = offline.verify_offline(&honest, None)?;
    assert!(
        matches!(
            verified.signers()[0].path().revocation()[0],
            RevocationStatus::Unavailable { .. }
        ),
        "{:?}",
        verified.signers()[0].path().revocation()
    );
    Ok(())
}

/// A current CRL carried in the message is reported as such.
#[tokio::test]
async fn a_current_crl_in_the_message_is_reported_as_a_message_crl() -> TestResult {
    use legalis_net::x509::cms::{CmsSigner, CmsVerifier, SignedDataBuilder};
    use std::sync::Arc;

    let root = TestCa::new(KeyKind::EcdsaP256)?;
    let leaf =
        root.issue_end_entity("CN=Signer", KeyKind::EcdsaP256, Purpose::document_signing())?;
    let message = SignedDataBuilder::new(b"content".to_vec())
        .signer(CmsSigner::new(
            Arc::new(leaf.signer()?),
            leaf.certificate().clone(),
        ))
        .crl(root.crl().build()?)
        .build()
        .await?;
    let verified = CmsVerifier::new(
        PathValidator::builder()
            .trust_anchor(root.certificate().clone())
            .build()?,
        policy(RevocationPolicy::Required)?,
    )
    .verify_offline(&message, None)?;
    assert!(
        matches!(
            verified.signers()[0].path().revocation()[0],
            RevocationStatus::Good {
                source: RevocationSource::MessageCrl,
                ..
            }
        ),
        "{:?}",
        verified.signers()[0].path().revocation()
    );
    Ok(())
}

/// Revocation is permanent: an authentic CRL that lists the certificate
/// proves the revocation even after its own nextUpdate, and even without
/// a nextUpdate.
#[test]
fn an_expired_crl_that_lists_the_certificate_still_revokes() -> TestResult {
    let pki = pki()?;
    let now = SystemTime::now();
    for next_update in [Some(now - 5 * DAY), None] {
        let crls = vec![
            pki.root.crl().build()?,
            pki.issuing
                .crl()
                .this_update(now - 10 * DAY)
                .next_update(next_update)
                .revoke(
                    pki.leaf.certificate(),
                    now - 20 * DAY,
                    Some(RevocationReason::KeyCompromise),
                )
                .build()?,
        ];
        for policy_kind in [RevocationPolicy::IfAvailable, RevocationPolicy::Required] {
            let err = validator(&pki, crls.clone())?
                .validate_offline(pki.leaf.certificate(), &[], now, &policy(policy_kind)?)
                .err()
                .ok_or("a listed certificate validated")?;
            assert_eq!(
                check_of(&err),
                Some((PathCheck::Revoked, 0)),
                "{next_update:?} {policy_kind:?}: {err}"
            );
        }
    }
    Ok(())
}

/// A later-revocation listing in one CRL does not hide a key-compromise
/// listing in another.
#[test]
fn a_benign_listing_does_not_shadow_a_compromise_listing() -> TestResult {
    let pki = pki()?;
    let now = SystemTime::now();
    let validation_time = now - 3 * HOUR;
    let benign = pki
        .issuing
        .crl()
        .this_update(now - 2 * HOUR)
        .number(1)
        .revoke(
            pki.leaf.certificate(),
            now - 2 * HOUR,
            Some(RevocationReason::Superseded),
        )
        .build()?;
    let compromise = pki
        .issuing
        .crl()
        .this_update(now - HOUR)
        .number(2)
        .revoke(
            pki.leaf.certificate(),
            now - 2 * HOUR,
            Some(RevocationReason::KeyCompromise),
        )
        .build()?;
    for crls in [
        vec![pki.root.crl().build()?, benign.clone(), compromise.clone()],
        vec![pki.root.crl().build()?, compromise, benign],
    ] {
        let err = validator(&pki, crls)?
            .validate_offline(
                pki.leaf.certificate(),
                &[],
                validation_time,
                &policy(RevocationPolicy::Required)?,
            )
            .err()
            .ok_or("a compromised key validated")?;
        assert_eq!(check_of(&err), Some((PathCheck::Revoked, 0)), "{err}");
    }
    Ok(())
}

/// A CRL dated slightly in the future (the CA's clock ahead) cannot prove
/// a certificate good, but its listing still revokes.
#[test]
fn a_future_dated_crl_revokes_but_never_proves_good() -> TestResult {
    let pki = pki()?;
    let now = SystemTime::now();
    let listing = pki
        .issuing
        .crl()
        .this_update(now + HOUR)
        .next_update(Some(now + DAY))
        .revoke(
            pki.leaf.certificate(),
            now - DAY,
            Some(RevocationReason::KeyCompromise),
        )
        .build()?;
    let err = validator(&pki, vec![pki.root.crl().build()?, listing])?
        .validate_offline(
            pki.leaf.certificate(),
            &[],
            now,
            &policy(RevocationPolicy::IfAvailable)?,
        )
        .err()
        .ok_or("a listed certificate validated")?;
    assert_eq!(check_of(&err), Some((PathCheck::Revoked, 0)), "{err}");
    let empty = pki
        .issuing
        .crl()
        .this_update(now + HOUR)
        .next_update(Some(now + DAY))
        .build()?;
    let path = validator(&pki, vec![pki.root.crl().build()?, empty])?.validate_offline(
        pki.leaf.certificate(),
        &[],
        now,
        &policy(RevocationPolicy::IfAvailable)?,
    )?;
    assert!(
        matches!(path.revocation()[0], RevocationStatus::Unavailable { .. }),
        "{:?}",
        path.revocation()
    );
    Ok(())
}
