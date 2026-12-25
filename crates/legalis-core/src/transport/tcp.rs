//! TCP transport with length-prefixed frames, optionally over TLS (cargo
//! feature `transport-tls`), with peer authentication.
//!
//! A [`TcpTransport`] listens on one address and keeps one outgoing
//! connection per peer, set up on first use. Each node dials out for its
//! own messages, so on every connection the dialing side (the *client*)
//! sends DATA and the accepting side (the *server*) answers.
//!
//! # Peer authentication
//!
//! The mode is chosen when the transport is bound ([`TcpTransport::bind`],
//! [`TcpTransport::bind_tls`]); there is no default. Both sides must use
//! the same mode: a HELLO in another mode is refused, and a client refuses
//! a HELLO_ACK in another mode, so a node bound in an authenticating mode
//! never exchanges messages in a weaker one.
//!
//! * [`PeerAuthentication::Signed`]: peers are registered with their
//!   public key ([`TcpTransport::add_signed_peer`]).
//! * [`PeerAuthentication::TlsClientCertificates`] (TLS only): peers are
//!   registered with their TLS name ([`PeerAddress::tls`],
//!   [`TcpTransport::add_peer`]).
//! * [`PeerAuthentication::Unauthenticated`]: peers are registered with an
//!   address; the server accepts any name, and every envelope is
//!   [`super::SenderAuthentication::Claimed`].
//!
//! Removing a peer or registering it again (a new key, a new address)
//! closes the pooled connection to it and every incoming connection
//! authenticated under the old registration; new connections use the new
//! one. [`TcpTransport::security_counters`] counts refused handshakes and
//! rejected frames.
//!
//! # Protocol (version 2)
//!
//! Frames and their encoding: see the `frame` module (kinds HELLO,
//! HELLO_ACK, DATA, ACK, NACK, REFUSE, CLIENT_AUTH, AUTH_OK). Signatures
//! and transcripts: see [`super::auth`].
//!
//! 1. TCP connect within [`TcpConfig::connect_timeout`], then the TLS
//!    handshake when configured.
//! 2. Client → HELLO: version 2, mode, the client's name, a fresh 32-byte
//!    nonce from legalis-crypto's CSPRNG.
//! 3. Server: a HELLO of another version or mode, or (signed and TLS
//!    modes) a name that is not a registered peer, is answered with REFUSE
//!    and the connection closed; nothing is signed for it. In TLS
//!    client-certificate mode the client's certificate must be valid for
//!    the TLS name registered for the announced name, else REFUSE.
//!    Otherwise → HELLO_ACK: the server's name, the mode, its own fresh
//!    nonce and (signed mode) its signature over the session digest `H`
//!    of both names, both nonces, the mode and the version.
//! 4. Client: the answer must be HELLO_ACK in its own mode from the peer
//!    it meant to reach, signed (signed mode) with the key registered for
//!    that peer. Signed mode: client → CLIENT_AUTH, its signature over `H`
//!    under another context; the server verifies it with the key
//!    registered for the announced name and answers AUTH_OK, or REFUSE and
//!    closes.
//! 5. Each message is one DATA frame: sequence number (1 for the first
//!    frame of a connection, then exactly the next one), the sender's
//!    signature (signed mode) over `H`, the sequence number and the
//!    payload, and the payload. The server answers ACK (accepted into its
//!    inbox) or NACK (inbox full, too large, closing) for that sequence
//!    number, signed (signed mode) over `H`, the sequence number and the
//!    outcome, within [`TcpConfig::ack_timeout`]. A DATA frame with
//!    another sequence number or a signature that does not verify closes
//!    the connection without delivering anything.
//!
//! The whole handshake of an incoming connection must complete within
//! [`TcpConfig::io_timeout`] (a deadline, not a per-read timeout, so a
//! peer that trickles bytes is cut off too); a connection that then sends
//! no frame for [`TcpConfig::idle_timeout`] is closed, and every frame
//! body must arrive within [`TcpConfig::io_timeout`] of its header. At
//! most [`TcpConfig::max_connections`] incoming connections are served at
//! once (further connections are closed at once). Every frame length is
//! checked before the body is read: HELLO against its own small limit,
//! the other control frames against a limit that fits a signature of the
//! largest algorithm legalis-crypto supports, DATA against
//! [`TcpConfig::max_payload`] plus the frame header and the signature
//! length of the peer's key.
//!
//! # Errors
//!
//! Errors raised while a connection is being set up (before any DATA was
//! written) mean the message was not delivered:
//! [`TransportError::Unreachable`], [`TransportError::Protocol`] and
//! [`TransportError::Authentication`] (a refused or failed handshake). On
//! an established connection, a missing acknowledgement, one for another
//! frame, or one whose signature does not verify is
//! [`TransportError::OutcomeUnknown`]: the true recipient may have
//! accepted the message.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use legalis_crypto::sign::PublicKey;

