//! The syslog client: UDP (RFC 5426), TCP with octet-counting framing
//! (RFC 6587 §3.4.1) and TLS (RFC 5425).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;
use tokio::sync::Mutex;

use super::error::SyslogError;
use super::message::{Defaults, SyslogMessage, header_field};
use crate::error::{NetError, TransportKind};
use crate::http::{Clock, SystemClock};
use crate::stream::{Stream, connect, deadline, start_tls, transport};
use crate::tls::TlsOptions;

/// The syslog UDP port (RFC 5426).
pub const UDP_PORT: u16 = 514;
/// The syslog-over-TLS port (RFC 5425).
pub const TLS_PORT: u16 = 6514;
/// Default size limit for UDP: RFC 5426 §3.2 says senders should not
/// exceed what every receiver must accept (2048 octets is the SHOULD).
pub const DEFAULT_UDP_MAX_MESSAGE: usize = 2048;
/// Default size limit for TCP and TLS: RFC 5425 §4.3.1 says receivers
/// should support 8192 octets.
pub const DEFAULT_STREAM_MAX_MESSAGE: usize = 8192;
/// The largest payload of a UDP datagram over IPv4.
const UDP_HARD_LIMIT: usize = 65_507;

/// Limits for connecting, the TLS handshake and each write.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::syslog::SyslogTimeouts;
///
/// let t = SyslogTimeouts::new().write(Duration::from_secs(2));
/// assert_eq!(t.write_timeout(), Duration::from_secs(2));
/// assert_eq!(t.connect_timeout(), Duration::from_secs(10));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SyslogTimeouts {
    connect: Duration,
    tls_handshake: Duration,
    write: Duration,
}

impl Default for SyslogTimeouts {
    fn default() -> Self {
        Self::new()
    }
}

impl SyslogTimeouts {
    /// 10 s to connect, 10 s for the handshake, 5 s per write.
    pub fn new() -> Self {
        Self {
            connect: Duration::from_secs(10),
            tls_handshake: Duration::from_secs(10),
            write: Duration::from_secs(5),
        }
    }

    /// The same limit everywhere.
    pub fn uniform(limit: Duration) -> Self {
        Self {
            connect: limit,
            tls_handshake: limit,
            write: limit,
        }
    }

    /// Limit for connecting.
    pub fn connect(mut self, limit: Duration) -> Self {
        self.connect = limit;
        self
    }

    /// Limit for the TLS handshake.
    pub fn tls_handshake(mut self, limit: Duration) -> Self {
        self.tls_handshake = limit;
        self
    }

    /// Limit for writing one message.
    pub fn write(mut self, limit: Duration) -> Self {
        self.write = limit;
        self
    }

    /// The connect limit.
    pub fn connect_timeout(&self) -> Duration {
        self.connect
    }

    /// The handshake limit.
    pub fn tls_handshake_timeout(&self) -> Duration {
        self.tls_handshake
    }

    /// The write limit.
    pub fn write_timeout(&self) -> Duration {
        self.write
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Udp,
    Tcp,
    Tls,
}

impl Transport {
    fn scheme(self) -> &'static str {
        match self {
            Self::Udp => "syslog+udp",
            Self::Tcp => "syslog+tcp",
            Self::Tls => "syslog+tls",
        }
    }
}

/// Builder for [`SyslogClient`]; start with [`SyslogClient::udp`],
/// [`SyslogClient::tcp`] or [`SyslogClient::tls`].
#[derive(Clone)]
pub struct SyslogClientBuilder {
    host: String,
    port: u16,
    transport: Transport,
    tls_options: Option<TlsOptions>,
    server_name: Option<String>,
    defaults: Defaults,
    clock: Arc<dyn Clock>,
    timeouts: SyslogTimeouts,
    max_message_size: Option<usize>,
}

impl fmt::Debug for SyslogClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyslogClientBuilder")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

impl SyslogClientBuilder {
    /// HOSTNAME for messages that do not set one (default: `-`).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] for invalid characters or length.
    pub fn hostname(mut self, hostname: &str) -> Result<Self, NetError> {
        self.defaults.hostname = Some(header_field("HOSTNAME", hostname, 255)?);
        Ok(self)
    }

    /// APP-NAME for messages that do not set one (default: `-`).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] for invalid characters or length.
    pub fn app_name(mut self, app_name: &str) -> Result<Self, NetError> {
        self.defaults.app_name = Some(header_field("APP-NAME", app_name, 48)?);
        Ok(self)
    }

    /// PROCID for messages that do not set one (default: the id of this
    /// process).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] for invalid characters or length.
    pub fn procid(mut self, procid: &str) -> Result<Self, NetError> {
        self.defaults.procid = Some(header_field("PROCID", procid, 128)?);
        Ok(self)
    }

