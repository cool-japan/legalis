//! Opening one MQTT connection: TCP, TLS, `CONNECT` and `CONNACK`.

use std::io;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::codec::{self, Connect, LastWill, Packet, Properties, Version};
use super::error::MqttError;
use super::options::Settings;
use super::types::{ProtocolVersion, QoS, ReasonCode, v311_connack_name};
use crate::error::{NetError, TransportKind};
use crate::stream::{Stream, connect, deadline, start_tls, transport};

/// Size of one socket read.
pub(crate) const READ_CHUNK: usize = 32 * 1024;

/// What the broker announced in `CONNACK`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerInfo {
    pub(crate) session_present: bool,
    pub(crate) assigned_client_id: Option<String>,
    pub(crate) maximum_qos: QoS,
    pub(crate) retain_available: bool,
    pub(crate) maximum_packet_size: Option<u32>,
    pub(crate) receive_maximum: u16,
    pub(crate) server_keep_alive: Option<u16>,
    pub(crate) wildcard_available: bool,
    pub(crate) shared_available: bool,
}

impl BrokerInfo {
    fn from_connack(session_present: bool, p: &Properties) -> Self {
        Self {
            session_present,
            assigned_client_id: p.assigned_client_id.clone(),
            maximum_qos: p
                .maximum_qos
                .and_then(QoS::from_bits)
                .unwrap_or(QoS::ExactlyOnce),
            retain_available: p.retain_available.unwrap_or(true),
            maximum_packet_size: p.maximum_packet_size,
            receive_maximum: p.receive_maximum.unwrap_or(u16::MAX),
            server_keep_alive: p.server_keep_alive,
            wildcard_available: p.wildcard_available.unwrap_or(true),
            shared_available: p.shared_available.unwrap_or(true),
        }
    }

    /// Whether the broker resumed a stored session.
    pub fn session_present(&self) -> bool {
        self.session_present
    }

    /// The client id the broker assigned (MQTT 5, when none was sent).
    pub fn assigned_client_id(&self) -> Option<&str> {
        self.assigned_client_id.as_deref()
    }

    /// The highest QoS the broker accepts for publishes.
    pub fn maximum_qos(&self) -> QoS {
        self.maximum_qos
    }

    /// Whether the broker accepts retained messages.
    pub fn retain_available(&self) -> bool {
        self.retain_available
    }

    /// The largest packet the broker accepts, if it said.
    pub fn maximum_packet_size(&self) -> Option<u32> {
        self.maximum_packet_size
    }

    /// QoS 1 / 2 publishes the broker accepts unacknowledged at once.
    pub fn receive_maximum(&self) -> u16 {
        self.receive_maximum
    }

    /// The keep-alive the broker imposed, if any.
    pub fn server_keep_alive(&self) -> Option<Duration> {
        self.server_keep_alive
            .map(|s| Duration::from_secs(u64::from(s)))
    }

    /// Whether wildcard subscriptions are available.
    pub fn wildcard_available(&self) -> bool {
        self.wildcard_available
    }

    /// Whether shared subscriptions are available.
    pub fn shared_available(&self) -> bool {
        self.shared_available
    }
}

/// An open, accepted connection.
pub(crate) struct MqttConnection {
    pub(crate) stream: Stream,
    pub(crate) buf: Vec<u8>,
    pub(crate) info: BrokerInfo,
}

pub(crate) fn closed(target: &str) -> NetError {
    transport(
        target,
        TransportKind::Io,
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the MQTT broker closed the connection",
        ),
    )
}

pub(crate) fn protocol_error(target: &str, reason: &str) -> NetError {
    NetError::protocol(format!("MQTT protocol error from {target}: {reason}"))
}

/// The 5.0 reason code of a 3.1.1 `CONNACK` return code.
fn v311_reason(code: u8) -> ReasonCode {
    ReasonCode::new(match code {
        1 => 0x84,
        2 => 0x85,
        3 => 0x88,
        4 => 0x86,
        5 => 0x87,
        _ => 0x80,
    })
}

/// Whether a refused `CONNACK` is worth retrying (the broker is busy or
/// unavailable) rather than final (credentials, identifier, ban).
pub(crate) fn connack_retryable(error: &NetError) -> bool {
    match error.as_mqtt() {
        Some(MqttError::ConnectionRefused { code, .. }) => {
            matches!(code.value(), 0x80 | 0x83 | 0x88 | 0x89 | 0x8B | 0x97 | 0x9F)
        }
        _ => true,
    }
}