use super::auth::ClientSession;
use super::frame::DATA_OVERHEAD;
use super::{AuthenticationMode, Envelope, PeerAuthentication, PeerId, Transport, TransportError};

mod client;
mod server;

/// The ALPN protocol identifier offered and expected over TLS.
pub const TRANSPORT_ALPN: &[u8] = b"legalis-transport/2";

/// Settings of a [`TcpTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpConfig {
    /// Largest payload sent or accepted. Default 1 MiB: far above a
    /// serialised statute or a synchronisation batch, and (with the frame
    /// header and a signature) the most a peer can make this node
    /// allocate per connection.
    pub max_payload: usize,
    /// Time allowed to establish a TCP connection. Default 5 s.
    pub connect_timeout: Duration,
    /// Time allowed for a whole handshake, and for each frame body once
    /// its header arrived. Default 10 s.
    pub io_timeout: Duration,
    /// Time allowed for the acknowledgement of a DATA frame. Default 10 s.
    pub ack_timeout: Duration,
    /// An incoming connection that sends no frame for this long is closed.
    /// Default 60 s.
    pub idle_timeout: Duration,
    /// Messages the inbox holds before further DATA frames are refused
    /// with NACK (inbox full). Default 1,024.
    pub inbox_capacity: usize,
    /// Most incoming connections served at once. Default 64.
    pub max_connections: usize,
}

impl Default for TcpConfig {
    fn default() -> Self {
        Self {
            max_payload: 1 << 20,
            connect_timeout: Duration::from_secs(5),
            io_timeout: Duration::from_secs(10),
            ack_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(60),
            inbox_capacity: 1024,
            max_connections: 64,
        }
    }
}

impl TcpConfig {
    fn validate(&self) -> Result<(), TransportError> {
        let frame = self.max_payload.checked_add(DATA_OVERHEAD);
        if frame.is_none_or(|length| u32::try_from(length).is_err()) {
            return Err(TransportError::Configuration(format!(
                "max_payload {} does not fit a frame",
                self.max_payload
            )));
        }
        for (name, value) in [
            ("connect_timeout", self.connect_timeout),
            ("io_timeout", self.io_timeout),
            ("ack_timeout", self.ack_timeout),
            ("idle_timeout", self.idle_timeout),
        ] {
            if value.is_zero() {
                return Err(TransportError::Configuration(format!("{name} is zero")));
            }
        }
        if self.max_connections == 0 {
            return Err(TransportError::Configuration(
                "max_connections is zero".to_string(),
            ));
        }
        Ok(())
    }
}

/// Where a peer listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerAddress {
    addr: SocketAddr,
    server_name: Option<String>,
}

impl PeerAddress {
    /// A peer reached over plain TCP.
    #[must_use]
    pub fn plain(addr: SocketAddr) -> Self {
        Self {
            addr,
            server_name: None,
        }
    }

    /// A peer reached over TLS, whose certificate must be valid for
    /// `server_name` (a DNS name or an IP address). In
    /// [`PeerAuthentication::TlsClientCertificates`] mode the certificate
    /// the peer presents when it connects to this node must be valid for
    /// the same name.
    #[cfg(feature = "transport-tls")]
    #[must_use]
    pub fn tls(addr: SocketAddr, server_name: impl Into<String>) -> Self {
        Self {
            addr,
            server_name: Some(server_name.into()),
        }
    }

