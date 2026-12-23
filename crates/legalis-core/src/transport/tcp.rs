//! TCP transport with length-prefixed frames (see the `frame` wire format
//! in the [module documentation of `transport`](super)), optionally over
//! TLS (cargo feature `transport-tls`).
//!
//! A [`TcpTransport`] listens on one address and keeps one outgoing
//! connection per peer, set up on first use: TCP connect within
//! [`TcpConfig::connect_timeout`], the TLS handshake when configured, then
//! a HELLO / HELLO_ACK exchange in which the reached peer must announce the
//! name it was registered under. Each message is one DATA frame answered by
//! ACK (accepted into the peer's inbox) or NACK (inbox full, too large,
//! closing) within [`TcpConfig::ack_timeout`]; sends to one peer are
//! serialised. A connection that the peer closed while idle is detected
//! before reuse and replaced.
//!
//! Incoming connections are served by one thread each, at most
//! [`TcpConfig::max_connections`] at a time (further connections are closed
//! at once). A connection that sends nothing for
//! [`TcpConfig::idle_timeout`] is closed. Every frame length is checked
//! against [`TcpConfig::max_payload`] before the body is read.
//!
//! Errors raised while a connection is being set up (before any DATA was
//! written), [`TransportError::Unreachable`] and
//! [`TransportError::Protocol`], mean the message was not delivered.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::frame::{
    DATA_OVERHEAD, Frame, FrameError, NackReason, VERSION, read_frame, write_data, write_frame,
};
use super::{Envelope, MAX_PEER_ID_LEN, PeerId, Transport, TransportError};

/// The ALPN protocol identifier offered and expected over TLS.
pub const TRANSPORT_ALPN: &[u8] = b"legalis-transport/1";

/// Largest HELLO / HELLO_ACK / ACK / NACK body: kind, magic, version, name
/// length and name.
const CONTROL_FRAME_LIMIT: usize = 1 + 4 + 1 + 1 + MAX_PEER_ID_LEN;

/// Settings of a [`TcpTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpConfig {
    /// Largest payload sent or accepted. Default 1 MiB: far above a
    /// serialised statute or a synchronisation batch, and the most a peer
    /// can make this node allocate per connection.
    pub max_payload: usize,
    /// Time allowed to establish a TCP connection. Default 5 s.
    pub connect_timeout: Duration,
    /// Time allowed for each read or write once a frame is under way, and
    /// for the handshakes. Default 10 s.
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

    /// Largest DATA frame body accepted: kind, sequence and payload.
    fn frame_limit(&self) -> usize {
        self.max_payload + DATA_OVERHEAD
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
    /// `server_name` (a DNS name or an IP address).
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
/// side is a rustls server configuration with this node's certificate.
/// legalis-net builds no server configurations, so the caller supplies one
/// built on [`legalis_net::crypto_provider`]; it should offer
/// [`TRANSPORT_ALPN`].
#[cfg(feature = "transport-tls")]
#[derive(Clone)]
pub struct TlsSettings {
    client: Arc<legalis_net::rustls::ClientConfig>,
    server: Arc<legalis_net::rustls::ServerConfig>,
}

#[cfg(feature = "transport-tls")]
impl std::fmt::Debug for TlsSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsSettings").finish_non_exhaustive()
    }
}

#[cfg(feature = "transport-tls")]
impl TlsSettings {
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
        let client = client
            .client_config(&[TRANSPORT_ALPN])
            .map_err(|e| TransportError::Configuration(e.to_string()))?;
        Ok(Self {
            client: Arc::new(client),
            server,
        })
    }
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

type Slot = Arc<Mutex<Option<Stream>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every critical section leaves its data consistent (single map
    // operations, or replacing a connection), so a poisoned lock is safe to
    // reuse.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Shared {
    local: PeerId,
    config: TcpConfig,
    peers: Mutex<BTreeMap<PeerId, PeerAddress>>,
    connections: Mutex<BTreeMap<PeerId, Slot>>,
    shutdown: AtomicBool,
    active: AtomicUsize,
    live: Mutex<BTreeMap<u64, TcpStream>>,
    next_connection: AtomicU64,
    next_seq: AtomicU64,
    inbox: SyncSender<Envelope>,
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
            .finish_non_exhaustive()
    }
}

impl TcpTransport {
    /// Listens on `listen` (port 0 picks a free port) over plain TCP.
    ///
    /// # Errors
    ///
    /// [`TransportError::Configuration`] for invalid settings,
    /// [`TransportError::Io`] if the address cannot be bound.
    pub fn bind(
        local: PeerId,
        listen: SocketAddr,
        config: TcpConfig,
    ) -> Result<Self, TransportError> {
        Self::start(
            local,
            listen,
            config,
            #[cfg(feature = "transport-tls")]
            None,
        )
    }

