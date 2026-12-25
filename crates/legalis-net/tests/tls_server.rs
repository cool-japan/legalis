//! `TlsServerOptions` and `TlsListener` (feature `tls-server`): handshakes
//! with this crate's own client configuration, client certificates, the
//! key-exchange policy, and peers that stall or do not speak TLS.
#![cfg(feature = "tls-server")]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use legalis_net::test_util::TestPki;
use legalis_net::tls::{KeyExchangePolicy, TlsListener, TlsServerOptions, X25519MLKEM768};
use legalis_net::{NetError, TlsOptions};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use legalis_net::rustls;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(10);

fn options(pki: &TestPki) -> Result<TlsServerOptions, NetError> {
    TlsServerOptions::from_pem(
        pki.server_cert_pem().as_bytes(),
        pki.server_key_pem().as_bytes(),
    )
}

async fn listen(options: &TlsServerOptions) -> Result<(TlsListener, SocketAddr), NetError> {
    let tcp = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| NetError::io("bind", e))?;
    let listener = TlsListener::new(tcp, options, &[b"echo/1"])?;
    let address = listener
        .local_addr()
        .map_err(|e| NetError::io("address", e))?;
    Ok((listener, address))
}

async fn connect(
    address: SocketAddr,
    options: &TlsOptions,
) -> Result<TlsStream<TcpStream>, Box<dyn std::error::Error>> {
    let config = options.client_config(&[b"echo/1"])?;
    let tcp = TcpStream::connect(address).await?;
    let name = ServerName::try_from("localhost")?;
    Ok(TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await?)
}

/// One request and answer over a connection that must be handed out.
async fn echo_once(listener: &mut TlsListener, options: &TlsOptions) -> TestResult {
    let address = listener.local_addr()?;
    let (served, client) = tokio::join!(tokio::time::timeout(WAIT, listener.accept()), async {
        let mut client = connect(address, options).await?;
        client.write_all(b"ping").await?;
        client.flush().await?;
        Ok::<_, Box<dyn std::error::Error>>(client)
    });
    let (mut served, mut client) = (served?, client?);
    assert_eq!(served.alpn_protocol(), Some(&b"echo/1"[..]));
    assert_eq!(served.peer_addr(), client.get_ref().0.local_addr()?);
    let mut buffer = [0_u8; 4];
    served.read_exact(&mut buffer).await?;
    served.write_all(&buffer).await?;
    served.flush().await?;
    let mut answer = [0_u8; 4];
    client.read_exact(&mut answer).await?;
    assert_eq!(&answer, b"ping");
    Ok(())
}

#[tokio::test]
async fn a_client_trusting_the_ca_is_served() -> TestResult {
    let pki = TestPki::generate()?;
    let (mut listener, _) = listen(&options(&pki)?).await?;
    echo_once(&mut listener, &pki.tls_options()).await?;
    // Post-quantum only on both sides.
    let strict = options(&pki)?.key_exchange(KeyExchangePolicy::RequirePostQuantum);
    let (mut listener, _) = listen(&strict).await?;
    echo_once(&mut listener, &pki.tls_options().require_post_quantum()).await
}

