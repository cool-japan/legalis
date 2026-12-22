//! Async TCP and TLS connections with deadlines, shared by the line-protocol
//! clients ([`crate::smtp`], [`crate::syslog`], [`crate::memcached`]).
//!
//! Every wait is bounded: connecting, the TLS handshake, and each read or
//! write go through [`deadline`], which turns an elapsed limit into
//! [`NetError::Timeout`] with scope [`TimeoutScope::Operation`].

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use rustls::pki_types::ServerName;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use crate::error::{NetError, TimeoutScope, TransportKind};

/// A client connection, plain or TLS.
#[derive(Debug)]
pub(crate) enum Stream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl Stream {
    pub(crate) fn is_tls(&self) -> bool {
        matches!(self, Self::Tls(_))
    }

    fn tcp(&self) -> &TcpStream {
        match self {
            Self::Plain(tcp) => tcp,
            Self::Tls(tls) => tls.get_ref().0,
        }
    }

    /// The local address of the underlying TCP connection.
    pub(crate) fn local_addr(&self) -> io::Result<std::net::SocketAddr> {
        self.tcp().local_addr()
    }

    /// Whether the peer has closed (or reset) the connection, checked
    /// without blocking. Only for protocols in which the server never
    /// sends application data (syslog): whatever the peer sent is read and
    /// discarded (for TLS: session tickets and alerts are processed, and a
    /// `close_notify` counts as closed).
    ///
    /// A write to a peer that already closed usually succeeds because the
    /// kernel buffers it; only a later write fails. Calling this before
    /// each write detects the closed connection before a message is lost.
    ///
    /// The check reads the socket with a real non-blocking system call.
    /// Tokio's own read readiness is not used, because it is only updated
    /// when the runtime polls its reactor and can be stale.
    pub(crate) fn peer_closed(&mut self) -> bool {
        let mut scratch = [0_u8; 4096];
        // Bounded: each pass consumes data or returns.
        for _ in 0..64 {
            let received = {
                let socket = socket2::SockRef::from(self.tcp());
                let mut reader: &socket2::Socket = &socket;
                std::io::Read::read(&mut reader, &mut scratch)
            };
            let len = match received {
                Ok(0) => return true,
                Ok(len) => len,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return false,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return true,
            };
            if let Self::Tls(tls) = self {
                let (_, conn) = tls.get_mut();
                let mut pending = &scratch[..len];
                while !pending.is_empty() {
                    match conn.read_tls(&mut pending) {
                        Ok(0) | Err(_) => return true,
                        Ok(_) => {}
                    }
                    let Ok(state) = conn.process_new_packets() else {
                        return true;
                    };
                    if state.peer_has_closed() {
                        return true;
                    }
                    let mut discard = [0_u8; 1024];
                    while let Ok(n) = std::io::Read::read(&mut conn.reader(), &mut discard) {
                        if n == 0 {
                            break;
                        }
                    }
                }
            }
        }
        false
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(tcp) => Pin::new(tcp).poll_read(cx, buf),
            Self::Tls(tls) => Pin::new(tls.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(tcp) => Pin::new(tcp).poll_write(cx, buf),
            Self::Tls(tls) => Pin::new(tls.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(tcp) => Pin::new(tcp).poll_flush(cx),
            Self::Tls(tls) => Pin::new(tls.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(tcp) => Pin::new(tcp).poll_shutdown(cx),
            Self::Tls(tls) => Pin::new(tls.as_mut()).poll_shutdown(cx),
        }
    }
}

/// Run `operation` with a limit of `after`; an elapsed limit becomes
/// [`NetError::Timeout`] naming `target` and `step`.
pub(crate) async fn deadline<T>(
    after: Duration,
    target: &str,
    step: &str,
    operation: impl Future<Output = Result<T, NetError>>,
) -> Result<T, NetError> {
    match tokio::time::timeout(after, operation).await {
        Ok(result) => result,
        Err(_) => Err(NetError::Timeout {
            target: format!("{target} ({step})"),
            scope: TimeoutScope::Operation,
            after,
        }),
    }
}

/// A transport error of `kind` for `target`.
pub(crate) fn transport(target: &str, kind: TransportKind, source: io::Error) -> NetError {
    NetError::Transport {
        url: target.to_string(),
        kind,
        source: Box::new(source),
    }
}

/// Connect to `host:port` within `timeout`.
pub(crate) async fn connect(
    host: &str,
    port: u16,
    timeout: Duration,
    target: &str,
) -> Result<TcpStream, NetError> {
    deadline(timeout, target, "connect", async {
        let tcp = TcpStream::connect((host, port))
            .await
            .map_err(|e| transport(target, TransportKind::Connect, e))?;
        let _ = tcp.set_nodelay(true);
        Ok(tcp)
    })
    .await
}

/// Run a TLS client handshake over `tcp`, verifying the certificate for
/// `server_name`, within `timeout`.
pub(crate) async fn start_tls(
    tcp: TcpStream,
    server_name: &str,
    config: Arc<rustls::ClientConfig>,
    timeout: Duration,
    target: &str,
) -> Result<Stream, NetError> {
    let name = ServerName::try_from(server_name.to_string()).map_err(|e| NetError::InvalidUrl {
        url: target.to_string(),
        reason: format!("{server_name:?} is not a valid TLS server name: {e}"),
    })?;
    let post_quantum_required = crate::tls::requires_post_quantum(&config);
    let connector = tokio_rustls::TlsConnector::from(config);
    deadline(timeout, target, "TLS handshake", async {
        let tls = connector.connect(name, tcp).await.map_err(|e| {
            let kind = match crate::http::rustls_error_in_chain(&e) {
                Some(tls) if crate::tls::is_key_exchange_refusal(tls, post_quantum_required) => {
                    TransportKind::KeyExchange
                }
                _ => TransportKind::Tls,
            };
            transport(target, kind, e)
        })?;
        if post_quantum_required {
            // Belt and braces: the configuration offers post-quantum
            // groups only, so rustls cannot have negotiated anything else.
            let group = tls.get_ref().1.negotiated_key_exchange_group();
            if !group.is_some_and(|g| g.name().post_quantum_secure()) {
                return Err(transport(
                    target,
                    TransportKind::KeyExchange,
                    io::Error::other(format!(
                        "post-quantum key exchange required, negotiated {:?}",
                        group.map(|g| g.name())
                    )),
                ));
            }
        }
        Ok(Stream::Tls(Box::new(tls)))
    })
    .await
}

/// Read one line ending in LF from `reader`, without the line ending (a
/// CR before the LF is removed too). `Ok(None)` when the stream ends
/// before any byte; a line longer than `limit` bytes is an
/// [`io::ErrorKind::InvalidData`] error, so a hostile peer cannot make the
/// client buffer without bound.
pub(crate) async fn read_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed in the middle of a line",
            ));
        }
        let (taken, done) = match available.iter().position(|&b| b == b'\n') {
            Some(at) => (at + 1, true),
            None => (available.len(), false),
        };
        if line.len() + taken > limit + 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line longer than {limit} bytes"),
            ));
        }
        line.extend_from_slice(&available[..taken]);
        reader.consume(taken);
        if done {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.len() > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("line longer than {limit} bytes"),
                ));
            }
            return Ok(Some(line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_line_strips_endings_and_limits_length() {
        let mut input: &[u8] = b"one\r\ntwo\nthree";
        assert_eq!(
            read_line(&mut input, 10).await.ok().flatten(),
            Some(b"one".to_vec())
        );
        assert_eq!(
            read_line(&mut input, 10).await.ok().flatten(),
            Some(b"two".to_vec())
        );
        let err = read_line(&mut input, 10).await.err().map(|e| e.kind());
        assert_eq!(err, Some(io::ErrorKind::UnexpectedEof));

        let mut long: &[u8] = b"abcdefghijkl\r\n";
        let err = read_line(&mut long, 4).await.err().map(|e| e.kind());
        assert_eq!(err, Some(io::ErrorKind::InvalidData));

        let mut empty: &[u8] = b"";
        assert!(matches!(read_line(&mut empty, 4).await, Ok(None)));
    }

    #[tokio::test]
    async fn deadline_reports_the_step() {
        let result: Result<(), NetError> =
            deadline(Duration::from_millis(1), "smtp://h:25", "greeting", async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(())
            })
            .await;
        match result {
            Err(NetError::Timeout { target, scope, .. }) => {
                assert_eq!(target, "smtp://h:25 (greeting)");
                assert_eq!(scope, TimeoutScope::Operation);
            }
            other => panic!("expected a timeout, got {other:?}"),
        }
    }
}