    /// Listens on `listen` over TLS (feature `transport-tls`).
    ///
    /// # Errors
    ///
    /// As for [`TcpTransport::bind`].
    #[cfg(feature = "transport-tls")]
    pub fn bind_tls(
        local: PeerId,
        listen: SocketAddr,
        config: TcpConfig,
        tls: TlsSettings,
    ) -> Result<Self, TransportError> {
        Self::start(local, listen, config, Some(tls))
    }

    fn start(
        local: PeerId,
        listen: SocketAddr,
        config: TcpConfig,
        #[cfg(feature = "transport-tls")] tls: Option<TlsSettings>,
    ) -> Result<Self, TransportError> {
        config.validate()?;
        let listener = TcpListener::bind(listen).map_err(|e| TransportError::Io(e.to_string()))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| TransportError::Io(e.to_string()))?;
        let (sender, receiver) = mpsc::sync_channel(config.inbox_capacity.max(1));
        let shared = Arc::new(Shared {
            local,
            config,
            peers: Mutex::new(BTreeMap::new()),
            connections: Mutex::new(BTreeMap::new()),
            shutdown: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            live: Mutex::new(BTreeMap::new()),
            next_connection: AtomicU64::new(0),
            next_seq: AtomicU64::new(1),
            inbox: sender,
            #[cfg(feature = "transport-tls")]
            tls,
        });
        let acceptor_shared = Arc::clone(&shared);
        let acceptor = thread::Builder::new()
            .name("legalis-transport-accept".to_string())
            .spawn(move || accept_loop(&listener, &acceptor_shared))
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

    /// Registers (or replaces) the address of `peer`.
    ///
    /// # Errors
    ///
    /// [`TransportError::Configuration`] if the address does not match
    /// the transport: a TLS transport needs a TLS server name, a plain one
    /// must not have one.
    pub fn add_peer(&self, peer: PeerId, address: PeerAddress) -> Result<(), TransportError> {
        match (self.shared.uses_tls(), address.server_name.is_some()) {
            (true, false) => {
                return Err(TransportError::Configuration(format!(
                    "TLS transport needs a server name for peer {peer}"
                )));
            }
            (false, true) => {
                return Err(TransportError::Configuration(format!(
                    "plain transport given a TLS address for peer {peer}"
                )));
            }
            _ => {}
        }
        lock(&self.shared.connections).remove(&peer);
        lock(&self.shared.peers).insert(peer, address);
        Ok(())
    }

    /// Forgets `peer` and closes the connection to it.
    pub fn remove_peer(&self, peer: &PeerId) {
        lock(&self.shared.peers).remove(peer);
        if let Some(slot) = lock(&self.shared.connections).remove(peer)
            && let Some(stream) = lock(&slot).take()
        {
            // The connection is being discarded; a failure to shut it down
            // leaves nothing to clean up.
            stream.tcp().shutdown(Shutdown::Both).ok();
        }
    }

    fn connect(&self, to: &PeerId, address: &PeerAddress) -> Result<Stream, TransportError> {
        let config = &self.shared.config;
        let unreachable = |reason: String| TransportError::Unreachable {
            peer: to.to_string(),
            reason,
        };
        let tcp = TcpStream::connect_timeout(&address.addr, config.connect_timeout)
            .map_err(|e| unreachable(e.to_string()))?;
        tcp.set_nodelay(true)
            .and_then(|()| tcp.set_read_timeout(Some(config.io_timeout)))
            .and_then(|()| tcp.set_write_timeout(Some(config.io_timeout)))
            .map_err(|e| unreachable(e.to_string()))?;
        let mut stream = self.wrap_client(tcp, to, address)?;
        write_frame(
            &mut stream,
            &Frame::Hello {
                version: VERSION,
                peer: self.shared.local.clone(),
            },
        )
        .map_err(|e| unreachable(e.to_string()))?;
        match read_frame(&mut stream, CONTROL_FRAME_LIMIT, &mut || {}) {
            Ok(Frame::HelloAck { peer }) if peer == *to => Ok(stream),
            Ok(Frame::HelloAck { peer }) => Err(TransportError::Protocol {
                peer: to.to_string(),
                reason: format!("{} answers as {peer}", address.addr),
            }),
            Ok(other) => Err(TransportError::Protocol {
                peer: to.to_string(),
                reason: format!("expected HELLO_ACK, got {other:?}"),
            }),
            Err(err) => Err(unreachable(err.to_string())),
        }
    }

