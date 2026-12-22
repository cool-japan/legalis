//! One connection to one broker: TCP, optional TLS, ApiVersions, optional
//! SASL, then size-prefixed request / response frames with checked
//! correlation ids.

use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

use super::error::{ErrorCode, KafkaError};
use super::options::{BrokerAddress, Settings};
use super::protocol::{
    ApiVersionsRequest, Message, Request, SaslAuthenticateRequest, SaslHandshakeRequest,
    encode_request, header_flexible,
};
use super::sasl::{SaslMechanism, ScramClient, plain_message};
use super::wire::Reader;
use crate::error::{NetError, TransportKind};
use crate::stream::{Stream, connect, deadline, start_tls, transport};

/// Re-authenticate (by opening a new connection) this long before a SASL
/// session expires.
const SESSION_MARGIN: Duration = Duration::from_secs(5);

/// A failed request, with whether any of it may have reached the broker.
#[derive(Debug)]
pub(crate) struct RequestFailure {
    pub(crate) error: NetError,
    /// `true` once writing the request started: the broker may have
    /// received and processed it.
    pub(crate) written: bool,
}

impl From<RequestFailure> for NetError {
    fn from(failure: RequestFailure) -> Self {
        failure.error
    }
}

/// An open, authenticated connection to one broker.
pub(crate) struct BrokerConnection {
    stream: Stream,
    versions: HashMap<i16, (i16, i16)>,
    correlation: i32,
    target: String,
    client_id: String,
    max_request: usize,
    max_response: usize,
    expires_at: Option<Instant>,
    broken: bool,
}

impl std::fmt::Debug for BrokerConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrokerConnection")
            .field("target", &self.target)
            .field("tls", &self.stream.is_tls())
            .finish_non_exhaustive()
    }
}

pub(crate) fn protocol_error(target: &str, reason: &str) -> NetError {
    NetError::protocol(format!("Kafka protocol error from {target}: {reason}"))
}

fn closed(target: &str) -> NetError {
    transport(
        target,
        TransportKind::Io,
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the Kafka broker closed the connection",
        ),
    )
}

impl BrokerConnection {
    /// Connect to `address` and run the handshake.
    pub(crate) async fn open(
        settings: &Settings,
        address: &BrokerAddress,
    ) -> Result<Self, NetError> {
        let target = address.target(settings.tls.is_some());
        let tcp = connect(
            &address.host,
            address.port,
            settings.timeouts.connect_timeout(),
            &target,
        )
        .await?;
        let stream = match &settings.tls {
            Some(config) => {
                let name = settings.server_name.as_deref().unwrap_or(&address.host);
                start_tls(
                    tcp,
                    name,
                    config.clone(),
                    settings.timeouts.tls_handshake_timeout(),
                    &target,
                )
                .await?
            }
            None => Stream::Plain(tcp),
        };
        let mut conn = Self {
            stream,
            versions: HashMap::new(),
            correlation: 0,
            target,
            client_id: settings.client_id.clone(),
            max_request: settings.max_request_bytes,
            max_response: settings.max_response_bytes,
            expires_at: None,
            broken: false,
        };
        let limit = settings.timeouts.handshake_timeout();
        let versions = conn
            .exchange(
                &ApiVersionsRequest {
                    software_name: "legalis-net".to_string(),
                    software_version: env!("CARGO_PKG_VERSION").to_string(),
                },
                ApiVersionsRequest::MAX_VERSION,
                limit,
            )
            .await
            .map_err(NetError::from)?;
        let code = ErrorCode::from_code(versions.error_code);
        if !code.is_ok() {
            return Err(KafkaError::Unsupported {
                what: format!("ApiVersions v3 (the broker answered {code}; brokers before Kafka 2.8 are not supported)"),
            }
            .into());
        }
        conn.versions = versions
            .api_keys
            .iter()
            .map(|k| (k.api_key, (k.min_version, k.max_version)))
            .collect();
        if let Some(credentials) = &settings.sasl {
            conn.authenticate(credentials, settings, limit).await?;
        }
        Ok(conn)
    }

