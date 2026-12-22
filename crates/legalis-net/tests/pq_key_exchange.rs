//! Post-quantum hybrid key exchange (X25519MLKEM768) in real in-process
//! TLS handshakes: negotiation, fallback to X25519 against classical-only
//! peers, the require-post-quantum mode, and malformed key shares on the
//! wire.

use std::sync::Arc;
use std::time::Duration;

use legalis_net::http::HttpClient;
use legalis_net::rustls::crypto::{
    ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup,
};
use legalis_net::rustls::pki_types::pem::PemObject;
use legalis_net::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use legalis_net::rustls::{self, NamedGroup, PeerIncompatible, PeerMisbehaved, ProtocolVersion};
use legalis_net::syslog::{Facility, Severity, SyslogClient, SyslogMessage};
use legalis_net::test_util::syslog::MockSyslogCollector;
use legalis_net::test_util::{MockHttpServer, MockResponse, TestPki};
use legalis_net::tls::{KeyExchangePolicy, X25519MLKEM768};
use legalis_net::{NetError, TlsOptions, TransportKind, rustls_error_in_chain};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(10);

fn https_server(pki: TestPki) -> Result<MockHttpServer, NetError> {
    let server = MockHttpServer::start_tls_with(pki, &[b"http/1.1"])?;
    server.on("GET", "/").respond(MockResponse::text(200, "ok"));
    Ok(server)
}

/// One TLS connection with a plain rustls client built from `options`:
/// the negotiated group, or the handshake / read error.
async fn connect(
    options: &TlsOptions,
    addr: std::net::SocketAddr,
) -> Result<NamedGroup, std::io::Error> {
    let config = options
        .client_config(&[b"http/1.1"])
        .map_err(std::io::Error::other)?;
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let exchange = async {
        let tcp = tokio::net::TcpStream::connect(addr).await?;
        let name = ServerName::try_from("localhost").map_err(std::io::Error::other)?;
        let mut tls = connector.connect(name, tcp).await?;
        let group = tls
            .get_ref()
            .1
            .negotiated_key_exchange_group()
            .map(|g| g.name())
            .ok_or_else(|| std::io::Error::other("no group negotiated"))?;
        tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = Vec::new();
        tls.read_to_end(&mut response).await?;
        if !response.starts_with(b"HTTP/1.1 200") {
            return Err(std::io::Error::other("unexpected response"));
        }
        Ok(group)
    };
    tokio::time::timeout(WAIT, exchange)
        .await
        .map_err(|_| std::io::Error::other("deadline passed"))?
}

fn rustls_error(err: &std::io::Error) -> Option<&rustls::Error> {
    rustls_error_in_chain(err)
}

#[tokio::test]
async fn default_client_and_server_negotiate_x25519mlkem768() -> TestResult {
    let server = https_server(TestPki::generate()?)?;
    let pki = server.pki().ok_or("TLS server")?.clone();

    // Plain rustls client from TlsOptions: the client side's view.
    let group = connect(&pki.tls_options(), server.addr()).await?;
    assert_eq!(group, NamedGroup::X25519MLKEM768);

    // The resilient HTTP client: the server side's view.
    let client = HttpClient::new(&server.client_options())?;
    let body = client
        .send(legalis_net::http::Request::get(&server.url("/"))?)
        .await?;
    assert_eq!(body.text()?, "ok");
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|r| r.key_exchange_group() == Some(NamedGroup::X25519MLKEM768))
    );
    Ok(())
}

#[tokio::test]
async fn required_post_quantum_negotiates_the_hybrid_group() -> TestResult {
    let pki = TestPki::generate()?.with_key_exchange(KeyExchangePolicy::RequirePostQuantum);
    let server = https_server(pki.clone())?;
    let group = connect(&pki.tls_options().require_post_quantum(), server.addr()).await?;
    assert_eq!(group, NamedGroup::X25519MLKEM768);
    let reqwest = server.client_options().require_post_quantum().build()?;
    let status = reqwest.get(server.url("/")).send().await?.status();
    assert_eq!(status.as_u16(), 200);
    Ok(())
}

/// A classical-only rustls server: rustls servers rank P-384 above X25519,
/// so it answers with a HelloRetryRequest for secp384r1 and the client
/// completes a classical exchange.
#[tokio::test]
async fn falls_back_to_a_classical_group_against_a_classical_only_server() -> TestResult {
    let pki = TestPki::generate()?.with_key_exchange(KeyExchangePolicy::ClassicalOnly);
    let server = https_server(pki.clone())?;
    let group = connect(&pki.tls_options(), server.addr()).await?;
    assert_eq!(group, NamedGroup::secp384r1);
    let client = HttpClient::new(&server.client_options())?;
    client
        .send(legalis_net::http::Request::get(&server.url("/"))?)
        .await?;
    let requests = server.requests();
    assert!(
        requests
            .iter()
            .all(|r| r.key_exchange_group() == Some(NamedGroup::secp384r1))
    );
    Ok(())
}