    fn wrap_client(
        &self,
        tcp: TcpStream,
        to: &PeerId,
        address: &PeerAddress,
    ) -> Result<Stream, TransportError> {
        #[cfg(feature = "transport-tls")]
        if let (Some(tls), Some(name)) = (&self.shared.tls, &address.server_name) {
            let server_name = legalis_net::rustls::pki_types::ServerName::try_from(name.clone())
                .map_err(|e| TransportError::Configuration(format!("server name {name}: {e}")))?;
            let connection =
                legalis_net::rustls::ClientConnection::new(Arc::clone(&tls.client), server_name)
                    .map_err(|e| TransportError::Unreachable {
                        peer: to.to_string(),
                        reason: e.to_string(),
                    })?;
            return Ok(Stream::TlsClient(Box::new(
                legalis_net::rustls::StreamOwned::new(connection, tcp),
            )));
        }
        let _ = (to, address);
        Ok(Stream::Plain(tcp))
    }

    fn exchange(&self, to: &PeerId, stream: &mut Stream, payload: &[u8]) -> Exchange {
        let config = &self.shared.config;
        let unknown = |reason: String| {
            Exchange::Drop(TransportError::OutcomeUnknown {
                peer: to.to_string(),
                reason,
            })
        };
        let tcp = stream.tcp();
        if let Err(err) = tcp
            .set_write_timeout(Some(config.io_timeout))
            .and_then(|()| tcp.set_read_timeout(Some(config.ack_timeout)))
        {
            return Exchange::Drop(TransportError::Unreachable {
                peer: to.to_string(),
                reason: err.to_string(),
            });
        }
        let seq = self.shared.next_seq.fetch_add(1, Ordering::SeqCst);
        if let Err(err) = write_data(stream, seq, payload) {
            return unknown(format!("sending failed: {err}"));
        }
        match read_frame(stream, CONTROL_FRAME_LIMIT, &mut || {}) {
            Ok(Frame::Ack { seq: acked }) if acked == seq => Exchange::Delivered,
            Ok(Frame::Nack {
                seq: nacked,
                reason,
            }) if nacked == seq || reason == NackReason::TooLarge => match reason {
                NackReason::InboxFull => Exchange::Keep(TransportError::InboxFull {
                    peer: to.to_string(),
                }),
                NackReason::TooLarge => Exchange::Drop(TransportError::Rejected {
                    peer: to.to_string(),
                    reason: "message larger than the peer accepts".to_string(),
                }),
                NackReason::Closing => Exchange::Drop(TransportError::Rejected {
                    peer: to.to_string(),
                    reason: "peer is shutting down".to_string(),
                }),
            },
            Ok(other) => unknown(format!("unexpected answer {other:?}")),
            Err(err) => unknown(format!("no acknowledgement: {err}")),
        }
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
        let address = lock(&self.shared.peers)
            .get(to)
            .cloned()
            .ok_or_else(|| TransportError::UnknownPeer(to.to_string()))?;
        let slot = Arc::clone(
            lock(&self.shared.connections)
                .entry(to.clone())
                .or_insert_with(|| Arc::new(Mutex::new(None))),
        );
        let mut connection = lock(&slot);
        if connection.as_ref().is_some_and(Stream::is_stale) {
            *connection = None;
        }
        let mut stream = match connection.take() {
            Some(stream) => stream,
            None => self.connect(to, &address)?,
        };
        match self.exchange(to, &mut stream, payload) {
            Exchange::Delivered => {
                *connection = Some(stream);
                Ok(())
            }
            Exchange::Keep(err) => {
                *connection = Some(stream);
                Err(err)
            }
            Exchange::Drop(err) => {
                // Discarded after a failure; nothing to report if the
                // shutdown fails too.
                stream.tcp().shutdown(Shutdown::Both).ok();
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
        for stream in lock(&self.shared.live).values() {
            stream.shutdown(Shutdown::Both).ok();
        }
        for slot in lock(&self.shared.connections).values() {
            if let Some(stream) = lock(slot).take() {
                stream.tcp().shutdown(Shutdown::Both).ok();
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

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>) {
    loop {
        let accepted = listener.accept();
        if shared.shutdown.load(Ordering::SeqCst) {
            return;
        }
        match accepted {
            Ok((tcp, _)) => {
                if shared.active.fetch_add(1, Ordering::SeqCst) >= shared.config.max_connections {
                    shared.active.fetch_sub(1, Ordering::SeqCst);
                    // Over the limit: refuse by closing.
                    tcp.shutdown(Shutdown::Both).ok();
                    continue;
                }
                let worker = Arc::clone(shared);
                let spawned = thread::Builder::new()
                    .name("legalis-transport-conn".to_string())
                    .spawn(move || {
                        serve(tcp, &worker);
                        worker.active.fetch_sub(1, Ordering::SeqCst);
                    });
                if spawned.is_err() {
                    // The closure (and the socket) was dropped unrun.
                    shared.active.fetch_sub(1, Ordering::SeqCst);
                }
            }
            // Transient accept failures (descriptor exhaustion, aborted
            // handshakes): back off briefly instead of spinning.
            Err(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Removes a served connection from the live set when it ends.
struct LiveGuard<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for LiveGuard<'_> {
    fn drop(&mut self) {
        lock(&self.shared.live).remove(&self.id);
    }
}

fn wrap_server(tcp: TcpStream, shared: &Shared) -> Option<Stream> {
    #[cfg(feature = "transport-tls")]
    if let Some(tls) = &shared.tls {
        let connection =
            legalis_net::rustls::ServerConnection::new(Arc::clone(&tls.server)).ok()?;
        return Some(Stream::TlsServer(Box::new(
            legalis_net::rustls::StreamOwned::new(connection, tcp),
        )));
    }
    let _ = shared;
    Some(Stream::Plain(tcp))
}

fn serve(tcp: TcpStream, shared: &Shared) {
    let id = shared.next_connection.fetch_add(1, Ordering::SeqCst);
    let Ok(control) = tcp.try_clone() else {
        return;
    };
    if let Ok(clone) = tcp.try_clone() {
        lock(&shared.live).insert(id, clone);
    }
    let _guard = LiveGuard { shared, id };
    if shared.shutdown.load(Ordering::SeqCst) {
        return;
    }
    let config = &shared.config;
    if tcp
        .set_nodelay(true)
        .and_then(|()| tcp.set_read_timeout(Some(config.io_timeout)))
        .and_then(|()| tcp.set_write_timeout(Some(config.io_timeout)))
        .is_err()
    {
        return;
    }
    let Some(mut stream) = wrap_server(tcp, shared) else {
        return;
    };
    let peer = match read_frame(&mut stream, CONTROL_FRAME_LIMIT, &mut || {}) {
        Ok(Frame::Hello {
            version: VERSION,
            peer,
        }) => peer,
        _ => return,
    };
    if write_frame(
        &mut stream,
        &Frame::HelloAck {
            peer: shared.local.clone(),
        },
    )
    .is_err()
    {
        return;
    }
    let limit = config.frame_limit();
    loop {
        if shared.shutdown.load(Ordering::SeqCst)
            || control.set_read_timeout(Some(config.idle_timeout)).is_err()
        {
            return;
        }
        let mut switch_to_io_timeout = || {
            // If this fails the idle timeout stays in force, which still
            // bounds the read.
            control.set_read_timeout(Some(config.io_timeout)).ok();
        };
        let reply = match read_frame(&mut stream, limit, &mut switch_to_io_timeout) {
            Ok(Frame::Data { seq, payload }) => {
                let reason = if shared.shutdown.load(Ordering::SeqCst) {
                    Some(NackReason::Closing)
                } else {
                    match shared.inbox.try_send(Envelope {
                        from: peer.clone(),
                        payload,
                    }) {
                        Ok(()) => None,
                        Err(TrySendError::Full(_)) => Some(NackReason::InboxFull),
                        Err(TrySendError::Disconnected(_)) => Some(NackReason::Closing),
                    }
                };
                match reason {
                    None => Frame::Ack { seq },
                    Some(reason) => Frame::Nack { seq, reason },
                }
            }
            Err(FrameError::TooLarge { length, .. }) => {
                let nack = Frame::Nack {
                    seq: 0,
                    reason: NackReason::TooLarge,
                };
                if write_frame(&mut stream, &nack).is_ok() {
                    // Read and drop the announced body (bounded by its
                    // length and the I/O timeout) so that closing does not
                    // reset the connection before the sender reads the NACK.
                    switch_to_io_timeout();
                    let mut body = (&mut stream).take(length as u64);
                    io::copy(&mut body, &mut io::sink()).ok();
                }
                return;
            }
            _ => return,
        };
        if write_frame(&mut stream, &reply).is_err() {
            return;
        }
    }
}

#[cfg(test)]
#[path = "tcp_tests.rs"]
mod tests;