    /// Whether the connection can be used again: not broken and its SASL
    /// session not about to expire.
    pub(crate) fn reusable(&self, now: Instant) -> bool {
        !self.broken && self.expires_at.is_none_or(|at| now + SESSION_MARGIN < at)
    }

    /// The highest version of `R` both sides speak.
    pub(crate) fn version_for<R: Request>(&self) -> Result<i16, NetError> {
        let Some(&(min, max)) = self.versions.get(&R::KEY) else {
            return Err(KafkaError::unsupported(format!(
                "the broker at {} does not offer the {} API",
                self.target,
                R::NAME
            ))
            .into());
        };
        let version = max.min(R::MAX_VERSION);
        if version < min.max(R::MIN_VERSION) {
            return Err(KafkaError::unsupported(format!(
                "{} versions {}..={} (the broker at {} speaks {min}..={max})",
                R::NAME,
                R::MIN_VERSION,
                R::MAX_VERSION,
                self.target
            ))
            .into());
        }
        Ok(version)
    }

    /// Send `request` at the negotiated version and read its response
    /// within `timeout`.
    pub(crate) async fn send<R: Request>(
        &mut self,
        request: &R,
        timeout: Duration,
    ) -> Result<R::Response, RequestFailure> {
        let version = self.version_for::<R>().map_err(|error| RequestFailure {
            error,
            written: false,
        })?;
        self.exchange(request, version, timeout).await
    }

    async fn exchange<R: Request>(
        &mut self,
        request: &R,
        version: i16,
        timeout: Duration,
    ) -> Result<R::Response, RequestFailure> {
        let unwritten = |error: NetError| RequestFailure {
            error,
            written: false,
        };
        if self.broken {
            return Err(unwritten(protocol_error(
                &self.target,
                "the connection is broken",
            )));
        }
        self.correlation = self.correlation.wrapping_add(1);
        let correlation = self.correlation;
        let body = encode_request(request, version, correlation, &self.client_id)
            .map_err(|e| unwritten(KafkaError::invalid(e).into()))?;
        if body.len() > self.max_request {
            return Err(unwritten(
                KafkaError::RecordTooLarge {
                    size: body.len(),
                    limit: self.max_request,
                }
                .into(),
            ));
        }
        let size = i32::try_from(body.len())
            .map_err(|_| unwritten(KafkaError::invalid("request too large").into()))?;
        let mut frame = Zeroizing::new(Vec::with_capacity(body.len() + 4));
        frame.extend_from_slice(&size.to_be_bytes());
        frame.extend_from_slice(&body);
        drop(Zeroizing::new(body));
        let (_, flexible_response) = header_flexible(R::KEY, version, R::FIRST_FLEXIBLE);
        let target = self.target.clone();
        let max_response = self.max_response;
        let stream = &mut self.stream;
        let mut written = false;
        let written_flag = &mut written;
        let result = deadline(timeout, &target, R::NAME, async {
            *written_flag = true;
            stream
                .write_all(&frame)
                .await
                .map_err(|e| transport(&target, TransportKind::Io, e))?;
            stream
                .flush()
                .await
                .map_err(|e| transport(&target, TransportKind::Io, e))?;
            read_frame(stream, max_response, &target).await
        })
        .await;
        let frame = match result {
            Ok(frame) => frame,
            Err(error) => {
                self.broken = true;
                return Err(RequestFailure { error, written });
            }
        };
        let fail = |error: NetError| RequestFailure {
            error,
            written: true,
        };
        let mut r = Reader::new(&frame);
        let received = r
            .i32()
            .map_err(|e| fail(protocol_error(&self.target, &e)))?;
        if received != correlation {
            self.broken = true;
            return Err(fail(protocol_error(
                &self.target,
                &format!(
                    "correlation id {received} answers a request this client did not send (expected {correlation})"
                ),
            )));
        }
        let decoded = (|| {
            r.tags(flexible_response)?;
            let response = R::Response::decode(&mut r, version)?;
            r.finish(R::NAME)?;
            Ok::<_, String>(response)
        })();
        match decoded {
            Ok(response) => Ok(response),
            Err(reason) => {
                self.broken = true;
                Err(fail(protocol_error(
                    &self.target,
                    &format!("malformed {} v{version} response: {reason}", R::NAME),
                )))
            }
        }
    }

