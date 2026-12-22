//! Client certificates (mutual TLS) from `TlsOptions`, against mock
//! servers that require them: success, a missing certificate, one from the
//! wrong CA, and an expired one; for HTTP, RFC 5425 syslog and the
//! Kubernetes client. In TLS 1.3 the client finishes its handshake before
//! the server has checked the certificate, so a refusal shows up on the
//! first request and in the server's recorded handshake failures.

use std::time::Duration;

use legalis_net::http::{HttpClient, Request, RetryPolicy};
use legalis_net::k8s::{KubeClient, KubeConfig, WorkloadKind};
use legalis_net::syslog::{Facility, Severity, SyslogClient, SyslogMessage};
use legalis_net::test_util::k8s::MockKubeApi;
use legalis_net::test_util::syslog::MockSyslogCollector;
use legalis_net::test_util::{MockHttpServer, MockResponse, TestPki};
use legalis_net::tls::ClientIdentity;
use legalis_net::{HttpClientOptions, NetError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(10);

fn mtls_server() -> Result<MockHttpServer, NetError> {
    let pki = TestPki::generate()?.require_client_certificates();
    let server = MockHttpServer::start_tls_with(pki, &[b"http/1.1"])?;
    server
        .on("GET", "/")
        .respond(MockResponse::text(200, "hello"));
    Ok(server)
}

fn client(options: HttpClientOptions) -> Result<HttpClient, NetError> {
    HttpClient::builder(options)
        .retry_policy(RetryPolicy::no_retries())
        .build()
}

async fn get(server: &MockHttpServer, options: HttpClientOptions) -> Result<String, NetError> {
    client(options)?
        .send(Request::get(&server.url("/"))?)
        .await?
        .text()
}

/// The request failed and the server recorded a handshake failure that
/// mentions `reason`.
async fn assert_refused(
    server: &MockHttpServer,
    options: HttpClientOptions,
    reason: &str,
) -> TestResult {
    let result = get(server, options).await;
    assert!(result.is_err(), "the request must fail: {result:?}");
    let failures = server.wait_for_failures(1, WAIT)?;
    assert!(
        failures[0].contains("TLS handshake") && failures[0].contains(reason),
        "expected {reason:?} in {failures:?}"
    );
    assert_eq!(server.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn valid_client_certificate_is_accepted() -> TestResult {
    let server = mtls_server()?;
    let pki = server.pki().ok_or("TLS")?;
    let alice = pki.client_certificate("alice")?;
    let options = server.client_options().client_identity(alice.identity()?);
    assert_eq!(get(&server, options).await?, "hello");
    let requests = server.requests();
    assert_eq!(requests[0].client_certificate(), Some(alice.cert_der()));
    Ok(())
}

#[tokio::test]
async fn pem_identity_is_accepted() -> TestResult {
    let server = mtls_server()?;
    let pki = server.pki().ok_or("TLS")?;
    let bob = pki.client_certificate("bob")?;
    let identity = ClientIdentity::from_pem(bob.cert_pem().as_bytes(), bob.key_pem().as_bytes())?;
    assert_eq!(identity.certificate_count(), 1);
    let options = server.client_options().client_identity(identity);
    assert_eq!(get(&server, options).await?, "hello");
    Ok(())
}

#[tokio::test]
async fn missing_client_certificate_is_refused() -> TestResult {
    let server = mtls_server()?;
    assert_refused(&server, server.client_options(), "no certificates").await
}

#[tokio::test]
async fn client_certificate_from_the_wrong_ca_is_refused() -> TestResult {
    let server = mtls_server()?;
    let stranger = TestPki::generate()?.client_certificate("mallory")?;
    let options = server
        .client_options()
        .client_identity(stranger.identity()?);
    assert_refused(&server, options, "UnknownIssuer").await
}

#[tokio::test]
async fn expired_client_certificate_is_refused() -> TestResult {
    let server = mtls_server()?;
    let pki = server.pki().ok_or("TLS")?;
    let expired = pki.expired_client_certificate("alice")?;
    let options = server.client_options().client_identity(expired.identity()?);
    assert_refused(&server, options, "expired").await
}

#[test]
fn identity_errors_are_typed_and_the_key_stays_private() -> TestResult {
    let pki = TestPki::generate()?;
    let alice = pki.client_certificate("alice")?;
    let bob = pki.client_certificate("bob")?;

    // A key that belongs to another certificate.
    let err = ClientIdentity::from_der(vec![alice.cert_der().to_vec()], bob.key_der())
        .err()
        .ok_or("mismatch must be refused")?;
    assert!(
        matches!(err, NetError::InvalidClientIdentity { .. }),
        "{err:?}"
    );
    let err = ClientIdentity::from_pem(alice.cert_pem().as_bytes(), bob.key_pem().as_bytes())
        .err()
        .ok_or("mismatch must be refused")?;
    assert!(
        matches!(err, NetError::InvalidClientIdentity { .. }),
        "{err:?}"
    );

    // No key, no certificate, garbage.
    let err = ClientIdentity::from_pem(alice.cert_pem().as_bytes(), b"")
        .err()
        .ok_or("no key")?;
    assert!(
        matches!(err, NetError::InvalidClientIdentity { .. }),
        "{err:?}"
    );
    let err = ClientIdentity::from_pem(b"", alice.key_pem().as_bytes())
        .err()
        .ok_or("no certificate")?;
    assert!(matches!(err, NetError::NoCertificatesInPem), "{err:?}");
    let err = ClientIdentity::from_der(Vec::new(), alice.key_der())
        .err()
        .ok_or("empty chain")?;
    assert!(
        matches!(err, NetError::InvalidClientIdentity { .. }),
        "{err:?}"
    );
    let err = ClientIdentity::from_der(vec![alice.cert_der().to_vec()], b"\x30\x03\x02\x01\x00")
        .err()
        .ok_or("garbage key")?;
    assert!(
        matches!(err, NetError::InvalidClientIdentity { .. }),
        "{err:?}"
    );

    // Debug output shows neither the key bytes nor the PEM.
    let identity = alice.identity()?;
    let debug = format!(
        "{identity:?} {:?}",
        pki.tls_options().client_identity(identity.clone())
    );
    assert!(!debug.contains("PRIVATE KEY"));
    assert!(!debug.contains(&hex::encode(alice.key_der())));
    assert!(debug.contains("ClientIdentity"));
    assert_eq!(identity, alice.identity()?);
    assert_ne!(identity, bob.identity()?);
    Ok(())
}

#[tokio::test]
async fn syslog_over_tls_presents_the_client_certificate() -> TestResult {
    let pki = TestPki::generate()?.require_client_certificates();
    let collector = MockSyslogCollector::builder()
        .tls()
        .pki(pki.clone())
        .start()?;
    let message = SyslogMessage::new(Facility::Local4, Severity::Notice).text("mutual");

    let with_cert = SyslogClient::tls(
        "localhost",
        collector.port(),
        pki.tls_options()
            .client_identity(pki.client_certificate("collector-client")?.identity()?),
    )
    .build()?;
    with_cert.send(&message).await?;
    assert_eq!(collector.wait_for(1, WAIT)?.len(), 1);

    let without = SyslogClient::tls("localhost", collector.port(), pki.tls_options()).build()?;
    // TLS 1.3: the write may succeed before the server's alert arrives;
    // the message must never be accepted.
    let _ = without.send(&message).await;
    let _ = without.send(&message).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(collector.messages().len(), 1, "{:?}", collector.errors());
    assert!(
        collector
            .errors()
            .iter()
            .any(|e| e.contains("no certificates")),
        "{:?}",
        collector.errors()
    );
    Ok(())
}

#[tokio::test]
async fn kubernetes_client_certificate_authentication() -> TestResult {
    let api = MockKubeApi::start_with_pki(TestPki::generate()?.require_client_certificates())?;
    api.accept_client_certificates();
    api.add_workload(WorkloadKind::Deployment, "prod", "web", 3);
    let pki = api.pki().ok_or("TLS")?;
    let identity = pki
        .client_certificate("system:serviceaccount:prod:scaler")?
        .identity()?;

    let config =
        KubeConfig::explicit_client_certificate(&api.url(), identity, api.ca_pem().as_bytes())?;
    assert!(!config.uses_bearer_token());
    let client = KubeClient::builder(config)
        .http_options(HttpClientOptions::new().no_proxy())
        .build()?;
    let scale = client
        .scale(WorkloadKind::Deployment, "prod", "web")
        .await?;
    assert_eq!(scale.spec_replicas(), 3);
    assert!(
        api.requests()
            .iter()
            .all(|r| r.header("authorization").is_none())
    );

    // Token configuration plus a certificate: both are sent.
    api.accept_token("kube-token");
    let identity = pki.client_certificate("admin")?.identity()?;
    let config = KubeConfig::explicit(&api.url(), "kube-token", api.ca_pem().as_bytes())?
        .with_client_identity(identity);
    let client = KubeClient::builder(config)
        .http_options(HttpClientOptions::new().no_proxy())
        .build()?;
    client
        .set_replicas(WorkloadKind::Deployment, "prod", "web", 4)
        .await?;
    assert!(
        api.requests().last().is_some_and(
            |r| r.header("authorization").is_some() && r.client_certificate().is_some()
        )
    );

    // Without a certificate the API server refuses the connection.
    let config = KubeConfig::explicit(&api.url(), "kube-token", api.ca_pem().as_bytes())?;
    let client = KubeClient::builder(config)
        .http_options(HttpClientOptions::new().no_proxy())
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
    assert!(
        client
            .scale(WorkloadKind::Deployment, "prod", "web")
            .await
            .is_err()
    );
    Ok(())
}