/// A server on the unmodified upstream provider with X25519 only (and the
/// provider's own X25519 implementation): it accepts the X25519 key share
/// the client derived from its hybrid share, without a retry, and the
/// client completes only the classical half.
#[tokio::test]
async fn falls_back_to_x25519_against_the_upstream_provider() -> TestResult {
    let pki = TestPki::generate()?;
    let key = PrivateKeyDer::from_pem_slice(pki.server_key_pem().as_bytes())?;
    let upstream = oxitls_rustcrypto_provider::provider();
    let x25519_only = CryptoProvider {
        kx_groups: upstream
            .kx_groups
            .iter()
            .copied()
            .filter(|g| g.name() == NamedGroup::X25519)
            .collect(),
        ..oxitls_rustcrypto_provider::provider()
    };
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(x25519_only))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(pki.server_cert_der().to_vec())],
            key,
        )?;
    let (addr, served) = serve_once(Arc::new(config)).await?;
    let group = connect(&pki.tls_options(), addr).await?;
    assert_eq!(group, NamedGroup::X25519);
    let server_group = served.await??;
    assert_eq!(server_group, NamedGroup::X25519);
    Ok(())
}

#[tokio::test]
async fn required_post_quantum_refuses_a_classical_server() -> TestResult {
    let pki = TestPki::generate()?.with_key_exchange(KeyExchangePolicy::ClassicalOnly);
    let server = https_server(pki.clone())?;

    let err = connect(&pki.tls_options().require_post_quantum(), server.addr())
        .await
        .err()
        .ok_or("the handshake must fail")?;
    assert!(
        matches!(
            rustls_error(&err),
            Some(rustls::Error::AlertReceived(
                rustls::AlertDescription::HandshakeFailure
            ))
        ),
        "{err:?}"
    );

    let client = HttpClient::new(&server.client_options().require_post_quantum())?;
    let err = client
        .send(legalis_net::http::Request::get(&server.url("/"))?)
        .await
        .err()
        .ok_or("the request must fail")?;
    assert!(
        matches!(
            &err,
            NetError::Transport {
                kind: TransportKind::KeyExchange,
                ..
            }
        ),
        "{err:?}"
    );
    let failures = server.wait_for_failures(2, WAIT)?;
    assert!(
        failures
            .iter()
            .all(|f| f.contains("TLS handshake") && f.contains("NoKxGroupsInCommon")),
        "{failures:?}"
    );
    assert_eq!(server.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn post_quantum_server_refuses_a_classical_client() -> TestResult {
    let pki = TestPki::generate()?.with_key_exchange(KeyExchangePolicy::RequirePostQuantum);
    let server = https_server(pki.clone())?;
    let options = pki
        .tls_options()
        .key_exchange(KeyExchangePolicy::ClassicalOnly);
    let err = connect(&options, server.addr())
        .await
        .err()
        .ok_or("the handshake must fail")?;
    assert!(rustls_error(&err).is_some(), "{err:?}");
    let failures = server.wait_for_failures(1, WAIT)?;
    assert!(failures[0].contains("NoKxGroupsInCommon"), "{failures:?}");
    // The server's own error is rustls's typed refusal.
    assert_eq!(
        format!("{:?}", PeerIncompatible::NoKxGroupsInCommon),
        "NoKxGroupsInCommon"
    );
    Ok(())
}

/// The stream-based clients (SMTP, LDAP, syslog, memcached) report the
/// refusal the same way; RFC 5425 syslog stands in for them.
#[tokio::test]
async fn syslog_over_tls_requiring_post_quantum_reports_the_refusal() -> TestResult {
    let pki = TestPki::generate()?.with_key_exchange(KeyExchangePolicy::ClassicalOnly);
    let collector = MockSyslogCollector::builder()
        .tls()
        .pki(pki.clone())
        .start()?;
    let client = SyslogClient::tls(
        "localhost",
        collector.port(),
        pki.tls_options().require_post_quantum(),
    )
    .build()?;
    let message = SyslogMessage::new(Facility::Local4, Severity::Notice).text("refused");
    let err = client.send(&message).await.err().ok_or("must fail")?;
    assert!(
        matches!(
            &err,
            NetError::Transport {
                kind: TransportKind::KeyExchange,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(collector.messages().is_empty());

    // The same collector with the hybrid group: accepted.
    let pki = TestPki::generate()?;
    let collector = MockSyslogCollector::builder()
        .tls()
        .pki(pki.clone())
        .start()?;
    let client = SyslogClient::tls(
        "localhost",
        collector.port(),
        pki.tls_options().require_post_quantum(),
    )
    .build()?;
    client
        .send(&SyslogMessage::new(Facility::Local4, Severity::Notice).text("accepted"))
        .await?;
    assert_eq!(collector.wait_for(1, WAIT)?.len(), 1);
    Ok(())
}

// --- malformed key shares on the wire ---------------------------------------

/// How a misbehaving peer distorts its X25519MLKEM768 key share.
#[derive(Debug, Clone, Copy)]
enum Distortion {
    DropLastByte,
    AppendByte,
    ZeroX25519,
}

impl Distortion {
    fn apply(self, share: &mut Vec<u8>) {
        match self {
            Self::DropLastByte => {
                share.pop();
            }
            Self::AppendByte => share.push(0),
            Self::ZeroX25519 => {
                let len = share.len();
                for byte in &mut share[len - 32..] {
                    *byte = 0;
                }
            }
        }
    }
}

/// X25519MLKEM768 whose own key share is distorted on the way out.
#[derive(Debug)]
struct Distorting(Distortion);

static DROP_LAST: Distorting = Distorting(Distortion::DropLastByte);
static APPEND: Distorting = Distorting(Distortion::AppendByte);
static ZERO_X25519: Distorting = Distorting(Distortion::ZeroX25519);

struct DistortedActive {
    inner: Box<dyn ActiveKeyExchange>,
    share: Vec<u8>,
}

impl ActiveKeyExchange for DistortedActive {
    fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, rustls::Error> {
        self.inner.complete(peer)
    }

    fn pub_key(&self) -> &[u8] {
        &self.share
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

impl SupportedKxGroup for Distorting {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        let inner = X25519MLKEM768.start()?;
        let mut share = inner.pub_key().to_vec();
        self.0.apply(&mut share);
        Ok(Box::new(DistortedActive { inner, share }))
    }

    fn start_and_complete(&self, peer: &[u8]) -> Result<CompletedKeyExchange, rustls::Error> {
        let mut completed = X25519MLKEM768.start_and_complete(peer)?;
        self.0.apply(&mut completed.pub_key);
        Ok(completed)
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

fn provider_with(group: &'static dyn SupportedKxGroup) -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        kx_groups: vec![group],
        ..oxitls_rustcrypto_provider::provider()
    })
}

/// Accept one TLS connection with `config`, answer one request; the
/// negotiated group or the server-side error.
async fn serve_once(
    config: Arc<rustls::ServerConfig>,
) -> Result<
    (
        std::net::SocketAddr,
        tokio::task::JoinHandle<Result<NamedGroup, std::io::Error>>,
    ),
    std::io::Error,
> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let acceptor = tokio_rustls::TlsAcceptor::from(config);
    let task = tokio::spawn(async move {
        let work = async {
            let (tcp, _) = listener.accept().await?;
            let mut tls = acceptor.accept(tcp).await?;
            let group = tls
                .get_ref()
                .1
                .negotiated_key_exchange_group()
                .map(|g| g.name())
                .ok_or_else(|| std::io::Error::other("no group"))?;
            let mut buf = [0_u8; 1024];
            let _ = tls.read(&mut buf).await?;
            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await?;
            tls.shutdown().await?;
            Ok(group)
        };
        tokio::time::timeout(WAIT, work)
            .await
            .map_err(|_| std::io::Error::other("deadline passed"))?
    });
    Ok((addr, task))
}

fn server_config(
    pki: &TestPki,
    provider: Arc<CryptoProvider>,
) -> Result<Arc<rustls::ServerConfig>, Box<dyn std::error::Error>> {
    let key = PrivateKeyDer::from_pem_slice(pki.server_key_pem().as_bytes())?;
    Ok(Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(pki.server_cert_der().to_vec())],
                key,
            )?,
    ))
}

#[tokio::test]
async fn client_rejects_malformed_server_shares() -> TestResult {
    for group in [&DROP_LAST, &APPEND, &ZERO_X25519] {
        let pki = TestPki::generate()?;
        let (addr, served) = serve_once(server_config(&pki, provider_with(group))?).await?;
        let err = connect(&pki.tls_options(), addr)
            .await
            .err()
            .ok_or("the handshake must fail")?;
        assert!(
            matches!(
                rustls_error(&err),
                Some(rustls::Error::PeerMisbehaved(
                    PeerMisbehaved::InvalidKeyShare
                ))
            ),
            "{group:?}: {err:?}"
        );
        assert!(served.await?.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn server_rejects_malformed_client_shares() -> TestResult {
    for group in [&DROP_LAST, &APPEND, &ZERO_X25519] {
        let pki = TestPki::generate()?;
        let (addr, served) = serve_once(server_config(
            &pki,
            KeyExchangePolicy::RequirePostQuantum.crypto_provider(),
        )?)
        .await?;
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(pki.ca_der().to_vec()))?;
        let config = rustls::ClientConfig::builder_with_provider(provider_with(group))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let tcp = tokio::net::TcpStream::connect(addr).await?;
        let client = tokio::time::timeout(
            WAIT,
            connector.connect(ServerName::try_from("localhost")?, tcp),
        )
        .await?;
        assert!(client.is_err(), "{group:?}");
        let err = served.await?.err().ok_or("the server must refuse")?;
        assert!(
            matches!(
                rustls_error(&err),
                Some(rustls::Error::PeerMisbehaved(
                    PeerMisbehaved::InvalidKeyShare
                ))
            ),
            "{group:?}: {err:?}"
        );
    }
    Ok(())
}