/// Read one packet, reading from the socket as needed.
pub(crate) async fn read_packet(
    stream: &mut Stream,
    buf: &mut Vec<u8>,
    version: Version,
    max_packet: usize,
    target: &str,
) -> Result<Packet, NetError> {
    let mut chunk = vec![0_u8; READ_CHUNK];
    loop {
        match codec::decode(buf, version, max_packet) {
            Ok(Some((packet, used))) => {
                buf.drain(..used);
                return Ok(packet);
            }
            Ok(None) => {}
            Err(reason) => return Err(protocol_error(target, &reason)),
        }
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|e| transport(target, TransportKind::Io, e))?;
        if n == 0 {
            return Err(closed(target));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn connect_packet(settings: &Settings, client_id: &str, clean_start: bool) -> Connect {
    let v5 = settings.version == ProtocolVersion::V5;
    let mut properties = Properties::default();
    if v5 {
        if !settings.session_expiry.is_zero() {
            properties.session_expiry =
                Some(u32::try_from(settings.session_expiry.as_secs()).unwrap_or(u32::MAX));
        }
        properties.maximum_packet_size = Some(settings.max_packet_size);
        // No topic aliases: Topic Alias Maximum stays absent (zero).
    }
    let will = settings.will.as_ref().map(|w| {
        let mut wp = if v5 {
            w.properties.to_codec()
        } else {
            Properties::default()
        };
        if v5 {
            wp.will_delay = w
                .delay
                .map(|d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX));
        }
        LastWill {
            topic: w.topic.clone(),
            payload: w.payload.clone(),
            qos: w.qos,
            retain: w.retain,
            properties: wp,
        }
    });
    Connect {
        version: settings.version.codec(),
        client_id: client_id.to_string(),
        clean_start,
        keep_alive: u16::try_from(settings.keep_alive.as_secs()).unwrap_or(u16::MAX),
        will,
        username: settings.username.clone(),
        password: settings.password.as_ref().map(|p| p.to_vec()),
        properties,
    }
}

impl MqttConnection {
    /// Connect and wait for an accepting `CONNACK`.
    pub(crate) async fn open(
        settings: &Settings,
        client_id: &str,
        clean_start: bool,
    ) -> Result<Self, NetError> {
        let target = &settings.target;
        let version = settings.version.codec();
        let tcp = connect(
            &settings.host,
            settings.port,
            settings.timeouts.connect_timeout(),
            target,
        )
        .await?;
        let mut stream = match &settings.tls {
            Some(config) => {
                start_tls(
                    tcp,
                    &settings.server_name,
                    config.clone(),
                    settings.timeouts.tls_handshake_timeout(),
                    target,
                )
                .await?
            }
            None => Stream::Plain(tcp),
        };
        let packet = Packet::Connect(Box::new(connect_packet(settings, client_id, clean_start)));
        let bytes = zeroize::Zeroizing::new(packet.encode(version));
        drop(packet);
        let max = usize::try_from(settings.max_packet_size).unwrap_or(usize::MAX);
        let mut buf = Vec::new();
        let connack = deadline(
            settings.timeouts.handshake_timeout(),
            target,
            "CONNECT",
            async {
                stream
                    .write_all(&bytes)
                    .await
                    .map_err(|e| transport(target, TransportKind::Io, e))?;
                stream
                    .flush()
                    .await
                    .map_err(|e| transport(target, TransportKind::Io, e))?;
                read_packet(&mut stream, &mut buf, version, max, target).await
            },
        )
        .await?;
        let ack = match connack {
            Packet::ConnAck(ack) => ack,
            Packet::Auth { .. } => {
                return Err(MqttError::Unsupported {
                    what: "MQTT 5 enhanced authentication (AUTH)".into(),
                }
                .into());
            }
            _ => return Err(protocol_error(target, "the first packet is not CONNACK")),
        };
        if ack.code != 0 {
            let (code, reason) = match settings.version {
                ProtocolVersion::V311 => (
                    v311_reason(ack.code),
                    v311_connack_name(ack.code).to_string(),
                ),
                ProtocolVersion::V5 => {
                    let code = ReasonCode::new(ack.code);
                    let reason = ack
                        .properties
                        .reason_string
                        .clone()
                        .unwrap_or_else(|| code.name().to_string());
                    (code, reason)
                }
            };
            return Err(MqttError::ConnectionRefused { code, reason }.into());
        }
        if clean_start && ack.session_present {
            return Err(protocol_error(
                target,
                "session present after a clean start",
            ));
        }
        Ok(Self {
            stream,
            buf,
            info: BrokerInfo::from_connack(ack.session_present, &ack.properties),
        })
    }
}
