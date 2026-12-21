//! Real in-process TLS handshakes against the `test_util` HTTPS mock
//! server, which presents a certificate issued by a CA generated at run
//! time (`TestPki`). The server certificate is valid for `127.0.0.1` and
//! `localhost` only.

mod common;

use std::io::Write;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use legalis_net::test_util::{MockHttpServer, MockResponse, TestPki};
use legalis_net::{HttpClientOptions, NetError, TlsOptions, is_certificate_error};

const WAIT: Duration = Duration::from_secs(5);

fn tls_server(body: &str) -> MockHttpServer {
    let server = MockHttpServer::start_tls().expect("TLS mock server must start");
    server.on("*", "/").respond(MockResponse::text(200, body));
    server
        .on("GET", "/greeting")
        .respond(MockResponse::text(200, body));
    server
}

/// Options trusting the server's CA (and the public roots), proxies off.
fn ca_trusting_options(server: &MockHttpServer) -> HttpClientOptions {
    let pki = server.pki().expect("TLS server has a PKI");
    HttpClientOptions::new()
        .add_root_certificates_pem(pki.ca_pem().as_bytes())
        .expect("CA PEM must parse")
        .no_proxy()
}

/// The server saw a failed handshake and no request.
fn assert_handshake_refused(server: &MockHttpServer) {
    let failures = server
        .wait_for_failures(1, WAIT)
        .expect("a failed handshake");
    assert!(failures[0].contains("TLS handshake"), "{failures:?}");
    assert_eq!(server.request_count(), 0, "no request may be served");
}

fn expect_certificate_error(result: Result<reqwest::Response, reqwest::Error>, what: &str) {
    match result {
        Ok(response) => panic!("{what}: request succeeded with {}", response.status()),
        Err(err) => assert!(
            is_certificate_error(&err),
            "{what}: expected a certificate verification error, got: {err:?}"
        ),
    }
}

#[tokio::test]
async fn client_trusting_private_ca_completes_handshake_and_reads_body() {
    let server = tls_server("hello over tls");
    let client = common::client(ca_trusting_options(&server));

    let url = server.url("/greeting");
    let response = client.get(&url).send().await.expect("GET must succeed");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.version(), reqwest::Version::HTTP_11);
    let body = response.text().await.expect("body must be readable");
    assert_eq!(body, "hello over tls");

    let requests = server.requests();
    assert_eq!(requests[0].method(), "GET");
    assert_eq!(requests[0].path(), "/greeting");
    assert!(requests[0].is_tls());
}

#[tokio::test]
async fn client_trusting_private_ca_via_der_completes_handshake() {
    let server = tls_server("der ok");
    let der = server.pki().expect("pki").ca_der().to_vec();
    let client = common::client(
        HttpClientOptions::new()
            .without_public_roots()
            .add_root_certificate_der(der),
    );
    let body = client
        .get(server.url("/"))
        .send()
        .await
        .expect("GET must succeed")
        .text()
        .await
        .expect("body must be readable");
    assert_eq!(body, "der ok");
}

#[tokio::test]
async fn default_client_rejects_certificate_from_unknown_ca() {
    let server = tls_server("must not be served");
    let client = common::client(HttpClientOptions::new());
    expect_certificate_error(client.get(server.url("/")).send().await, "unknown CA");
    assert_handshake_refused(&server);
}

#[tokio::test]
async fn certificate_from_another_test_ca_is_rejected() {
    let server = tls_server("must not be served");
    let other = TestPki::generate().expect("pki");
    let client = common::client(other.http_client_options());
    expect_certificate_error(client.get(server.url("/")).send().await, "other CA");
    assert_handshake_refused(&server);
}

/// The CA is trusted but the certificate does not name the host: hostname
/// verification must reject it.
#[tokio::test]
async fn certificate_for_another_name_is_rejected() {
    let server = tls_server("must not be served");
    let client = ca_trusting_options(&server)
        .client_builder()
        .expect("builder must build")
        .resolve("wrong.test", server.addr())
        .build()
        .expect("client must build");

    let url = format!("https://wrong.test:{}/", server.addr().port());
    expect_certificate_error(client.get(&url).send().await, "wrong host name");
    assert_handshake_refused(&server);
}

/// reqwest's `danger_accept_invalid_certs` does not apply to the
/// preconfigured rustls configuration: an untrusted issuer is still
/// rejected.
#[tokio::test]
async fn danger_accept_invalid_certs_on_the_builder_is_ignored() {
    let server = tls_server("must not be served");
    let client = HttpClientOptions::new()
        .no_proxy()
        .client_builder()
        .expect("builder must build")
        .danger_accept_invalid_certs(true)
        .build()
        .expect("client must build");
    expect_certificate_error(
        client.get(server.url("/")).send().await,
        "danger_accept_invalid_certs",
    );
    assert_handshake_refused(&server);
}

/// reqwest's `danger_accept_invalid_hostnames` does not apply to the
/// preconfigured rustls configuration: a wrong name is still rejected.
#[tokio::test]
async fn danger_accept_invalid_hostnames_on_the_builder_is_ignored() {
    let server = tls_server("must not be served");
    let client = ca_trusting_options(&server)
        .client_builder()
        .expect("builder must build")
        .danger_accept_invalid_hostnames(true)
        .resolve("wrong.test", server.addr())
        .build()
        .expect("client must build");

    let url = format!("https://wrong.test:{}/", server.addr().port());
    expect_certificate_error(
        client.get(&url).send().await,
        "danger_accept_invalid_hostnames",
    );
    assert_handshake_refused(&server);
}

