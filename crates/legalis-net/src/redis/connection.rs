//! One Redis connection: TCP or TLS, the handshake (`HELLO` / `AUTH` /
//! `CLIENT SETNAME` / `SELECT`), writing commands and reading replies.

use std::io;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::codec::{Decoder, InBuf, ReplyLimits, encode_command};
use super::config::{NegotiatedProtocol, Protocol, RedisCredentials, RedisTimeouts};
use super::error::{RedisError, ServerError};
use super::value::Value;
use crate::error::{NetError, TransportKind};
use crate::stream::{Stream, connect, deadline, start_tls, transport};

/// Push frames skipped while waiting for one reply before the connection
/// is considered misbehaving.
const MAX_SKIPPED_PUSHES: usize = 10_000;
/// Size of one socket read.
const READ_CHUNK: usize = 16 * 1024;

/// Everything needed to open a connection.
#[derive(Clone)]
pub(crate) struct Settings {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: Option<Arc<rustls::ClientConfig>>,
    pub(crate) server_name: String,
    pub(crate) credentials: Option<RedisCredentials>,
    pub(crate) database: u32,
    pub(crate) protocol: Protocol,
    pub(crate) client_name: Option<String>,
    pub(crate) timeouts: RedisTimeouts,
    pub(crate) limits: ReplyLimits,
    pub(crate) target: String,
}

/// An open, handshaken connection.
pub(crate) struct Connection {
    stream: Stream,
    buf: InBuf,
    decoder: Decoder,
    protocol: NegotiatedProtocol,
    /// Set while a command is between its first written byte and the end
    /// of its reply. A connection found busy by its next user was
    /// abandoned mid-command (the caller's future was dropped) and must
    /// not be used again: its next bytes belong to the old command.
    pub(crate) busy: bool,
}

fn closed(target: &str) -> NetError {
    transport(
        target,
        TransportKind::Io,
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the Redis server closed the connection",
        ),
    )
}

/// The error a handshake reply turns into.
fn handshake_error(error: ServerError) -> NetError {
    let message = error.message();
    let auth_failed = error.code() == "WRONGPASS"
        || message.starts_with("ERR invalid password")
        || message.starts_with("ERR invalid username-password")
        || message.starts_with("ERR AUTH <password> called without any password")
        || message.starts_with("ERR Client sent AUTH, but no password is set");
    if auth_failed {
        RedisError::AuthenticationFailed(error).into()
    } else if error.code() == "NOAUTH" {
        RedisError::AuthenticationRequired.into()
    } else {
        RedisError::Server(error).into()
    }
}

impl Connection {
    /// Connect, upgrade to TLS when configured, and run the handshake.
    pub(crate) async fn open(settings: &Settings) -> Result<Self, NetError> {
        let target = &settings.target;
        let tcp = connect(
            &settings.host,
            settings.port,
            settings.timeouts.connect_timeout(),
            target,
        )
        .await?;
        let stream = match &settings.tls {
            Some(config) => {
                start_tls(
                    tcp,
                    &settings.server_name,
                    Arc::clone(config),
                    settings.timeouts.tls_handshake_timeout(),
                    target,
                )
                .await?
            }
            None => Stream::Plain(tcp),
        };
        let mut conn = Self {
            stream,
            buf: InBuf::default(),
            decoder: Decoder::new(settings.limits),
            protocol: NegotiatedProtocol::Resp2,
            busy: false,
        };
        deadline(
            settings.timeouts.operation_timeout(),
            target,
            "handshake",
            conn.handshake(settings),
        )
        .await?;
        Ok(conn)
    }

    async fn handshake(&mut self, settings: &Settings) -> Result<(), NetError> {
        let target = &settings.target;
        let mut authenticated = false;
        if matches!(settings.protocol, Protocol::Resp3 | Protocol::PreferResp3) {
            let mut hello: Vec<Vec<u8>> = vec![b"HELLO".to_vec(), b"3".to_vec()];
            if let Some(credentials) = &settings.credentials {
                hello.push(b"AUTH".to_vec());
                hello.push(
                    credentials
                        .username()
                        .unwrap_or("default")
                        .as_bytes()
                        .to_vec(),
                );
                hello.push(credentials.secret().as_bytes().to_vec());
            }
            if let Some(name) = &settings.client_name {
                hello.push(b"SETNAME".to_vec());
                hello.push(name.as_bytes().to_vec());
            }
            let reply = self.round_trip(&hello, target).await;
            zeroize_args(&mut hello);
            match reply? {
                Value::Error(error) => {
                    let refused = error.code() == "NOPROTO"
                        || error.message().starts_with("ERR unknown command");
                    if !refused {
                        return Err(handshake_error(error));
                    }
                    if settings.protocol == Protocol::Resp3 {
                        return Err(RedisError::Resp3Unsupported(error).into());
                    }
                    tracing::debug!(server = %target, "HELLO 3 refused; using RESP2");
                }
                Value::Map(_) | Value::Array(_) => {
                    self.protocol = NegotiatedProtocol::Resp3;
                    authenticated = true;
                }
                other => {
                    return Err(RedisError::unexpected("HELLO", &other).into());
                }
            }
        }
        if !authenticated {
            if let Some(credentials) = &settings.credentials {
                let mut auth: Vec<Vec<u8>> = vec![b"AUTH".to_vec()];
                if let Some(user) = credentials.username() {
                    auth.push(user.as_bytes().to_vec());
                }
                auth.push(credentials.secret().as_bytes().to_vec());
                let reply = self.round_trip(&auth, target).await;
                zeroize_args(&mut auth);
                expect_ok("AUTH", reply?)?;
            }
            if let Some(name) = &settings.client_name {
                let setname = [
                    b"CLIENT".to_vec(),
                    b"SETNAME".to_vec(),
                    name.as_bytes().to_vec(),
                ];
                expect_ok("CLIENT SETNAME", self.round_trip(&setname, target).await?)?;
            }
        }
        if settings.database != 0 {
            let select = [
                b"SELECT".to_vec(),
                settings.database.to_string().into_bytes(),
            ];
            expect_ok("SELECT", self.round_trip(&select, target).await?)?;
        }
        Ok(())
    }

