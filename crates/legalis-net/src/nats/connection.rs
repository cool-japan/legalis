//! Opening one NATS connection: TCP, `INFO`, the TLS upgrade, `CONNECT`
//! with credentials, and the `PING` / `PONG` that confirms it.

use std::io;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

use super::error::NatsError;
use super::options::{Auth, Settings};
use super::proto::{InBuf, ServerInfo, ServerOp, parse_op};
use crate::error::{NetError, TransportKind};
use crate::stream::{Stream, connect, deadline, start_tls, transport};

/// Size of one socket read.
pub(crate) const READ_CHUNK: usize = 32 * 1024;

/// An open, authenticated connection.
pub(crate) struct NatsConnection {
    pub(crate) stream: Stream,
    pub(crate) buf: InBuf,
    pub(crate) info: ServerInfo,
}

pub(crate) fn closed(target: &str) -> NetError {
    transport(
        target,
        TransportKind::Io,
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the NATS server closed the connection",
        ),
    )
}

pub(crate) fn protocol_error(target: &str, reason: &str) -> NetError {
    NetError::protocol(format!("NATS protocol error from {target}: {reason}"))
}

/// Read the next server operation, reading from the socket as needed.
pub(crate) async fn read_op(
    stream: &mut Stream,
    buf: &mut InBuf,
    max_message: usize,
    target: &str,
) -> Result<ServerOp, NetError> {
    let mut chunk = vec![0_u8; READ_CHUNK];
    loop {
        match parse_op(buf.chunk(), max_message) {
            Ok(Some((op, used))) => {
                buf.consume(used);
                return Ok(op);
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
        buf.extend(&chunk[..n]);
    }
}

/// The `CONNECT` document, with the credentials.
fn connect_document(
    settings: &Settings,
    info: &ServerInfo,
    tls: bool,
) -> Result<Zeroizing<String>, NetError> {
    let mut doc = json!({
        "verbose": false,
        "pedantic": false,
        "tls_required": tls,
        "lang": "rust-legalis-net",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": 1,
        "echo": settings.echo,
        "headers": info.headers,
        "no_responders": info.headers,
    });
    if let Some(name) = &settings.name {
        doc["name"] = json!(name);
    }
    let nonce = || info.nonce.as_deref().ok_or(NatsError::NoNonce);
    match &settings.auth {
        Auth::None => {}
        Auth::Token(token) => doc["auth_token"] = json!(token.as_str()),
        Auth::UserPassword { user, password } => {
            doc["user"] = json!(user);
            doc["pass"] = json!(password.as_str());
        }
        Auth::Nkey(seed) => {
            doc["nkey"] = json!(seed.public_key());
            doc["sig"] = json!(seed.sign_nonce(nonce()?)?);
        }
        Auth::Credentials(credentials) => {
            doc["jwt"] = json!(credentials.jwt());
            doc["sig"] = json!(credentials.seed().sign_nonce(nonce()?)?);
        }
    }
    let text = Zeroizing::new(doc.to_string());
    // The JSON value held copies of the secrets; overwrite them.
    for key in ["auth_token", "pass", "sig"] {
        if let Some(serde_json::Value::String(value)) = doc.get_mut(key) {
            zeroize::Zeroize::zeroize(value);
        }
    }
    Ok(text)
}

impl NatsConnection {
    /// Connect and authenticate.
    pub(crate) async fn open(settings: &Settings) -> Result<Self, NetError> {
        let target = &settings.target;
        let tcp = connect(
            &settings.host,
            settings.port,
            settings.timeouts.connect_timeout(),
            target,
        )
        .await?;
        let tls_first = settings.tls_first && settings.tls.is_some();
        let mut stream = match (&settings.tls, tls_first) {
            (Some(config), true) => {
                start_tls(
                    tcp,
                    &settings.server_name,
                    config.clone(),
                    settings.timeouts.tls_handshake_timeout(),
                    target,
                )
                .await?
            }
            _ => Stream::Plain(tcp),
        };
        let mut buf = InBuf::default();
        let limit = settings.timeouts.handshake_timeout();
        let first = deadline(
            limit,
            target,
            "INFO",
            read_op(&mut stream, &mut buf, settings.max_inbound_message, target),
        )
        .await?;
        let mut info = match first {
            ServerOp::Info(info) => *info,
            ServerOp::Err(message) => return Err(NatsError::from_server(&message).into()),
            _ => return Err(protocol_error(target, "the first operation is not INFO")),
        };
        if !tls_first {
            match (&settings.tls, info.tls_required || info.tls_available) {
                (Some(_), false) => return Err(NatsError::TlsUnavailable.into()),
                (None, _) if info.tls_required => return Err(NatsError::TlsRequired.into()),
                (Some(config), true) => {
                    if !buf.is_empty() {
                        // Anything after INFO and before the handshake
                        // would be accepted as if it came over TLS.
                        return Err(protocol_error(
                            target,
                            "unexpected data after INFO, before the TLS handshake",
                        ));
                    }
                    let Stream::Plain(tcp) = stream else {
                        return Err(protocol_error(target, "TLS started twice"));
                    };
                    stream = start_tls(
                        tcp,
                        &settings.server_name,
                        config.clone(),
                        settings.timeouts.tls_handshake_timeout(),
                        target,
                    )
                    .await?;
                }
                (None, _) => {}
            }
        }
        let document = connect_document(settings, &info, stream.is_tls())?;
        let mut request = Zeroizing::new(Vec::with_capacity(document.len() + 16));
        request.extend_from_slice(b"CONNECT ");
        request.extend_from_slice(document.as_bytes());
        request.extend_from_slice(b"\r\nPING\r\n");
        let max = settings.max_inbound_message;
        deadline(limit, target, "CONNECT", async {
            stream
                .write_all(&request)
                .await
                .map_err(|e| transport(target, TransportKind::Io, e))?;
            stream
                .flush()
                .await
                .map_err(|e| transport(target, TransportKind::Io, e))?;
            loop {
                match read_op(&mut stream, &mut buf, max, target).await? {
                    ServerOp::Pong => return Ok(()),
                    ServerOp::Ok => {}
                    ServerOp::Info(update) => info = *update,
                    ServerOp::Ping => {
                        stream
                            .write_all(b"PONG\r\n")
                            .await
                            .map_err(|e| transport(target, TransportKind::Io, e))?;
                    }
                    ServerOp::Err(message) => {
                        return Err(NatsError::from_server(&message).into());
                    }
                    ServerOp::Msg { .. } => {
                        return Err(protocol_error(target, "a message before PONG"));
                    }
                }
            }
        })
        .await?;
        Ok(Self { stream, buf, info })
    }
}