    /// The socket address.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The TLS server name, if any.
    #[must_use]
    pub fn server_name(&self) -> Option<&str> {
        self.server_name.as_deref()
    }
}

/// TLS settings of a [`TcpTransport`] (feature `transport-tls`).
///
/// The client side comes from a legalis-net [`legalis_net::TlsOptions`]
/// (trust anchors, key-exchange policy, client certificate); the server
/// side is this node's certificate and key
/// ([`legalis_net::tls::TlsServerOptions`], [`TlsSettings::from_options`])
/// or a rustls server configuration of the caller's ([`TlsSettings::new`]),
/// which should offer [`TRANSPORT_ALPN`]. For
/// [`PeerAuthentication::TlsClientCertificates`] the server side must
/// demand client certificates (rustls does not let this be checked when
/// binding; a connection without one is refused) and the client options
/// must carry this node's certificate.
#[cfg(feature = "transport-tls")]
#[derive(Clone)]
pub struct TlsSettings {
    client: Arc<legalis_net::rustls::ClientConfig>,
    server: Arc<legalis_net::rustls::ServerConfig>,
    has_client_identity: bool,
}

#[cfg(feature = "transport-tls")]
impl std::fmt::Debug for TlsSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsSettings")
            .field("has_client_identity", &self.has_client_identity)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "transport-tls")]
impl TlsSettings {
    /// Settings from client trust options and this node's server options
    /// (certificate, key, demanded client certificates, key exchange).
    ///
    /// # Errors
    ///
    /// [`TransportError::Configuration`] if legalis-net rejects either.
    pub fn from_options(
        client: &legalis_net::TlsOptions,
        server: &legalis_net::tls::TlsServerOptions,
    ) -> Result<Self, TransportError> {
        let server = server
            .server_config(&[TRANSPORT_ALPN])
            .map_err(|e| TransportError::Configuration(e.to_string()))?;
        Self::new(client, Arc::new(server))
    }

    /// Settings from client trust options and a server configuration.
    ///
    /// # Errors
    ///
    /// [`TransportError::Configuration`] if legalis-net rejects the client
    /// options (no trust anchor, invalid root).
    pub fn new(
        client: &legalis_net::TlsOptions,
        server: Arc<legalis_net::rustls::ServerConfig>,
    ) -> Result<Self, TransportError> {
        let has_client_identity = client.client_identity_value().is_some();
        let client = client
            .client_config(&[TRANSPORT_ALPN])
            .map_err(|e| TransportError::Configuration(e.to_string()))?;
        Ok(Self {
            client: Arc::new(client),
            server,
            has_client_identity,
        })
    }
}

/// Counters of what a [`TcpTransport`] refused (see
/// [`TcpTransport::security_counters`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SecurityCounters {
    /// Incoming connections closed before their handshake completed:
    /// refused names, modes and versions, failed signatures or
    /// certificates, malformed frames, handshake deadlines.
    pub refused_handshakes: u64,
    /// Established incoming connections closed because of a frame that
    /// failed its checks (signature, sequence number, format).
    pub rejected_frames: u64,
    /// Incoming connections closed at once because
    /// [`TcpConfig::max_connections`] were being served.
    pub over_connection_limit: u64,
    /// Outgoing connections whose handshake failed authentication (the
    /// peer's signature or name, a refusal, a mode mismatch).
    pub failed_outgoing_handshakes: u64,
    /// Acknowledgements that were not valid answers to the frame sent (a
    /// bad or missing signature, another sequence number): each made a
    /// send report [`TransportError::OutcomeUnknown`].
    pub rejected_acknowledgements: u64,
}