    async fn authenticate(
        &mut self,
        credentials: &super::sasl::SaslCredentials,
        settings: &Settings,
        limit: Duration,
    ) -> Result<(), NetError> {
        let mechanism = credentials.mechanism();
        let handshake = self
            .send(
                &SaslHandshakeRequest {
                    mechanism: mechanism.name().to_string(),
                },
                limit,
            )
            .await?;
        let code = ErrorCode::from_code(handshake.error_code);
        if code == ErrorCode::UNSUPPORTED_SASL_MECHANISM {
            return Err(KafkaError::MechanismNotOffered {
                mechanism: mechanism.name().to_string(),
                offered: handshake.mechanisms,
            }
            .into());
        }
        if !code.is_ok() {
            return Err(KafkaError::broker(code, "SASL handshake").into());
        }
        let lifetime = match mechanism {
            SaslMechanism::Plain => {
                let response = self.sasl_round(plain_message(credentials), limit).await?;
                response.1
            }
            SaslMechanism::ScramSha256 | SaslMechanism::ScramSha512 => {
                let mut scram = ScramClient::new(credentials, settings.random.as_ref())
                    .map_err(|reason| KafkaError::AuthenticationFailed { reason })?;
                let (server_first, _) = self
                    .sasl_round(Zeroizing::new(scram.client_first()), limit)
                    .await?;
                let client_final = scram
                    .client_final(&server_first)
                    .map_err(|reason| KafkaError::AuthenticationFailed { reason })?;
                let (server_final, lifetime) = self.sasl_round(client_final, limit).await?;
                scram
                    .verify_server_final(&server_final)
                    .map_err(|reason| KafkaError::AuthenticationFailed { reason })?;
                lifetime
            }
        };
        if lifetime > 0 {
            let lifetime = Duration::from_millis(u64::try_from(lifetime).unwrap_or(0));
            self.expires_at = Some(settings.clock.now() + lifetime);
        }
        Ok(())
    }

    /// One SaslAuthenticate round: the server's bytes and session lifetime.
    async fn sasl_round(
        &mut self,
        bytes: Zeroizing<Vec<u8>>,
        limit: Duration,
    ) -> Result<(Vec<u8>, i64), NetError> {
        let response = self
            .send(&SaslAuthenticateRequest { auth_bytes: bytes }, limit)
            .await?;
        let code = ErrorCode::from_code(response.error_code);
        if !code.is_ok() {
            let reason = match response.error_message {
                Some(message) => format!("{code}: {message}"),
                None => code.to_string(),
            };
            return Err(KafkaError::AuthenticationFailed { reason }.into());
        }
        Ok((response.auth_bytes, response.session_lifetime_ms))
    }
}

/// Read one size-prefixed frame of at most `max` bytes.
async fn read_frame(stream: &mut Stream, max: usize, target: &str) -> Result<Vec<u8>, NetError> {
    let mut size = [0_u8; 4];
    stream.read_exact(&mut size).await.map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            closed(target)
        } else {
            transport(target, TransportKind::Io, e)
        }
    })?;
    let size = i32::from_be_bytes(size);
    let Ok(size) = usize::try_from(size) else {
        return Err(protocol_error(target, "a negative frame size"));
    };
    if size < 4 {
        return Err(protocol_error(target, "a frame shorter than its header"));
    }
    if size > max {
        return Err(NetError::TooLarge {
            url: target.to_string(),
            limit: max as u64,
        });
    }
    let mut frame = vec![0_u8; size];
    stream.read_exact(&mut frame).await.map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            closed(target)
        } else {
            transport(target, TransportKind::Io, e)
        }
    })?;
    Ok(frame)
}
