//! Mock syslog collectors: UDP (on [`super::MockUdpSink`]), and TCP or TLS
//! with octet-counting framing (RFC 6587 §3.4.1, RFC 5425 §4.3).
//!
//! The stream collector can close each connection after a number of
//! frames (to exercise reconnects) or stall (never read, never complete a
//! TLS handshake) to exercise timeouts.

use std::fmt;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::io::{
    Conn, IDLE_TIMEOUT, ServerThread, accept_loop, bind_local, sleep_unless_shutdown, wait_until,
};
use super::pki::TestPki;
use super::udp::MockUdpSink;
use crate::error::NetError;
use crate::tls::TlsOptions;

/// Largest frame the collector accepts.
const MAX_FRAME: usize = 64 * 1024 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One received syslog message (a datagram, or one octet-counted frame).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyslogFrame {
    payload: Vec<u8>,
    tls: bool,
    connection: usize,
}

impl SyslogFrame {
    /// The message bytes (without the length prefix).
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The message as text (lossy).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.payload).into_owned()
    }

    /// Whether it arrived over TLS.
    pub fn tls(&self) -> bool {
        self.tls
    }

    /// The 1-based number of the connection it arrived on (0 for UDP).
    pub fn connection(&self) -> usize {
        self.connection
    }
}

/// Builder for a TCP or TLS [`MockSyslogCollector`].
#[derive(Debug, Clone, Default)]
pub struct MockSyslogCollectorBuilder {
    tls: bool,
    pki: Option<TestPki>,
    close_after: Option<usize>,
    stall: bool,
}

impl MockSyslogCollectorBuilder {
    /// Accept TLS (RFC 5425) instead of plain TCP.
    pub fn tls(mut self) -> Self {
        self.tls = true;
        self
    }

    /// Use `pki` for TLS (default: a freshly generated one).
    pub fn pki(mut self, pki: TestPki) -> Self {
        self.pki = Some(pki);
        self
    }

    /// Close each connection after receiving `frames` frames.
    pub fn close_after_frames(mut self, frames: usize) -> Self {
        self.close_after = Some(frames);
        self
    }

    /// Accept connections but never read from them (and never complete a
    /// TLS handshake).
    pub fn stall(mut self) -> Self {
        self.stall = true;
        self
    }

    /// Start the collector on `127.0.0.1`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created; PKI
    /// errors when TLS is needed.
    pub fn start(mut self) -> Result<MockSyslogCollector, NetError> {
        if self.tls && self.pki.is_none() {
            self.pki = Some(TestPki::generate()?);
        }
        let tls_config = match (&self.pki, self.tls) {
            (Some(pki), true) => Some(pki.server_config(&[])?),
            _ => None,
        };
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(StreamShared::default());
        let shutdown = Arc::new(AtomicBool::new(false));
        let options = Arc::new(self.clone());
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn(
                "legalis-net-mock-syslog",
                Arc::clone(&shutdown),
                move || {
                    let conn_flag = Arc::clone(&flag);
                    accept_loop(&listener, &flag, move |tcp| {
                        let number = shared.connections.fetch_add(1, Ordering::SeqCst) + 1;
                        serve(
                            tcp,
                            number,
                            &options,
                            tls_config.clone(),
                            &shared,
                            &conn_flag,
                        );
                        shared.closed.fetch_add(1, Ordering::SeqCst);
                    });
                },
            )?
        };
        Ok(MockSyslogCollector {
            kind: Kind::Stream {
                addr,
                shared,
                _thread: thread,
            },
            pki: if self.tls { self.pki } else { None },
        })
    }
}

#[derive(Debug, Default)]
struct StreamShared {
    frames: Mutex<Vec<SyslogFrame>>,
    raw: Mutex<Vec<u8>>,
    connections: AtomicUsize,
    closed: AtomicUsize,
    errors: Mutex<Vec<String>>,
}

enum Kind {
    Udp(MockUdpSink),
    Stream {
        addr: SocketAddr,
        shared: Arc<StreamShared>,
        _thread: ServerThread,
    },
}

/// A running mock syslog collector; stops when dropped.
///
/// ```
/// use std::io::Write;
/// use std::time::Duration;
/// use legalis_net::test_util::syslog::MockSyslogCollector;
///
/// let collector = MockSyslogCollector::tcp()?;
/// let mut tcp = std::net::TcpStream::connect(collector.addr())?;
/// tcp.write_all(b"11 <14>1 - - x5 <14>1 ")?;
/// let frames = collector.wait_for(2, Duration::from_secs(5))?;
/// assert_eq!(frames[0].text(), "<14>1 - - x");
/// assert_eq!(frames[1].text(), "<14>1");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct MockSyslogCollector {
    kind: Kind,
    pki: Option<TestPki>,
}

impl fmt::Debug for MockSyslogCollector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockSyslogCollector")
            .field("addr", &self.addr())
            .field("tls", &self.pki.is_some())
            .finish_non_exhaustive()
    }
}

impl MockSyslogCollector {
    /// A UDP collector (RFC 5426): every datagram is one message.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created.
    pub fn udp() -> Result<Self, NetError> {
        Ok(Self {
            kind: Kind::Udp(MockUdpSink::start()?),
            pki: None,
        })
    }

    /// A plain TCP collector with octet-counting framing.
    ///
    /// # Errors
    ///
    /// See [`MockSyslogCollectorBuilder::start`].
    pub fn tcp() -> Result<Self, NetError> {
        Self::builder().start()
    }

