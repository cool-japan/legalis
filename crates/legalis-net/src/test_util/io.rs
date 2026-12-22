//! Blocking socket plumbing shared by the mock servers: an accept loop that
//! stops on drop, a plain-or-TLS stream, and reads that give up at a
//! deadline or on shutdown.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::error::NetError;

/// How long a connection may stay idle (no byte received) before the mock
/// server gives up on it.
pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// Granularity at which blocked threads re-check the shutdown flag.
pub(crate) const POLL: Duration = Duration::from_millis(5);
/// Socket read timeout used to interleave shutdown checks with reads.
const READ_SLICE: Duration = Duration::from_millis(100);
/// Largest single read of a request body (header lines are read bytewise so
/// that nothing past the header is consumed).
const BODY_BLOCK: usize = 64 * 1024;

/// The background thread of a mock server; dropping it stops the thread.
#[derive(Debug)]
pub(crate) struct ServerThread {
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ServerThread {
    pub(crate) fn spawn(
        name: &str,
        shutdown: Arc<AtomicBool>,
        body: impl FnOnce() + Send + 'static,
    ) -> Result<Self, NetError> {
        let handle = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(body)
            .map_err(|e| NetError::io("spawning a mock server thread", e))?;
        Ok(Self {
            shutdown,
            handle: Some(handle),
        })
    }
}

impl Drop for ServerThread {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            // The thread polls the flag every few milliseconds.
            let _ = handle.join();
        }
    }
}

/// Bind `127.0.0.1:0` for a TCP mock server.
pub(crate) fn bind_local() -> Result<(TcpListener, SocketAddr), NetError> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| NetError::io("binding 127.0.0.1:0", e))?;
    let addr = listener
        .local_addr()
        .map_err(|e| NetError::io("reading the local address", e))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| NetError::io("making the listener non-blocking", e))?;
    Ok((listener, addr))
}

/// Accept connections until `shutdown` is set, handing each to `handle` on
/// its own thread.
pub(crate) fn accept_loop(
    listener: &TcpListener,
    shutdown: &AtomicBool,
    handle: impl Fn(TcpStream) + Send + Sync + 'static,
) {
    let handle = Arc::new(handle);
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((tcp, _)) => {
                // Accepted sockets may inherit O_NONBLOCK (macOS).
                if tcp.set_nonblocking(false).is_err() {
                    continue;
                }
                let handle = Arc::clone(&handle);
                let _ = std::thread::Builder::new()
                    .name("legalis-net-mock-conn".to_string())
                    .spawn(move || handle(tcp));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(POLL),
            Err(_) => std::thread::sleep(POLL),
        }
    }
}

/// A server-side connection, plain or TLS.
#[derive(Debug)]
pub(crate) enum Conn {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ServerConnection, TcpStream>>),
}

impl Conn {
    pub(crate) fn new(tcp: TcpStream) -> io::Result<Self> {
        tcp.set_read_timeout(Some(READ_SLICE))?;
        tcp.set_write_timeout(Some(IDLE_TIMEOUT))?;
        Ok(Self::Plain(tcp))
    }

    pub(crate) fn tcp(&self) -> &TcpStream {
        match self {
            Self::Plain(tcp) => tcp,
            Self::Tls(tls) => &tls.sock,
        }
    }

    /// Switch a plain connection to TLS (the handshake runs on first use).
    pub(crate) fn into_tls(self, config: Arc<rustls::ServerConfig>) -> io::Result<Self> {
        match self {
            Self::Plain(tcp) => {
                let conn = rustls::ServerConnection::new(config).map_err(io::Error::other)?;
                Ok(Self::Tls(Box::new(rustls::StreamOwned::new(conn, tcp))))
            }
            tls @ Self::Tls(_) => Ok(tls),
        }
    }

    pub(crate) fn is_tls(&self) -> bool {
        matches!(self, Self::Tls(_))
    }