    /// The clock that timestamps messages without an explicit timestamp.
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Connect, handshake and write limits.
    pub fn timeouts(mut self, timeouts: SyslogTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Refuse messages larger than `bytes` (default
    /// [`DEFAULT_UDP_MAX_MESSAGE`] for UDP, [`DEFAULT_STREAM_MAX_MESSAGE`]
    /// otherwise). Messages are never truncated.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.max_message_size = Some(bytes);
        self
    }

    /// The name the server certificate must match (TLS only; default: the
    /// host).
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// Build the client. No connection is made until the first message.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty host,
    /// [`NetError::InvalidRequest`] for a UDP size limit above 65507 bytes,
    /// and the errors of [`TlsOptions::client_config`].
    pub fn build(self) -> Result<SyslogClient, NetError> {
        if self.host.trim().is_empty() {
            return Err(NetError::not_configured("syslog collector host"));
        }
        let max_message_size = self.max_message_size.unwrap_or(match self.transport {
            Transport::Udp => DEFAULT_UDP_MAX_MESSAGE,
            _ => DEFAULT_STREAM_MAX_MESSAGE,
        });
        if self.transport == Transport::Udp && max_message_size > UDP_HARD_LIMIT {
            return Err(NetError::invalid_request(format!(
                "a UDP syslog message cannot exceed {UDP_HARD_LIMIT} bytes"
            )));
        }
        let tls = match (&self.transport, &self.tls_options) {
            (Transport::Tls, Some(options)) => Some(Arc::new(options.client_config(&[])?)),
            (Transport::Tls, None) => return Err(NetError::not_configured("syslog TLS options")),
            _ => None,
        };
        let mut defaults = self.defaults;
        if defaults.procid.is_none() {
            defaults.procid = Some(std::process::id().to_string());
        }
        let server_name = self.server_name.unwrap_or_else(|| self.host.clone());
        let target = format!("{}://{}:{}", self.transport.scheme(), self.host, self.port);
        Ok(SyslogClient {
            inner: Arc::new(Inner {
                host: self.host,
                port: self.port,
                transport: self.transport,
                tls,
                server_name,
                defaults,
                clock: self.clock,
                timeouts: self.timeouts,
                max_message_size,
                target,
                connection: Mutex::new(None),
            }),
        })
    }
}

#[derive(Debug)]
enum Connection {
    Udp(UdpSocket),
    Stream(Stream),
}

struct Inner {
    host: String,
    port: u16,
    transport: Transport,
    tls: Option<Arc<rustls::ClientConfig>>,
    server_name: String,
    defaults: Defaults,
    clock: Arc<dyn Clock>,
    timeouts: SyslogTimeouts,
    max_message_size: usize,
    target: String,
    connection: Mutex<Option<Connection>>,
}

/// A syslog sender over UDP, TCP or TLS.
///
/// Stream transports keep one connection open. Before each message the
/// client checks, without blocking, whether the collector has closed it
/// (a write to a closed connection usually "succeeds" into the kernel
/// buffer and the message would be lost silently), and reconnects if so;
/// if a write still fails, it reconnects once and sends the message again.
/// Syslog has no acknowledgements, so a message that the network accepted
/// but the collector never processed cannot be detected; RFC 5424 makes
/// the same caveat.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::time::Duration;
/// use legalis_net::syslog::{Facility, Severity, SyslogClient, SyslogMessage};
/// use legalis_net::test_util::syslog::MockSyslogCollector;
///
/// let collector = MockSyslogCollector::tcp()?;
/// let client = SyslogClient::tcp("127.0.0.1", collector.port())
///     .app_name("legalis")?
///     .build()?;
/// client
///     .send(&SyslogMessage::new(Facility::Local0, Severity::Info).text("evaluated"))
///     .await?;
/// let frames = collector.wait_for(1, Duration::from_secs(5))?;
/// assert!(frames[0].text().starts_with("<134>1 "));
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct SyslogClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for SyslogClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyslogClient")
            .field("target", &self.inner.target)
            .finish_non_exhaustive()
    }
}

impl SyslogClient {
    fn builder(
        host: String,
        port: u16,
        transport: Transport,
        tls: Option<TlsOptions>,
    ) -> SyslogClientBuilder {
        SyslogClientBuilder {
            host,
            port,
            transport,
            tls_options: tls,
            server_name: None,
            defaults: Defaults::default(),
            clock: Arc::new(SystemClock),
            timeouts: SyslogTimeouts::new(),
            max_message_size: None,
        }
    }

    /// Send over UDP, one message per datagram (RFC 5426).
    pub fn udp(host: impl Into<String>, port: u16) -> SyslogClientBuilder {
        Self::builder(host.into(), port, Transport::Udp, None)
    }

    /// Send over TCP with octet-counting framing (RFC 6587 §3.4.1).
    pub fn tcp(host: impl Into<String>, port: u16) -> SyslogClientBuilder {
        Self::builder(host.into(), port, Transport::Tcp, None)
    }

    /// Send over TLS (RFC 5425) with octet-counting framing, trusting the
    /// roots in `tls`.
    pub fn tls(host: impl Into<String>, port: u16, tls: TlsOptions) -> SyslogClientBuilder {
        Self::builder(host.into(), port, Transport::Tls, Some(tls))
    }

