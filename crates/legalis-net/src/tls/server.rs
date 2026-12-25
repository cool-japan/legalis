//! TLS for servers (feature `tls-server`): a rustls server configuration
//! with this crate's provider and key-exchange policy, and a listener that
//! runs the handshakes.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use super::{ClientIdentity, KeyExchangePolicy};
use crate::error::NetError;
use crate::provider::crypto_provider_for;

/// Default limit of a handshake ([`TlsListener::handshake_timeout`]).
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Default number of handshakes in progress ([`TlsListener::max_handshakes`]).
pub const DEFAULT_MAX_HANDSHAKES: usize = 256;

/// How a server presents itself over TLS: its certificate and key, the
/// client certificates it demands and the key-exchange groups it accepts.
///
/// The key is checked against the certificate when the options are made.
/// Client certificates are not asked for unless
/// [`TlsServerOptions::require_client_certificates_pem`] or
/// [`TlsServerOptions::require_client_certificates_der`] names the CAs that
/// issue them; then a client without one is refused.
///
/// ```
/// use legalis_net::tls::TlsServerOptions;
///
/// # let pki = legalis_net::test_util::TestPki::generate()?;
/// # let (chain, key) = (pki.server_cert_pem(), pki.server_key_pem());
/// let options = TlsServerOptions::from_pem(chain.as_bytes(), key.as_bytes())?;
/// let config = options.server_config(&[b"h2"])?;
/// assert_eq!(config.alpn_protocols, [b"h2".to_vec()]);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct TlsServerOptions {
    identity: ClientIdentity,
    client_roots: Option<Vec<CertificateDer<'static>>>,
    key_exchange: KeyExchangePolicy,
}

impl fmt::Debug for TlsServerOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsServerOptions")
            .field("certificates", &self.identity.certificate_count())
            .field("client_roots", &self.client_roots.as_ref().map(Vec::len))
            .field("key_exchange", &self.key_exchange)
            .finish_non_exhaustive()
    }
}

fn server_identity(error: NetError) -> NetError {
    match error {
        NetError::InvalidClientIdentity { reason } => NetError::InvalidServerIdentity { reason },
        other => other,
    }
}

impl TlsServerOptions {
    fn new(identity: ClientIdentity) -> Self {
        Self {
            identity,
            client_roots: None,
            key_exchange: KeyExchangePolicy::default(),
        }
    }

    /// Options from PEM: the server certificate followed by any
    /// intermediates, and its private key.
    ///
    /// # Errors
    ///
    /// As [`ClientIdentity::from_pem`], with
    /// [`NetError::InvalidServerIdentity`] for an unusable key.
    pub fn from_pem(chain_pem: &[u8], key_pem: &[u8]) -> Result<Self, NetError> {
        ClientIdentity::from_pem(chain_pem, key_pem)
            .map(Self::new)
            .map_err(server_identity)
    }

    /// Options from DER: the server certificate first, then any
    /// intermediates, and the private key.
    ///
    /// # Errors
    ///
    /// As [`ClientIdentity::from_der`], with
    /// [`NetError::InvalidServerIdentity`] for an unusable key.
    pub fn from_der(chain: Vec<Vec<u8>>, key_der: &[u8]) -> Result<Self, NetError> {
        ClientIdentity::from_der(chain, key_der)
            .map(Self::new)
            .map_err(server_identity)
    }

    /// Refuse clients that present no certificate issued under one of the
    /// CAs in `pem`.
    ///
    /// # Errors
    ///
    /// [`NetError::Pem`] for malformed PEM, [`NetError::NoCertificatesInPem`]
    /// when there is no certificate.
    pub fn require_client_certificates_pem(self, pem: &[u8]) -> Result<Self, NetError> {
        let roots = CertificateDer::pem_slice_iter(pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(NetError::Pem)?;
        if roots.is_empty() {
            return Err(NetError::NoCertificatesInPem);
        }
        Ok(self.add_client_roots(roots))
    }

    /// Refuse clients that present no certificate issued under the CA
    /// `der`. Repeated calls accept any of the CAs named.
    #[must_use]
    pub fn require_client_certificates_der(self, der: impl Into<Vec<u8>>) -> Self {
        self.add_client_roots(vec![CertificateDer::from(der.into())])
    }

    fn add_client_roots(mut self, roots: Vec<CertificateDer<'static>>) -> Self {
        self.client_roots.get_or_insert_default().extend(roots);
        self
    }

    /// Which key-exchange groups are accepted (default
    /// [`KeyExchangePolicy::PreferPostQuantum`]).
    #[must_use]
    pub fn key_exchange(mut self, policy: KeyExchangePolicy) -> Self {
        self.key_exchange = policy;
        self
    }

    /// Whether clients must present a certificate.
    pub fn requires_client_certificates(&self) -> bool {
        self.client_roots.is_some()
    }

    /// A rustls server configuration with these settings, offering `alpn`
    /// in order of preference.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRootCertificate`] for an unusable client CA;
    /// [`NetError::Tls`] if the provider rejects the protocol versions or
    /// the client CAs.
    pub fn server_config(&self, alpn: &[&[u8]]) -> Result<rustls::ServerConfig, NetError> {
        let provider = crypto_provider_for(self.key_exchange);
        let builder = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_protocol_versions(self.key_exchange.protocol_versions())
            .map_err(NetError::Tls)?;
        let builder = match &self.client_roots {
            Some(certificates) => {
                let mut roots = rustls::RootCertStore::empty();
                for der in certificates {
                    roots
                        .add(der.clone())
                        .map_err(NetError::InvalidRootCertificate)?;
                }
                let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
                    Arc::new(roots),
                    provider,
                )
                .build()
                .map_err(|e| NetError::Tls(rustls::Error::General(e.to_string())))?;
                builder.with_client_cert_verifier(verifier)
            }
            None => builder.with_no_client_auth(),
        };
        let mut config = builder.with_cert_resolver(Arc::new(
            rustls::sign::SingleCertAndKey::from(self.identity.certified_key()),
        ));
        config.alpn_protocols = alpn.iter().map(|id| id.to_vec()).collect();
        Ok(config)
    }
}