    /// The negotiated key-exchange group of a TLS connection.
    pub(crate) fn key_exchange_group(&self) -> Option<rustls::NamedGroup> {
        match self {
            Self::Plain(_) => None,
            Self::Tls(tls) => tls.conn.negotiated_key_exchange_group().map(|g| g.name()),
        }
    }

    /// The client's verified end-entity certificate (DER), if it sent one.
    pub(crate) fn client_certificate(&self) -> Option<Vec<u8>> {
        match self {
            Self::Plain(_) => None,
            Self::Tls(tls) => tls
                .conn
                .peer_certificates()
                .and_then(|chain| chain.first())
                .map(|cert| cert.as_ref().to_vec()),
        }
    }

    /// Drive a pending TLS handshake to completion, so handshake failures
    /// are reported as such.
    pub(crate) fn complete_handshake(&mut self, shutdown: &AtomicBool) -> io::Result<()> {
        let Self::Tls(tls) = self else {
            return Ok(());
        };
        let deadline = Instant::now() + IDLE_TIMEOUT;
        while tls.conn.is_handshaking() {
            match tls.conn.complete_io(&mut tls.sock) {
                Ok(_) => {}
                Err(e) if is_retry(&e) => {
                    if shutdown.load(Ordering::SeqCst) || Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "handshake stalled"));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Reset the connection (TCP RST): linger zero, then close.
    pub(crate) fn reset(self) {
        let _ = socket2::SockRef::from(self.tcp()).set_linger(Some(Duration::ZERO));
        drop(self);
    }

    /// Send TLS close_notify where applicable, flush and close.
    pub(crate) fn finish(mut self) {
        if let Self::Tls(tls) = &mut self {
            tls.conn.send_close_notify();
        }
        let _ = self.flush();
        let _ = self.tcp().shutdown(std::net::Shutdown::Write);
    }

    /// Read one byte, waiting up to [`IDLE_TIMEOUT`]; `Ok(None)` at end of
    /// stream.
    pub(crate) fn read_byte(&mut self, shutdown: &AtomicBool) -> io::Result<Option<u8>> {
        let deadline = Instant::now() + IDLE_TIMEOUT;
        let mut byte = [0_u8; 1];
        loop {
            match self.read(&mut byte) {
                Ok(0) => return Ok(None),
                Ok(_) => return Ok(Some(byte[0])),
                Err(e) if is_retry(&e) => {
                    if shutdown.load(Ordering::SeqCst) {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "server stopped"));
                    }
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "idle timeout"));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    /// Read a line terminated by LF (a preceding CR is removed); `Ok(None)`
    /// at end of stream before any byte.
    pub(crate) fn read_line(
        &mut self,
        shutdown: &AtomicBool,
        limit: usize,
    ) -> io::Result<Option<Vec<u8>>> {
        let mut line = Vec::new();
        loop {
            match self.read_byte(shutdown)? {
                None if line.is_empty() => return Ok(None),
                None => return Ok(Some(line)),
                Some(b'\n') => {
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(Some(line));
                }
                Some(b) => {
                    line.push(b);
                    if line.len() > limit {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
                    }
                }
            }
        }
    }

    /// Read exactly `len` bytes, in blocks of up to [`BODY_BLOCK`] bytes and
    /// never past `len` (whatever follows stays unread for the next request).
    /// Each block waits up to [`IDLE_TIMEOUT`] for data and re-checks the
    /// shutdown flag between socket read slices, like [`Self::read_byte`].
    pub(crate) fn read_exact_patient(
        &mut self,
        len: usize,
        shutdown: &AtomicBool,
    ) -> io::Result<Vec<u8>> {
        let mut out = vec![0_u8; len.min(BODY_BLOCK)];
        let mut filled = 0;
        while filled < len {
            let want = (len - filled).min(BODY_BLOCK);
            if out.len() < filled + want {
                out.resize(filled + want, 0);
            }
            let deadline = Instant::now() + IDLE_TIMEOUT;
            loop {
                match self.read(&mut out[filled..filled + want]) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "connection closed inside a body",
                        ));
                    }
                    Ok(n) => {
                        filled += n;
                        break;
                    }
                    Err(e) if is_retry(&e) => {
                        if shutdown.load(Ordering::SeqCst) {
                            return Err(io::Error::new(
                                io::ErrorKind::Interrupted,
                                "server stopped",
                            ));
                        }
                        if Instant::now() >= deadline {
                            return Err(io::Error::new(io::ErrorKind::TimedOut, "idle timeout"));
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "connection closed inside a body",
                        ));
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        out.truncate(filled);
        Ok(out)
    }
}

fn is_retry(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(tcp) => tcp.read(buf),
            Self::Tls(tls) => tls.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(tcp) => tcp.write(buf),
            Self::Tls(tls) => tls.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(tcp) => tcp.flush(),
            Self::Tls(tls) => tls.flush(),
        }
    }
}