/// A connection, plain or TLS.
enum Stream {
    Plain(TcpStream),
    #[cfg(feature = "transport-tls")]
    TlsClient(
        Box<legalis_net::rustls::StreamOwned<legalis_net::rustls::ClientConnection, TcpStream>>,
    ),
    #[cfg(feature = "transport-tls")]
    TlsServer(
        Box<legalis_net::rustls::StreamOwned<legalis_net::rustls::ServerConnection, TcpStream>>,
    ),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Self::Plain(tcp) => tcp,
            #[cfg(feature = "transport-tls")]
            Self::TlsClient(tls) => tls.get_ref(),
            #[cfg(feature = "transport-tls")]
            Self::TlsServer(tls) => tls.get_ref(),
        }
    }

    /// Whether the peer closed the connection (or sent something unasked)
    /// since the last exchange.
    fn is_stale(&self) -> bool {
        let tcp = self.tcp();
        if tcp.set_nonblocking(true).is_err() {
            return true;
        }
        let mut probe = [0u8; 1];
        let stale = match tcp.peek(&mut probe) {
            Ok(_) => true,
            Err(err) => err.kind() != io::ErrorKind::WouldBlock,
        };
        tcp.set_nonblocking(false).is_err() || stale
    }

    fn shutdown(&self) {
        // The connection is being discarded; a failure to shut it down
        // leaves nothing to clean up.
        self.tcp().shutdown(Shutdown::Both).ok();
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(tcp) => tcp.read(buf),
            #[cfg(feature = "transport-tls")]
            Self::TlsClient(tls) => tls.read(buf),
            #[cfg(feature = "transport-tls")]
            Self::TlsServer(tls) => tls.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(tcp) => tcp.write(buf),
            #[cfg(feature = "transport-tls")]
            Self::TlsClient(tls) => tls.write(buf),
            #[cfg(feature = "transport-tls")]
            Self::TlsServer(tls) => tls.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(tcp) => tcp.flush(),
            #[cfg(feature = "transport-tls")]
            Self::TlsClient(tls) => tls.flush(),
            #[cfg(feature = "transport-tls")]
            Self::TlsServer(tls) => tls.flush(),
        }
    }
}

/// Reads from a stream until a deadline (monotonic time): before each read
/// the socket timeout is set to the time left, so the deadline bounds the
/// whole of a frame or handshake however slowly the peer sends.
struct Timed<'a> {
    stream: &'a mut Stream,
    deadline: &'a std::cell::Cell<Instant>,
}

impl Read for Timed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self
            .deadline
            .get()
            .saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "deadline passed"));
        }
        self.stream.tcp().set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// A registered peer.
#[derive(Clone)]
struct PeerEntry {
    address: PeerAddress,
    key: Option<PublicKey>,
    /// Changes whenever the peer is registered again; connections made
    /// under another generation are closed.
    generation: u64,
}

/// An outgoing connection with its session.
struct Pooled {
    stream: Stream,
    session: ClientSession,
    generation: u64,
}

type Slot = Arc<Mutex<Option<Pooled>>>;

/// An incoming connection being served.
struct Live {
    tcp: TcpStream,
    /// The authenticated peer, once the handshake completed.
    peer: Option<PeerId>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every critical section leaves its data consistent (single map
    // operations, or replacing a connection), so a poisoned lock is safe to
    // reuse.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Counters {
    refused_handshakes: AtomicU64,
    rejected_frames: AtomicU64,
    over_connection_limit: AtomicU64,
    failed_outgoing_handshakes: AtomicU64,
    rejected_acknowledgements: AtomicU64,
}

impl Counters {
    fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

struct Shared {
    local: PeerId,
    config: TcpConfig,
    auth: PeerAuthentication,
    mode: AuthenticationMode,
    /// Lock order: `peers`, then `live`.
    peers: Mutex<BTreeMap<PeerId, PeerEntry>>,
    connections: Mutex<BTreeMap<PeerId, Slot>>,
    next_generation: AtomicU64,
    shutdown: AtomicBool,
    active: AtomicUsize,
    live: Mutex<BTreeMap<u64, Live>>,
    next_connection: AtomicU64,
    inbox: SyncSender<Envelope>,
    counters: Counters,
    #[cfg(feature = "transport-tls")]
    tls: Option<TlsSettings>,
}

impl Shared {
    fn uses_tls(&self) -> bool {
        #[cfg(feature = "transport-tls")]
        {
            self.tls.is_some()
        }
        #[cfg(not(feature = "transport-tls"))]
        {
            false
        }
    }