    /// A TLS collector (RFC 5425) with a generated test PKI.
    ///
    /// # Errors
    ///
    /// See [`MockSyslogCollectorBuilder::start`].
    pub fn tls() -> Result<Self, NetError> {
        Self::builder().tls().start()
    }

    /// Configure a TCP or TLS collector.
    pub fn builder() -> MockSyslogCollectorBuilder {
        MockSyslogCollectorBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        match &self.kind {
            Kind::Udp(sink) => sink.addr(),
            Kind::Stream { addr, .. } => *addr,
        }
    }

    /// The listening port.
    pub fn port(&self) -> u16 {
        self.addr().port()
    }

    /// Client trust settings for the collector certificate (TLS only).
    pub fn tls_options(&self) -> Option<TlsOptions> {
        self.pki.as_ref().map(TestPki::tls_options)
    }

    /// Messages received so far.
    pub fn messages(&self) -> Vec<SyslogFrame> {
        match &self.kind {
            Kind::Udp(sink) => sink
                .datagrams()
                .into_iter()
                .map(|d| SyslogFrame {
                    payload: d.payload().to_vec(),
                    tls: false,
                    connection: 0,
                })
                .collect(),
            Kind::Stream { shared, .. } => lock(&shared.frames).clone(),
        }
    }

    /// Wait until at least `count` messages have arrived.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for(&self, count: usize, timeout: Duration) -> Result<Vec<SyslogFrame>, NetError> {
        wait_until("mock syslog messages", timeout, || {
            let frames = self.messages();
            (frames.len() >= count).then_some(frames)
        })
    }

    /// Connections accepted so far (0 for UDP).
    pub fn connections(&self) -> usize {
        match &self.kind {
            Kind::Udp(_) => 0,
            Kind::Stream { shared, .. } => shared.connections.load(Ordering::SeqCst),
        }
    }

    /// Wait until at least `count` connections have ended.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`;
    /// [`NetError::NotConfigured`] for a UDP collector.
    pub fn wait_for_closed_connections(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<(), NetError> {
        let Kind::Stream { shared, .. } = &self.kind else {
            return Err(NetError::not_configured("connections on a UDP collector"));
        };
        wait_until("closed mock syslog connections", timeout, || {
            (shared.closed.load(Ordering::SeqCst) >= count).then_some(())
        })
    }

    /// Every byte received on stream connections, framing included, in
    /// arrival order (empty for UDP).
    pub fn raw_stream_bytes(&self) -> Vec<u8> {
        match &self.kind {
            Kind::Udp(_) => Vec::new(),
            Kind::Stream { shared, .. } => lock(&shared.raw).clone(),
        }
    }

    /// Framing or TLS errors seen on stream connections.
    pub fn errors(&self) -> Vec<String> {
        match &self.kind {
            Kind::Udp(_) => Vec::new(),
            Kind::Stream { shared, .. } => lock(&shared.errors).clone(),
        }
    }
}

fn serve(
    tcp: TcpStream,
    number: usize,
    options: &MockSyslogCollectorBuilder,
    tls_config: Option<Arc<rustls::ServerConfig>>,
    shared: &StreamShared,
    shutdown: &AtomicBool,
) {
    if options.stall {
        // Keep the socket open without reading until the server stops.
        sleep_unless_shutdown(IDLE_TIMEOUT, shutdown);
        drop(tcp);
        return;
    }
    let result = receive(tcp, number, options, tls_config, shared, shutdown);
    if let Err(e) = result {
        lock(&shared.errors).push(e);
    }
}

fn receive(
    tcp: TcpStream,
    number: usize,
    options: &MockSyslogCollectorBuilder,
    tls_config: Option<Arc<rustls::ServerConfig>>,
    shared: &StreamShared,
    shutdown: &AtomicBool,
) -> Result<(), String> {
    let mut conn = Conn::new(tcp).map_err(|e| format!("socket setup: {e}"))?;
    if let Some(config) = tls_config {
        conn = conn
            .into_tls(config)
            .map_err(|e| format!("TLS setup: {e}"))?;
        conn.complete_handshake(shutdown)
            .map_err(|e| format!("TLS handshake: {e}"))?;
    }
    let tls = conn.is_tls();
    let mut received = 0_usize;
    loop {
        if options.close_after.is_some_and(|n| received >= n) {
            conn.finish();
            return Ok(());
        }
        // MSG-LEN SP
        let mut digits = Vec::new();
        loop {
            let byte = conn.read_byte(shutdown).map_err(|e| format!("read: {e}"))?;
            match byte {
                None if digits.is_empty() => {
                    conn.finish();
                    return Ok(());
                }
                None => return Err("connection closed inside a frame length".into()),
                Some(b' ') if !digits.is_empty() => break,
                Some(b) if b.is_ascii_digit() && digits.len() < 10 => digits.push(b),
                Some(b) => {
                    conn.finish();
                    return Err(format!("malformed octet-counting frame (byte {b:#04x})"));
                }
            }
        }
        let len: usize = String::from_utf8_lossy(&digits)
            .parse()
            .map_err(|e| format!("frame length: {e}"))?;
        if len == 0 || len > MAX_FRAME {
            conn.finish();
            return Err(format!("unacceptable frame length {len}"));
        }
        let payload = conn
            .read_exact_patient(len, shutdown)
            .map_err(|e| format!("read: {e}"))?;
        {
            let mut raw = lock(&shared.raw);
            raw.extend_from_slice(&digits);
            raw.push(b' ');
            raw.extend_from_slice(&payload);
        }
        lock(&shared.frames).push(SyslogFrame {
            payload,
            tls,
            connection: number,
        });
        received += 1;
    }
}