/// Sleep for `duration`, waking early when `shutdown` is set.
pub(crate) fn sleep_unless_shutdown(duration: Duration, shutdown: &AtomicBool) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline && !shutdown.load(Ordering::SeqCst) {
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
}

/// Poll `ready` until it returns `Some` or `timeout` passes.
pub(crate) fn wait_until<T>(
    what: &str,
    timeout: Duration,
    mut ready: impl FnMut() -> Option<T>,
) -> Result<T, NetError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = ready() {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(NetError::Timeout {
                target: what.to_string(),
                scope: crate::error::TimeoutScope::Wait,
                after: timeout,
            });
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A connected pair: the client end and the server end as a [`Conn`].
    fn pair() -> (TcpStream, Conn) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        server.set_nonblocking(false).unwrap();
        (client, Conn::new(server).unwrap())
    }

    fn body(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn large_bodies_are_read_in_blocks_without_over_reading() {
        // 8 MiB: one syscall and one clock read per byte took several
        // seconds in an unoptimised build (the blob client's 5 MiB parts
        // hit their 5 s attempt timeout); block reads take milliseconds.
        const LEN: usize = 8 << 20;
        let (mut client, mut conn) = pair();
        let writer = std::thread::spawn(move || {
            client.write_all(b"HEAD\r\n").unwrap();
            client.write_all(&body(LEN)).unwrap();
            client.write_all(b"TAIL\r\n").unwrap();
            client
        });
        let shutdown = AtomicBool::new(false);
        let started = Instant::now();
        assert_eq!(conn.read_line(&shutdown, 64).unwrap().unwrap(), b"HEAD");
        let got = conn.read_exact_patient(LEN, &shutdown).unwrap();
        let elapsed = started.elapsed();
        assert!(got == body(LEN), "body differs");
        // The body read stops exactly at its length: the next line is intact.
        assert_eq!(conn.read_line(&shutdown, 64).unwrap().unwrap(), b"TAIL");
        assert!(
            elapsed < Duration::from_secs(10),
            "reading 8 MiB took {elapsed:?}"
        );
        drop(writer.join().unwrap());
    }

    #[test]
    fn slow_bodies_survive_pauses_and_eof_inside_a_body_is_an_error() {
        let (mut client, mut conn) = pair();
        let writer = std::thread::spawn(move || {
            for chunk in body(1000).chunks(300) {
                client.write_all(chunk).unwrap();
                // Longer than the socket read slice: the reader must retry.
                std::thread::sleep(READ_SLICE + Duration::from_millis(50));
            }
            client.write_all(b"xyz").unwrap();
            // Closing here leaves a 10-byte body 3 bytes short.
        });
        let shutdown = AtomicBool::new(false);
        assert!(conn.read_exact_patient(1000, &shutdown).unwrap() == body(1000));
        writer.join().unwrap();
        let err = conn.read_exact_patient(10, &shutdown).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_zero_length_body_reads_nothing() {
        let (_client, mut conn) = pair();
        let shutdown = AtomicBool::new(false);
        assert!(conn.read_exact_patient(0, &shutdown).unwrap().is_empty());
    }
}