    /// Shuts down the incoming connections authenticated as `peer`. The
    /// caller holds the `peers` lock.
    fn close_live(&self, peer: &PeerId) {
        for live in lock(&self.live).values_mut() {
            if live.peer.as_ref() == Some(peer) {
                live.tcp.shutdown(Shutdown::Both).ok();
                live.peer = None;
            }
        }
    }
}

/// A [`Transport`] over TCP (see the [module documentation](self)).
pub struct TcpTransport {
    shared: Arc<Shared>,
    inbox: Mutex<Receiver<Envelope>>,
    local_addr: SocketAddr,
    acceptor: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for TcpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TcpTransport")
            .field("local", &self.shared.local)
            .field("local_addr", &self.local_addr)
            .field("tls", &self.shared.uses_tls())
            .field("authentication", &self.shared.mode)
            .finish_non_exhaustive()
    }
}

impl TcpTransport {
    /// Listens on `listen` (port 0 picks a free port) over plain TCP,
    /// authenticating peers as `authentication` says.
    ///
    /// # Errors
    ///
    /// [`TransportError::Configuration`] for invalid settings or
    /// [`PeerAuthentication::TlsClientCertificates`] (which needs TLS),
    /// [`TransportError::Io`] if the address cannot be bound.
    pub fn bind(
        local: PeerId,
        listen: SocketAddr,
        config: TcpConfig,
        authentication: PeerAuthentication,
    ) -> Result<Self, TransportError> {
        if authentication.mode() == AuthenticationMode::TlsClientCertificates {
            return Err(TransportError::Configuration(
                "TLS client-certificate authentication needs a TLS transport (bind_tls)"
                    .to_string(),
            ));
        }
        Self::start(
            local,
            listen,
            config,
            authentication,
            #[cfg(feature = "transport-tls")]
            None,
        )
    }

    /// Listens on `listen` over TLS (feature `transport-tls`).
    ///
    /// # Errors
    ///
    /// As for [`TcpTransport::bind`]; [`TransportError::Configuration`]
    /// as well for [`PeerAuthentication::TlsClientCertificates`] with
    /// client options that carry no client certificate.
    #[cfg(feature = "transport-tls")]
    pub fn bind_tls(
        local: PeerId,
        listen: SocketAddr,
        config: TcpConfig,
        tls: TlsSettings,
        authentication: PeerAuthentication,
    ) -> Result<Self, TransportError> {
        if authentication.mode() == AuthenticationMode::TlsClientCertificates
            && !tls.has_client_identity
        {
            return Err(TransportError::Configuration(
                "TLS client-certificate authentication needs a client certificate in the client options"
                    .to_string(),
            ));
        }
        Self::start(local, listen, config, authentication, Some(tls))
    }

    fn start(
        local: PeerId,
        listen: SocketAddr,
        config: TcpConfig,
        auth: PeerAuthentication,
        #[cfg(feature = "transport-tls")] tls: Option<TlsSettings>,
    ) -> Result<Self, TransportError> {
        config.validate()?;
        let listener = TcpListener::bind(listen).map_err(|e| TransportError::Io(e.to_string()))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| TransportError::Io(e.to_string()))?;
        let (sender, receiver) = mpsc::sync_channel(config.inbox_capacity.max(1));
        let mode = auth.mode();
        let shared = Arc::new(Shared {
            local,
            config,
            auth,
            mode,
            peers: Mutex::new(BTreeMap::new()),
            connections: Mutex::new(BTreeMap::new()),
            next_generation: AtomicU64::new(1),
            shutdown: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            live: Mutex::new(BTreeMap::new()),
            next_connection: AtomicU64::new(0),
            inbox: sender,
            counters: Counters::default(),
            #[cfg(feature = "transport-tls")]
            tls,
        });
        let acceptor_shared = Arc::clone(&shared);
        let acceptor = thread::Builder::new()
            .name("legalis-transport-accept".to_string())
            .spawn(move || server::accept_loop(&listener, &acceptor_shared))
            .map_err(|e| TransportError::Io(e.to_string()))?;
        Ok(Self {
            shared,
            inbox: Mutex::new(receiver),
            local_addr,
            acceptor: Some(acceptor),
        })
    }