/// The connect timeout covers the TLS handshake: a server that accepts the
/// TCP connection but never answers the ClientHello must make the request
/// fail quickly even without a total timeout.
#[tokio::test]
async fn connect_timeout_covers_a_stalled_tls_handshake() {
    let server = common::spawn_silent_server();
    let client = common::client(
        HttpClientOptions::new()
            .no_timeout()
            .connect_timeout(Duration::from_millis(300)),
    );

    let url = format!("https://127.0.0.1:{}/", server.addr.port());
    let started = Instant::now();
    let err = client
        .get(&url)
        .send()
        .await
        .expect_err("a stalled handshake must time out");
    let elapsed = started.elapsed();
    server.finish();
    assert!(err.is_timeout(), "expected a timeout, got: {err:?}");
    assert!(err.is_connect(), "expected a connect-phase error: {err:?}");
    assert!(
        elapsed < Duration::from_secs(5),
        "connect timeout took too long: {elapsed:?}"
    );
}

/// The protocol-neutral TLS layer: a raw rustls client (no HTTP) built from
/// `TlsOptions` with no ALPN completes a handshake and exchanges data.
#[test]
fn tls_options_without_alpn_drive_a_non_http_handshake() {
    let server = MockHttpServer::start_tls().expect("server");
    server
        .on("PING", "/")
        .respond(MockResponse::text(200, "raw tls ok"));
    let config = server
        .tls_options()
        .expect("TLS server")
        .client_config(&[])
        .expect("config must build");
    assert!(config.alpn_protocols.is_empty());

    let name = rustls::pki_types::ServerName::try_from("localhost").expect("valid name");
    let conn = rustls::ClientConnection::new(Arc::new(config), name).expect("client connection");
    assert_eq!(conn.alpn_protocol(), None);
    let tcp = TcpStream::connect(server.addr()).expect("connect");
    tcp.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    tls.write_all(b"PING / HTTP/1.1\r\n\r\n")
        .expect("handshake and write must succeed");
    let mut reply = String::new();
    // The server closes with close_notify after answering.
    std::io::Read::read_to_string(&mut tls, &mut reply).expect("read reply");
    assert!(reply.ends_with("raw tls ok"), "{reply}");
    assert_eq!(tls.conn.alpn_protocol(), None);
}

/// ALPN passed to `TlsOptions::client_config` is offered and negotiated.
#[test]
fn tls_options_offer_the_given_alpn() {
    let pki = TestPki::generate().expect("pki");
    let server = MockHttpServer::start_tls_with(pki.clone(), &[b"legalis-test/1"]).expect("server");
    server
        .on("GET", "/")
        .respond(MockResponse::text(200, "alpn ok"));
    let config = TlsOptions::new()
        .add_root_certificates_pem(pki.ca_pem().as_bytes())
        .expect("CA PEM must parse")
        .client_config(&[b"legalis-test/1"])
        .expect("config must build");
    assert_eq!(config.alpn_protocols, vec![b"legalis-test/1".to_vec()]);

    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").expect("valid name");
    let conn = rustls::ClientConnection::new(Arc::new(config), name).expect("client connection");
    let tcp = TcpStream::connect(server.addr()).expect("connect");
    tcp.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    tls.write_all(b"GET / HTTP/1.1\r\n\r\n")
        .expect("handshake and write must succeed");
    assert_eq!(tls.conn.alpn_protocol(), Some(&b"legalis-test/1"[..]));
    let mut reply = String::new();
    std::io::Read::read_to_string(&mut tls, &mut reply).expect("read reply");
    assert!(reply.ends_with("alpn ok"), "{reply}");
}

#[test]
fn garbage_pem_is_a_typed_error() {
    let result = HttpClientOptions::new().add_root_certificates_pem(b"not a certificate");
    assert!(matches!(result, Err(NetError::NoCertificatesInPem)));
    let result = TlsOptions::new().add_root_certificates_pem(b"not a certificate");
    assert!(matches!(result, Err(NetError::NoCertificatesInPem)));
}

#[test]
fn invalid_der_root_is_a_typed_error() {
    let result = HttpClientOptions::new()
        .add_root_certificate_der(vec![0x30, 0x03, 0x01, 0x02, 0x03])
        .build();
    assert!(matches!(result, Err(NetError::InvalidRootCertificate(_))));
}

#[test]
fn no_trust_anchors_is_a_typed_error() {
    let result = HttpClientOptions::new().without_public_roots().build();
    assert!(matches!(result, Err(NetError::NoTrustAnchors)));
    let result = TlsOptions::new().without_public_roots().client_config(&[]);
    assert!(matches!(result, Err(NetError::NoTrustAnchors)));
}

#[test]
fn alpn_matches_enabled_features() {
    let config = HttpClientOptions::new()
        .rustls_config()
        .expect("config must build");
    let mut expected: Vec<Vec<u8>> = Vec::new();
    if cfg!(feature = "http2") {
        expected.push(b"h2".to_vec());
    }
    expected.push(b"http/1.1".to_vec());
    assert_eq!(config.alpn_protocols, expected);
    assert_eq!(legalis_net::http::alpn_protocols(), expected);
}

#[test]
fn this_suite_passes_with_hostile_proxy_environment() {
    common::rerun_self_with_hostile_proxy_env("this_suite_passes_with_hostile_proxy_environment");
}
