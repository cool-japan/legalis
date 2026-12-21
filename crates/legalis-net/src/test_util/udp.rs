//! A UDP sink that collects datagrams (syslog, StatsD, metrics, ...).

use std::fmt;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::io::{ServerThread, wait_until};
use crate::error::NetError;

/// One received datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    from: SocketAddr,
    payload: Vec<u8>,
}

impl Datagram {
    /// The sender's address.
    pub fn from(&self) -> SocketAddr {
        self.from
    }

    /// The payload bytes.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The payload as text (lossy).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.payload).into_owned()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A UDP socket on `127.0.0.1` that records every datagram; stops when
/// dropped.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::test_util::MockUdpSink;
///
/// let sink = MockUdpSink::start()?;
/// let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
/// socket.send_to(b"<14>1 - - - - - - hello", sink.addr())?;
/// let got = sink.wait_for(1, Duration::from_secs(5))?;
/// assert!(got[0].text().ends_with("hello"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct MockUdpSink {
    addr: SocketAddr,
    datagrams: Arc<Mutex<Vec<Datagram>>>,
    _thread: ServerThread,
}

impl fmt::Debug for MockUdpSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockUdpSink")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl MockUdpSink {
    /// Bind `127.0.0.1:0` and start collecting.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created.
    pub fn start() -> Result<Self, NetError> {
        let socket = UdpSocket::bind("127.0.0.1:0")
            .map_err(|e| NetError::io("binding UDP 127.0.0.1:0", e))?;
        let addr = socket
            .local_addr()
            .map_err(|e| NetError::io("reading the local address", e))?;
        socket
            .set_read_timeout(Some(Duration::from_millis(20)))
            .map_err(|e| NetError::io("setting the UDP read timeout", e))?;
        let datagrams = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let datagrams = Arc::clone(&datagrams);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-udp", shutdown, move || {
                let mut buf = vec![0_u8; 65_536];
                while !flag.load(Ordering::SeqCst) {
                    if let Ok((len, from)) = socket.recv_from(&mut buf) {
                        lock(&datagrams).push(Datagram {
                            from,
                            payload: buf[..len].to_vec(),
                        });
                    }
                }
            })?
        };
        Ok(Self {
            addr,
            datagrams,
            _thread: thread,
        })
    }

    /// The bound address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Datagrams received so far.
    pub fn datagrams(&self) -> Vec<Datagram> {
        lock(&self.datagrams).clone()
    }

    /// Wait until at least `count` datagrams have arrived.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for(&self, count: usize, timeout: Duration) -> Result<Vec<Datagram>, NetError> {
        wait_until("mock UDP datagrams", timeout, || {
            let d = lock(&self.datagrams);
            (d.len() >= count).then(|| d.clone())
        })
    }
}