#[tokio::test]
async fn both_defaults_agree_on_the_hybrid_group_and_tls_1_3() -> TestResult {
    let pki = TestPki::generate()?;
    let (mut listener, address) = listen(&options(&pki)?).await?;
    let client_options = pki.tls_options();
    let (served, client) = tokio::join!(
        tokio::time::timeout(WAIT, listener.accept()),
        connect(address, &client_options)
    );
    served?;
    let client = client?;
    let session = client.get_ref().1;
    assert_eq!(
        session.negotiated_key_exchange_group().map(|g| g.name()),
        Some(X25519MLKEM768.name())
    );
    assert_eq!(
        session.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_requires_post_quantum_refuses_a_classical_client() -> TestResult {
    let pki = TestPki::generate()?;
    let strict = options(&pki)?.key_exchange(KeyExchangePolicy::RequirePostQuantum);
    let (mut listener, address) = listen(&strict).await?;
    let classical = pki
        .tls_options()
        .key_exchange(KeyExchangePolicy::ClassicalOnly);
    tokio::select! {
        _ = listener.accept() => Err("a classical handshake was served".into()),
        client = tokio::time::timeout(WAIT, connect(address, &classical)) => {
            assert!(client?.is_err());
            Ok(())
        }
    }
}

#[tokio::test]
async fn stalled_and_plain_text_peers_do_not_block_others() -> TestResult {
    let pki = TestPki::generate()?;
    let (listener, address) = listen(&options(&pki)?).await?;
    let mut listener = listener.handshake_timeout(WAIT);
    let _silent = TcpStream::connect(address).await?;
    let mut plain = TcpStream::connect(address).await?;
    plain.write_all(b"GET / HTTP/1.1\r\n\r\n").await?;
    echo_once(&mut listener, &pki.tls_options()).await?;

    // With one handshake slot, the time limit frees it.
    let (listener, address) = listen(&options(&pki)?).await?;
    let mut listener = listener
        .max_handshakes(1)
        .handshake_timeout(Duration::from_millis(100));
    let _silent = TcpStream::connect(address).await?;
    echo_once(&mut listener, &pki.tls_options()).await
}

#[tokio::test]
async fn client_certificates_are_demanded_and_checked() -> TestResult {
    let pki = TestPki::generate()?;
    let stranger = TestPki::generate()?;
    let demanding = options(&pki)?.require_client_certificates_pem(pki.ca_pem().as_bytes())?;
    assert!(demanding.requires_client_certificates());
    let (mut listener, address) = listen(&demanding).await?;

    // Neither no certificate nor one of another CA is ever handed out. In
    // TLS 1.3 the client learns of the refusal on its first read.
    let foreign = stranger.client_certificate("mallory")?.identity()?;
    for refused in [
        pki.tls_options(),
        pki.tls_options().client_identity(foreign),
    ] {
        let client = async {
            match connect(address, &refused).await {
                Ok(mut stream) => stream.read_u8().await.is_err(),
                Err(_) => true,
            }
        };
        tokio::select! {
            _ = listener.accept() => return Err("an unauthenticated client was served".into()),
            failed = tokio::time::timeout(WAIT, client) => assert!(failed?),
        }
    }

    let certificate = pki.client_certificate("alice")?;
    let known = pki.tls_options().client_identity(certificate.identity()?);
    let (served, client) = tokio::join!(
        tokio::time::timeout(WAIT, listener.accept()),
        connect(address, &known)
    );
    let served = served?;
    drop(client?);
    assert_eq!(
        served.peer_certificates().next(),
        Some(certificate.cert_der())
    );
    Ok(())
}

#[test]
fn unusable_identities_and_client_cas_are_typed_errors() -> TestResult {
    let pki = TestPki::generate()?;
    let other = TestPki::generate()?;
    let mismatched = TlsServerOptions::from_pem(
        pki.server_cert_pem().as_bytes(),
        other.server_key_pem().as_bytes(),
    );
    assert!(matches!(
        mismatched,
        Err(NetError::InvalidServerIdentity { .. })
    ));
    assert!(matches!(
        TlsServerOptions::from_pem(b"", b""),
        Err(NetError::NoCertificatesInPem)
    ));
    assert!(matches!(
        options(&pki)?.require_client_certificates_pem(b""),
        Err(NetError::NoCertificatesInPem)
    ));
    assert!(matches!(
        options(&pki)?
            .require_client_certificates_der(b"junk".to_vec())
            .server_config(&[]),
        Err(NetError::InvalidRootCertificate(_))
    ));
    // The key never shows.
    let shown = format!("{:?}", options(&pki)?);
    let key = legalis_net::rustls::pki_types::pem::PemObject::from_pem_slice(
        pki.server_key_pem().as_bytes(),
    )
    .map(
        |key: legalis_net::rustls::pki_types::PrivateKeyDer<'static>| {
            format!("{:?}", key.secret_der())
        },
    )?;
    assert!(!shown.contains(key.trim_matches(['[', ']'])), "{shown}");
    assert!(!shown.contains("PRIVATE KEY"), "{shown}");
    Ok(())
}