    /// The address this transport listens on.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The settings.
    #[must_use]
    pub fn config(&self) -> &TcpConfig {
        &self.shared.config
    }

    /// The peer-authentication mode.
    #[must_use]
    pub fn authentication_mode(&self) -> AuthenticationMode {
        self.shared.mode
    }

    /// What this transport refused so far.
    #[must_use]
    pub fn security_counters(&self) -> SecurityCounters {
        let c = &self.shared.counters;
        SecurityCounters {
            refused_handshakes: c.refused_handshakes.load(Ordering::Relaxed),
            rejected_frames: c.rejected_frames.load(Ordering::Relaxed),
            over_connection_limit: c.over_connection_limit.load(Ordering::Relaxed),
            failed_outgoing_handshakes: c.failed_outgoing_handshakes.load(Ordering::Relaxed),
            rejected_acknowledgements: c.rejected_acknowledgements.load(Ordering::Relaxed),
        }
    }

    fn check_address(&self, peer: &PeerId, address: &PeerAddress) -> Result<(), TransportError> {
        match (self.shared.uses_tls(), address.server_name.is_some()) {
            (true, false) => Err(TransportError::Configuration(format!(
                "TLS transport needs a server name for peer {peer}"
            ))),
            (false, true) => Err(TransportError::Configuration(format!(
                "plain transport given a TLS address for peer {peer}"
            ))),
            _ => Ok(()),
        }
    }

    /// Registers (or replaces) `peer` in TLS client-certificate or
    /// unauthenticated mode. Replacing closes the connections made under
    /// the old registration.
    ///
    /// # Errors
    ///
    /// [`TransportError::Configuration`] if the address does not match
    /// the transport (a TLS transport needs a TLS server name, a plain one
    /// must not have one) or the transport is in signed mode (use
    /// [`TcpTransport::add_signed_peer`]).
    pub fn add_peer(&self, peer: PeerId, address: PeerAddress) -> Result<(), TransportError> {
        if self.shared.mode == AuthenticationMode::Signed {
            return Err(TransportError::Configuration(format!(
                "a signed transport needs the public key of peer {peer} (add_signed_peer)"
            )));
        }
        self.check_address(&peer, &address)?;
        self.register(peer, address, None);
        Ok(())
    }

    /// Registers (or replaces) `peer` with its public key in signed mode.
    /// Replacing (a new key or address) closes the connections made under
    /// the old registration; new connections verify `key`.
    ///
    /// # Errors
    ///
    /// [`TransportError::Configuration`] if the address does not match
    /// the transport or the transport is not in signed mode.
    pub fn add_signed_peer(
        &self,
        peer: PeerId,
        address: PeerAddress,
        key: PublicKey,
    ) -> Result<(), TransportError> {
        if self.shared.mode != AuthenticationMode::Signed {
            return Err(TransportError::Configuration(format!(
                "peer {peer} given a public key, but the transport is not in signed mode"
            )));
        }
        self.check_address(&peer, &address)?;
        self.register(peer, address, Some(key));
        Ok(())
    }

    fn register(&self, peer: PeerId, address: PeerAddress, key: Option<PublicKey>) {
        {
            let mut peers = lock(&self.shared.peers);
            let generation = self.shared.next_generation.fetch_add(1, Ordering::SeqCst);
            peers.insert(
                peer.clone(),
                PeerEntry {
                    address,
                    key,
                    generation,
                },
            );
            self.shared.close_live(&peer);
        }
        self.close_pooled(&peer);
    }

    fn close_pooled(&self, peer: &PeerId) {
        let slot = lock(&self.shared.connections).remove(peer);
        if let Some(slot) = slot
            && let Some(pooled) = lock(&slot).take()
        {
            pooled.stream.shutdown();
        }
    }