/// A connection accepted by a [`TlsListener`], its handshake complete.
#[derive(Debug)]
pub struct TlsServerStream {
    inner: tokio_rustls::server::TlsStream<TcpStream>,
    peer: SocketAddr,
}

impl TlsServerStream {
    /// The client's address.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    /// The protocol agreed on with ALPN.
    pub fn alpn_protocol(&self) -> Option<&[u8]> {
        self.inner.get_ref().1.alpn_protocol()
    }

    /// The verified client certificate chain (DER), client certificate
    /// first; empty when none was demanded.
    pub fn peer_certificates(&self) -> impl Iterator<Item = &[u8]> {
        self.inner
            .get_ref()
            .1
            .peer_certificates()
            .unwrap_or_default()
            .iter()
            .map(|c| c.as_ref())
    }
}

impl AsyncRead for TlsServerStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TlsServerStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A TCP listener whose connections complete a TLS handshake before they
/// are handed out.
///
/// Handshakes run concurrently, each under a time limit and at most
/// [`TlsListener::max_handshakes`] at once, so a client that connects and
/// stays silent delays nobody else. A failed handshake (plain text, no
/// common key exchange, a missing or untrusted client certificate) closes
/// that connection and is logged at debug level; it is never handed out
/// and never falls back to plain text.
pub struct TlsListener {
    tcp: TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    timeout: Duration,
    max_handshakes: usize,
    handshakes: JoinSet<Option<TlsServerStream>>,
}

impl fmt::Debug for TlsListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsListener")
            .field("tcp", &self.tcp)
            .field("handshakes", &self.handshakes.len())
            .finish_non_exhaustive()
    }
}

impl TlsListener {
    /// Serve TLS on `tcp` with `options`, offering `alpn`.
    ///
    /// # Errors
    ///
    /// As [`TlsServerOptions::server_config`].
    pub fn new(
        tcp: TcpListener,
        options: &TlsServerOptions,
        alpn: &[&[u8]],
    ) -> Result<Self, NetError> {
        Ok(Self {
            tcp,
            acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(options.server_config(alpn)?)),
            timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            max_handshakes: DEFAULT_MAX_HANDSHAKES,
            handshakes: JoinSet::new(),
        })
    }

    /// Limit of one handshake (default [`DEFAULT_HANDSHAKE_TIMEOUT`]).
    #[must_use]
    pub fn handshake_timeout(mut self, limit: Duration) -> Self {
        self.timeout = limit;
        self
    }

    /// Most handshakes in progress; further connections wait in the
    /// listener's backlog (default [`DEFAULT_MAX_HANDSHAKES`], at least 1).
    #[must_use]
    pub fn max_handshakes(mut self, limit: usize) -> Self {
        self.max_handshakes = limit.max(1);
        self
    }

    /// The listening address.
    ///
    /// # Errors
    ///
    /// The operating system's error.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }

    /// The next connection that completed its handshake. Dropping the
    /// future loses no connection.
    ///
    /// An error of the operating system's `accept` (for example no free
    /// file descriptors) is logged and retried after a pause.
    pub async fn accept(&mut self) -> TlsServerStream {
        loop {
            tokio::select! {
                Some(done) = self.handshakes.join_next(), if !self.handshakes.is_empty() => {
                    if let Ok(Some(stream)) = done {
                        return stream;
                    }
                }
                accepted = self.tcp.accept(), if self.handshakes.len() < self.max_handshakes => {
                    match accepted {
                        Ok((tcp, peer)) => {
                            let handshake = self.acceptor.accept(tcp);
                            let limit = self.timeout;
                            self.handshakes.spawn(async move {
                                match tokio::time::timeout(limit, handshake).await {
                                    Ok(Ok(inner)) => Some(TlsServerStream { inner, peer }),
                                    Ok(Err(error)) => {
                                        tracing::debug!(%peer, %error, "TLS handshake refused");
                                        None
                                    }
                                    Err(_) => {
                                        tracing::debug!(%peer, "TLS handshake timed out");
                                        None
                                    }
                                }
                            });
                        }
                        Err(error) => {
                            tracing::warn!(%error, "accepting a connection failed");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
    }
}