    /// Format and send `message`.
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] when the message exceeds the size limit,
    /// [`NetError::Transport`] when connecting, the TLS handshake
    /// (including certificate verification) or writing fails, and
    /// [`NetError::Timeout`] when a limit passes.
    pub async fn send(&self, message: &SyslogMessage) -> Result<(), NetError> {
        let inner = &self.inner;
        let formatted = message.format(inner.clock.wall_time(), &inner.defaults)?;
        if formatted.len() > inner.max_message_size {
            return Err(SyslogError::MessageTooLarge {
                size: u64::try_from(formatted.len()).unwrap_or(u64::MAX),
                limit: u64::try_from(inner.max_message_size).unwrap_or(u64::MAX),
            }
            .into());
        }
        let mut slot = inner.connection.lock().await;
        if inner.transport == Transport::Udp {
            return self.send_datagram(&mut slot, &formatted).await;
        }
        let mut frame = format!("{} ", formatted.len()).into_bytes();
        frame.extend_from_slice(&formatted);

        let reused = match slot.as_mut() {
            Some(Connection::Stream(stream)) => !stream.peer_closed(),
            _ => false,
        };
        if !reused {
            *slot = None;
        }
        if reused {
            match self.write_frame(&mut slot, &frame).await {
                Ok(()) => return Ok(()),
                Err(err) if err.is_timeout() => {
                    *slot = None;
                    return Err(err);
                }
                Err(err) => {
                    tracing::debug!(target = %inner.target, error = %err, "syslog write failed; reconnecting");
                    *slot = None;
                }
            }
        }
        *slot = Some(Connection::Stream(self.open_stream().await?));
        let result = self.write_frame(&mut slot, &frame).await;
        if result.is_err() {
            *slot = None;
        }
        result
    }

    async fn open_stream(&self) -> Result<Stream, NetError> {
        let inner = &self.inner;
        let tcp = connect(
            &inner.host,
            inner.port,
            inner.timeouts.connect,
            &inner.target,
        )
        .await?;
        match (&inner.transport, &inner.tls) {
            (Transport::Tls, Some(tls)) => {
                start_tls(
                    tcp,
                    &inner.server_name,
                    tls.clone(),
                    inner.timeouts.tls_handshake,
                    &inner.target,
                )
                .await
            }
            (Transport::Tls, None) => Err(NetError::not_configured("syslog TLS options")),
            _ => Ok(Stream::Plain(tcp)),
        }
    }

    async fn write_frame(
        &self,
        slot: &mut Option<Connection>,
        frame: &[u8],
    ) -> Result<(), NetError> {
        let inner = &self.inner;
        let Some(Connection::Stream(stream)) = slot.as_mut() else {
            return Err(NetError::protocol("no syslog connection"));
        };
        deadline(inner.timeouts.write, &inner.target, "write", async {
            stream
                .write_all(frame)
                .await
                .map_err(|e| transport(&inner.target, TransportKind::Io, e))?;
            stream
                .flush()
                .await
                .map_err(|e| transport(&inner.target, TransportKind::Io, e))
        })
        .await
    }

    async fn send_datagram(
        &self,
        slot: &mut Option<Connection>,
        payload: &[u8],
    ) -> Result<(), NetError> {
        let inner = &self.inner;
        if !matches!(slot, Some(Connection::Udp(_))) {
            let socket = deadline(inner.timeouts.connect, &inner.target, "connect", async {
                let remote = tokio::net::lookup_host((inner.host.as_str(), inner.port))
                    .await
                    .map_err(|e| transport(&inner.target, TransportKind::Connect, e))?
                    .next()
                    .ok_or_else(|| {
                        transport(
                            &inner.target,
                            TransportKind::Connect,
                            std::io::Error::new(
                                std::io::ErrorKind::NotFound,
                                "the host name resolved to no address",
                            ),
                        )
                    })?;
                let local = if remote.is_ipv4() {
                    "0.0.0.0:0"
                } else {
                    "[::]:0"
                };
                let socket = UdpSocket::bind(local)
                    .await
                    .map_err(|e| transport(&inner.target, TransportKind::Connect, e))?;
                socket
                    .connect(remote)
                    .await
                    .map_err(|e| transport(&inner.target, TransportKind::Connect, e))?;
                Ok(socket)
            })
            .await?;
            *slot = Some(Connection::Udp(socket));
        }
        let Some(Connection::Udp(socket)) = slot.as_ref() else {
            return Err(NetError::protocol("no syslog socket"));
        };
        let result = deadline(inner.timeouts.write, &inner.target, "send", async {
            let sent = socket
                .send(payload)
                .await
                .map_err(|e| transport(&inner.target, TransportKind::Io, e))?;
            if sent != payload.len() {
                return Err(NetError::protocol(format!(
                    "only {sent} of {} bytes of the syslog datagram were sent",
                    payload.len()
                )));
            }
            Ok(())
        })
        .await;
        if result.is_err() {
            // A refused port (ICMP) is reported on the next send; start over.
            *slot = None;
        }
        result
    }
}