    /// Changes the socket address of a registered peer, keeping its key or
    /// TLS name and its open connections (they are authenticated); new
    /// connections go to `addr`. `false` if `peer` is not registered.
    pub fn update_peer_address(&self, peer: &PeerId, addr: SocketAddr) -> bool {
        match lock(&self.shared.peers).get_mut(peer) {
            Some(entry) => {
                entry.address.addr = addr;
                true
            }
            None => false,
        }
    }

    /// Whether `peer` is registered.
    #[must_use]
    pub fn has_peer(&self, peer: &PeerId) -> bool {
        lock(&self.shared.peers).contains_key(peer)
    }

    /// Forgets `peer` and closes the connections to and from it.
    pub fn remove_peer(&self, peer: &PeerId) {
        {
            let mut peers = lock(&self.shared.peers);
            peers.remove(peer);
            self.shared.close_live(peer);
        }
        self.close_pooled(peer);
    }
}

/// The outcome of one DATA exchange and what to do with the connection.
enum Exchange {
    Delivered,
    Keep(TransportError),
    Drop(TransportError),
}

impl Transport for TcpTransport {
    fn local_peer(&self) -> &PeerId {
        &self.shared.local
    }

    fn max_payload(&self) -> usize {
        self.shared.config.max_payload
    }

    fn authenticates_peers(&self) -> bool {
        self.shared.mode.authenticates()
    }

    fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError> {
        let limit = self.shared.config.max_payload;
        if payload.len() > limit {
            return Err(TransportError::PayloadTooLarge {
                size: payload.len(),
                limit,
            });
        }
        if self.shared.shutdown.load(Ordering::SeqCst) {
            return Err(TransportError::Closed);
        }
        let entry = lock(&self.shared.peers)
            .get(to)
            .cloned()
            .ok_or_else(|| TransportError::UnknownPeer(to.to_string()))?;
        let slot = Arc::clone(
            lock(&self.shared.connections)
                .entry(to.clone())
                .or_insert_with(|| Arc::new(Mutex::new(None))),
        );
        let mut connection = lock(&slot);
        if let Some(pooled) = connection.take() {
            if pooled.generation == entry.generation && !pooled.stream.is_stale() {
                *connection = Some(pooled);
            } else {
                pooled.stream.shutdown();
            }
        }
        let mut pooled = match connection.take() {
            Some(pooled) => pooled,
            None => self.connect(to, &entry)?,
        };
        match self.exchange(to, &mut pooled, payload) {
            Exchange::Delivered => {
                *connection = Some(pooled);
                Ok(())
            }
            Exchange::Keep(err) => {
                *connection = Some(pooled);
                Err(err)
            }
            Exchange::Drop(err) => {
                pooled.stream.shutdown();
                Err(err)
            }
        }
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError> {
        match lock(&self.inbox).recv_timeout(timeout) {
            Ok(envelope) => Ok(envelope),
            Err(RecvTimeoutError::Timeout) => Err(TransportError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(TransportError::Closed),
        }
    }

    fn try_recv(&self) -> Result<Option<Envelope>, TransportError> {
        match lock(&self.inbox).try_recv() {
            Ok(envelope) => Ok(Some(envelope)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(TransportError::Closed),
        }
    }
}

impl Drop for TcpTransport {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        // Wake the acceptor, blocked in accept().
        let wake = wake_address(self.local_addr);
        let woken = TcpStream::connect_timeout(&wake, Duration::from_secs(1)).is_ok();
        // Closing: errors from shutting down sockets that are already
        // closed carry no information.
        for live in lock(&self.shared.live).values() {
            live.tcp.shutdown(Shutdown::Both).ok();
        }
        for slot in lock(&self.shared.connections).values() {
            if let Some(pooled) = lock(slot).take() {
                pooled.stream.shutdown();
            }
        }
        if woken && let Some(handle) = self.acceptor.take() {
            // The acceptor only returns; a panic in it has nothing to report
            // during drop.
            handle.join().ok();
        }
    }
}

fn wake_address(local: SocketAddr) -> SocketAddr {
    match local.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), local.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), local.port())
        }
        _ => local,
    }
}

#[cfg(test)]
#[path = "tcp_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "signed_tests.rs"]
mod signed_tests;