    async fn round_trip(&mut self, args: &[Vec<u8>], target: &str) -> Result<Value, NetError> {
        let mut out = Vec::new();
        encode_command(args, &mut out);
        let written = self.write(&out, target).await;
        zeroize::Zeroize::zeroize(&mut out);
        written?;
        self.read_reply(target).await
    }

    /// The protocol the handshake settled on.
    pub(crate) fn protocol(&self) -> NegotiatedProtocol {
        self.protocol
    }

    /// Write `bytes` and flush.
    pub(crate) async fn write(&mut self, bytes: &[u8], target: &str) -> Result<(), NetError> {
        self.stream
            .write_all(bytes)
            .await
            .map_err(|e| transport(target, TransportKind::Io, e))?;
        self.stream
            .flush()
            .await
            .map_err(|e| transport(target, TransportKind::Io, e))
    }

    /// Read the next frame of any kind, push frames included.
    pub(crate) async fn read_frame(&mut self, target: &str) -> Result<Value, NetError> {
        let mut chunk = vec![0_u8; READ_CHUNK];
        loop {
            match self.decoder.decode(&mut self.buf) {
                Ok(Some(value)) => return Ok(value),
                Ok(None) => {}
                Err(e) => {
                    return Err(NetError::protocol(format!(
                        "malformed Redis reply from {target}: {}",
                        e.0
                    )));
                }
            }
            let n = self
                .stream
                .read(&mut chunk)
                .await
                .map_err(|e| transport(target, TransportKind::Io, e))?;
            if n == 0 {
                return Err(closed(target));
            }
            self.buf.extend(&chunk[..n]);
        }
    }

    /// Read the next reply, setting aside push frames (a command
    /// connection never subscribes, so they carry nothing it waits for).
    pub(crate) async fn read_reply(&mut self, target: &str) -> Result<Value, NetError> {
        for _ in 0..MAX_SKIPPED_PUSHES {
            match self.read_frame(target).await? {
                Value::Push(items) => {
                    let kind = items.first().and_then(|v| v.as_str()).unwrap_or("?");
                    tracing::debug!(
                        server = %target,
                        kind,
                        "skipping a RESP3 push frame on a command connection"
                    );
                }
                value => return Ok(value),
            }
        }
        Err(NetError::protocol(format!(
            "{target} sent more than {MAX_SKIPPED_PUSHES} push frames without a reply"
        )))
    }

    /// Whether unread bytes are buffered (a reply nobody asked for).
    pub(crate) fn has_unread(&self) -> bool {
        !self.buf.is_empty() || self.decoder.in_progress()
    }

    /// Check, without waiting, that an idle connection is still usable:
    /// the peer has not closed or reset it and sent nothing unasked. A
    /// connection that fails this is replaced before anything is written,
    /// so a command is never sent into a connection already known dead
    /// (where its outcome would be unknown).
    pub(crate) fn probe_idle(&mut self) -> bool {
        use std::pin::Pin;
        use std::task::{Context, Waker};
        use tokio::io::{AsyncRead, ReadBuf};

        let mut scratch = [0_u8; 512];
        let mut read = ReadBuf::new(&mut scratch);
        let mut cx = Context::from_waker(Waker::noop());
        // Ready means end of stream, an error, or bytes nobody asked for.
        Pin::new(&mut self.stream)
            .poll_read(&mut cx, &mut read)
            .is_pending()
    }
}

fn zeroize_args(args: &mut [Vec<u8>]) {
    for arg in args {
        zeroize::Zeroize::zeroize(arg);
    }
}

fn expect_ok(command: &str, reply: Value) -> Result<(), NetError> {
    match reply {
        Value::Simple(s) if s == "OK" => Ok(()),
        Value::Error(error) => Err(handshake_error(error)),
        other => Err(RedisError::unexpected(command, &other).into()),
    }
}
