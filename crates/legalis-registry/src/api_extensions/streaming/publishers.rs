//! Publishing [`StreamMessage`]s to the destinations of
//! [`StreamDestination`], for [`EventStreamManager`](super::EventStreamManager).
//!
//! Every message is sent as its JSON form (`message_id`, `event_type`,
//! `statute_id`, `payload`, `timestamp`, `metadata`) and counts as
//! published only once the destination acknowledged it:
//!
//! | Destination | Client (legalis-net) | Acknowledgement | De-duplication key |
//! |---|---|---|---|
//! | Kafka (feature `stream-kafka`) | `kafka::KafkaProducer`, `acks=all`, idempotent | the partition leader's offset | key = statute id (one partition per statute keeps its order) |
//! | NATS (feature `stream-nats`) | `nats::jetstream::JetStream` | the stream's `PubAck` | `Nats-Msg-Id` = message id |
//! | Kinesis (feature `stream-kinesis`) | `kinesis::KinesisClient` (SigV4) | shard id and sequence number | partition key = statute id |
//! | Webhook | `webhook::WebhookSender` (signed, HMAC-SHA256) | a 2xx answer | `Legalis-Event-Id` = message id |
//!
//! Core NATS publishing has no acknowledgement, so NATS destinations need a
//! JetStream stream that captures the subject. A publish whose outcome is
//! unknown (the request was sent but no acknowledgement arrived) is
//! [`ServiceError::OutcomeUnknown`]: the message may or may not have been
//! stored, and it is never counted. A destination whose cargo feature is
//! off is [`ServiceError::Unsupported`]; missing credentials or secrets are
//! [`ServiceError::NotConfigured`].
//!
//! # Configuration
//!
//! [`StreamConfig::connection`] and the keys of [`StreamConfig::auth`]:
//!
//! - Kafka: `host:port[,host:port...]`; `sasl_mechanism` (`PLAIN`,
//!   `SCRAM-SHA-256`, `SCRAM-SHA-512`) with `username` and `password`.
//! - NATS: a `nats://` or `tls://` URL; `token`, or `username` and
//!   `password`.
//! - Kinesis: the AWS region; `access_key_id`, `secret_access_key`,
//!   optionally `session_token` and `endpoint` (a non-AWS endpoint URL).
//! - Webhook: the `https://` URL of the receiver; `secret` (the HMAC key).
//!
//! Kafka and NATS connections use TLS ([`StreamConnectOptions::tls`], the
//! public roots by default) unless [`StreamConnectOptions::allow_plaintext`]
//! is set; webhooks and Kinesis go through legalis-net's HTTP client built
//! from [`StreamConnectOptions::http`].

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::{HttpClient, HttpClientOptions, RetryPolicy};
use legalis_net::tls::TlsOptions;
use legalis_net::webhook::{WebhookEvent, WebhookSecret, WebhookSender};

use super::{StreamConfig, StreamDestination, StreamMessage};
use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::lock;

/// A boxed future of a publisher.
pub type PublishFuture<'a> =
    Pin<Box<dyn Future<Output = ServiceResult<PublishReceipt>> + Send + 'a>>;

/// Sends messages to one destination.
pub trait StreamPublisher: Send + Sync + fmt::Debug {
    /// Sends `message` and resolves once the destination acknowledged it.
    fn publish<'a>(&'a self, message: &'a StreamMessage) -> PublishFuture<'a>;
}

/// The acknowledgement of a published message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishReceipt {
    /// Where the message went.
    pub destination: StreamDestination,
    /// The destination's reference to the stored message: Kafka
    /// `topic/partition@offset`, NATS `stream#sequence`, Kinesis
    /// `shard/sequence`, webhook `event-id status`.
    pub reference: String,
    /// Whether the destination recognised the message as a duplicate of
    /// one it already stored (NATS de-duplication window).
    pub duplicate: bool,
}

/// How [`EventStreamManager`](super::EventStreamManager) connects to
/// destinations.
#[derive(Clone)]
pub struct StreamConnectOptions {
    tls: TlsOptions,
    http: HttpClientOptions,
    http_client: Option<HttpClient>,
    allow_plaintext: bool,
    ack_timeout: Option<Duration>,
    retry_policy: Option<RetryPolicy>,
}

impl fmt::Debug for StreamConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamConnectOptions")
            .field("allow_plaintext", &self.allow_plaintext)
            .field("custom_http_client", &self.http_client.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for StreamConnectOptions {
    fn default() -> Self {
        Self {
            tls: TlsOptions::new(),
            http: HttpClientOptions::new(),
            http_client: None,
            allow_plaintext: false,
            ack_timeout: None,
            retry_policy: None,
        }
    }
}

impl StreamConnectOptions {
    /// TLS (public roots), no plain-text connections.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The TLS configuration of Kafka and NATS connections.
    #[must_use]
    pub fn tls(mut self, tls: TlsOptions) -> Self {
        self.tls = tls;
        self
    }

    /// The options of the HTTP client for webhooks and Kinesis.
    #[must_use]
    pub fn http(mut self, http: HttpClientOptions) -> Self {
        self.http = http;
        self
    }

    /// An HTTP client to use as it is for webhooks and Kinesis.
    #[must_use]
    pub fn http_client(mut self, client: HttpClient) -> Self {
        self.http_client = Some(client);
        self
    }

    /// Allows Kafka and NATS without TLS and `http://` webhooks and
    /// Kinesis endpoints. Insecure: messages and credentials are readable
    /// on the path. Only for a closed network or a test.
    #[must_use]
    pub fn allow_plaintext(mut self, allow: bool) -> Self {
        self.allow_plaintext = allow;
        self
    }

    /// How long a Kafka produce or a NATS JetStream publish waits for its
    /// acknowledgement (the clients' defaults otherwise).
    #[must_use]
    pub fn ack_timeout(mut self, timeout: Duration) -> Self {
        self.ack_timeout = Some(timeout);
        self
    }

    /// Retries of the Kafka and Kinesis clients, and the number of NATS
    /// publish attempts (its maximum attempts). Retries never resend a
    /// message whose outcome is unknown unless the destination
    /// de-duplicates it (idempotent Kafka producer, NATS message id).
    #[must_use]
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry_policy = Some(policy);
        self
    }

    fn client(&self) -> ServiceResult<HttpClient> {
        match &self.http_client {
            Some(client) => Ok(client.clone()),
            None => Ok(HttpClient::new(&self.http)?),
        }
    }
}

/// The publishers of an [`EventStreamManager`](super::EventStreamManager)
/// and the runtime their connections live on.
#[derive(Debug)]
pub(super) struct Publishing {
    pub(super) options: StreamConnectOptions,
    pub(super) publishers: HashMap<String, Arc<dyn StreamPublisher>>,
    runtime: Option<StreamRuntime>,
}

/// A multi-thread Tokio runtime that outlives single calls, so that
/// connections (and their background tasks) stay usable between publishes.
/// Dropped without blocking, so dropping a manager inside async code is
/// safe.
struct StreamRuntime(Option<tokio::runtime::Runtime>);

impl fmt::Debug for StreamRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StreamRuntime")
    }
}

impl Drop for StreamRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

impl StreamRuntime {
    fn start() -> ServiceResult<Self> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("legalis-registry-streams")
            .enable_all()
            .build()
            .map(|runtime| Self(Some(runtime)))
            .map_err(|e| ServiceError::Internal(format!("stream runtime could not start: {e}")))
    }

    fn handle(&self) -> ServiceResult<tokio::runtime::Handle> {
        self.0
            .as_ref()
            .map(|runtime| runtime.handle().clone())
            .ok_or_else(|| ServiceError::Internal("stream runtime stopped".into()))
    }
}

/// Runs `future` on `handle` and blocks the calling thread until it
/// finished (without entering the runtime, so a caller inside other async
/// code does not panic).
fn run_on<F, T>(handle: &tokio::runtime::Handle, future: F) -> ServiceResult<T>
where
    F: Future<Output = ServiceResult<T>> + Send + 'static,
    T: Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    handle.spawn(async move {
        let _ = sender.send(future.await);
    });
    receiver.recv().map_err(|_| {
        ServiceError::OutcomeUnknown("the stream task stopped before it reported".into())
    })?
}

impl Publishing {
    pub(super) fn new(options: StreamConnectOptions) -> Self {
        Self {
            options,
            publishers: HashMap::new(),
            runtime: None,
        }
    }

    /// Publishes `message` with the stream's publisher, connecting it first
    /// when there is none. The lock is not held while waiting for the
    /// destination.
    pub(super) fn publish(
        state: &Mutex<Self>,
        config: &StreamConfig,
        message: StreamMessage,
    ) -> ServiceResult<PublishReceipt> {
        let (handle, existing, options) = {
            let mut guard = lock(state);
            if guard.runtime.is_none() {
                guard.runtime = Some(StreamRuntime::start()?);
            }
            let handle = guard
                .runtime
                .as_ref()
                .ok_or_else(|| ServiceError::Internal("stream runtime missing".into()))?
                .handle()?;
            (
                handle,
                guard.publishers.get(&config.name).cloned(),
                guard.options.clone(),
            )
        };
        let publisher = match existing {
            Some(publisher) => publisher,
            None => {
                let owned = config.clone();
                let publisher =
                    run_on(
                        &handle,
                        async move { connect_publisher(&owned, &options).await },
                    )?;
                lock(state)
                    .publishers
                    .entry(config.name.clone())
                    .or_insert(publisher)
                    .clone()
            }
        };
        run_on(&handle, async move { publisher.publish(&message).await })
    }
}

#[cfg(any(
    feature = "stream-kafka",
    feature = "stream-nats",
    feature = "stream-kinesis"
))]
/// Whether `err` says the message was sent but not acknowledged: the
/// broker clients' own outcome-unknown errors (also behind a
/// `RetryExhausted`).
fn broker_outcome_unknown(err: &NetError) -> bool {
    #[cfg(feature = "stream-kafka")]
    if matches!(
        err.as_kafka(),
        Some(legalis_net::kafka::KafkaError::OutcomeUnknown { .. })
    ) {
        return true;
    }
    #[cfg(feature = "stream-nats")]
    if matches!(
        err.as_nats(),
        Some(legalis_net::nats::NatsError::PublishOutcomeUnknown { .. })
    ) {
        return true;
    }
    #[cfg(feature = "stream-kinesis")]
    if matches!(
        err.as_kinesis(),
        Some(legalis_net::kinesis::KinesisError::OutcomeUnknown { .. })
    ) {
        return true;
    }
    false
}

#[cfg(any(
    feature = "stream-kafka",
    feature = "stream-nats",
    feature = "stream-kinesis"
))]
/// Maps the protocol's own outcome-unknown errors to
/// [`ServiceError::OutcomeUnknown`]; everything else stays a network error.
fn map_net_error(err: NetError) -> ServiceError {
    if broker_outcome_unknown(&err) {
        return ServiceError::OutcomeUnknown(err.to_string());
    }
    ServiceError::from(err)
}

/// Maps a webhook delivery error; a POST that may have been processed
/// ([`NetError::is_outcome_unknown`]) is [`ServiceError::OutcomeUnknown`].
fn map_webhook_error(err: NetError) -> ServiceError {
    if err.is_outcome_unknown() {
        return ServiceError::OutcomeUnknown(format!(
            "{err} (the receiver may have the event: deliver it again with the same event id)"
        ));
    }
    ServiceError::from(err)
}

fn encode(message: &StreamMessage) -> ServiceResult<Vec<u8>> {
    serde_json::to_vec(message)
        .map_err(|e| ServiceError::Internal(format!("encoding a stream message: {e}")))
}

fn auth<'a>(config: &'a StreamConfig, key: &str) -> Option<&'a str> {
    config
        .auth
        .as_ref()
        .and_then(|auth| auth.get(key))
        .map(String::as_str)
        .filter(|value| !value.is_empty())
}

fn required<'a>(config: &'a StreamConfig, key: &str) -> ServiceResult<&'a str> {
    auth(config, key).ok_or_else(|| {
        ServiceError::not_configured(format!("auth key `{key}` of stream {}", config.name))
    })
}

/// Connects a publisher for `config`.
///
/// # Errors
///
/// [`ServiceError::Unsupported`] when the destination's cargo feature is
/// off; [`ServiceError::NotConfigured`] for a missing connection,
/// credential or secret; [`ServiceError::InvalidInput`] for a plain-text
/// connection without [`StreamConnectOptions::allow_plaintext`]; network
/// errors of the connection attempt.
pub async fn connect_publisher(
    config: &StreamConfig,
    options: &StreamConnectOptions,
) -> ServiceResult<Arc<dyn StreamPublisher>> {
    if config.connection.trim().is_empty() {
        return Err(ServiceError::not_configured(format!(
            "connection of stream {}",
            config.name
        )));
    }
    match config.destination {
        StreamDestination::Webhook => Ok(Arc::new(WebhookPublisher::connect(config, options)?)),
        StreamDestination::Kafka => kafka::connect(config, options).await,
        StreamDestination::Nats => nats::connect(config, options).await,
        StreamDestination::Kinesis => kinesis::connect(config, options),
    }
}

/// Signed webhook deliveries.
pub struct WebhookPublisher {
    sender: WebhookSender,
    url: String,
}

impl fmt::Debug for WebhookPublisher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookPublisher")
            .field("url", &legalis_net::redact::redact_url(&self.url))
            .finish_non_exhaustive()
    }
}

impl WebhookPublisher {
    /// A publisher for `config` (connection = receiver URL, auth `secret`).
    ///
    /// # Errors
    ///
    /// As [`connect_publisher`].
    pub fn connect(config: &StreamConfig, options: &StreamConnectOptions) -> ServiceResult<Self> {
        let url = config.connection.trim().to_string();
        if !(url.starts_with("https://") || (options.allow_plaintext && url.starts_with("http://")))
        {
            return Err(ServiceError::invalid(format!(
                "webhook URL of stream {} must be https:// (got {})",
                config.name,
                legalis_net::redact::redact_url(&url)
            )));
        }
        let secret = WebhookSecret::new(required(config, "secret")?.as_bytes().to_vec())?;
        Ok(Self {
            sender: WebhookSender::new(options.client()?, secret)?,
            url,
        })
    }
}

impl StreamPublisher for WebhookPublisher {
    fn publish<'a>(&'a self, message: &'a StreamMessage) -> PublishFuture<'a> {
        Box::pin(async move {
            let event = WebhookEvent::new(
                message.message_id.to_string(),
                encode(message)?,
                "application/json",
            )?;
            let report = self
                .sender
                .deliver(&self.url, &event)
                .await
                .map_err(map_webhook_error)?;
            Ok(PublishReceipt {
                destination: StreamDestination::Webhook,
                reference: format!("{} {}", report.event_id(), report.status()),
                duplicate: false,
            })
        })
    }
}

#[cfg(feature = "stream-kafka")]
mod kafka {
    use super::*;
    use legalis_net::kafka::{
        KafkaClient, KafkaProducer, KafkaTimeouts, ProducerOptions, Record, SaslCredentials,
    };

    /// Kafka producer of one topic (`acks=all`, idempotent).
    pub struct KafkaPublisher {
        pub(super) producer: KafkaProducer,
        pub(super) topic: String,
    }

    impl fmt::Debug for KafkaPublisher {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("KafkaPublisher")
                .field("topic", &self.topic)
                .finish_non_exhaustive()
        }
    }

    pub(super) async fn connect(
        config: &StreamConfig,
        options: &StreamConnectOptions,
    ) -> ServiceResult<Arc<dyn StreamPublisher>> {
        let bootstrap: Vec<String> = config
            .connection
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut builder = KafkaClient::builder(bootstrap).client_id("legalis-registry");
        if let Some(timeout) = options.ack_timeout {
            builder = builder.timeouts(KafkaTimeouts::new().request(timeout));
        }
        if let Some(policy) = &options.retry_policy {
            builder = builder.retry_policy(policy.clone());
        }
        if !options.allow_plaintext {
            builder = builder.tls(options.tls.clone());
        }
        if let Some(mechanism) = auth(config, "sasl_mechanism") {
            let user = required(config, "username")?;
            let password = required(config, "password")?;
            let credentials = match mechanism.to_ascii_uppercase().as_str() {
                "PLAIN" => SaslCredentials::plain(user, password),
                "SCRAM-SHA-256" => SaslCredentials::scram_sha256(user, password),
                "SCRAM-SHA-512" => SaslCredentials::scram_sha512(user, password),
                other => {
                    return Err(ServiceError::invalid(format!(
                        "unknown SASL mechanism {other:?}"
                    )));
                }
            };
            builder = builder.sasl(credentials);
            if options.allow_plaintext {
                builder = builder.allow_sasl_without_tls(true);
            }
        }
        let client = builder.connect().await?;
        let producer = client.producer(ProducerOptions::new())?;
        Ok(Arc::new(KafkaPublisher {
            producer,
            topic: config.topic.clone(),
        }))
    }

    impl StreamPublisher for KafkaPublisher {
        fn publish<'a>(&'a self, message: &'a StreamMessage) -> PublishFuture<'a> {
            Box::pin(async move {
                let record = Record::new(encode(message)?)
                    .key(message.statute_id.as_bytes().to_vec())
                    .header("legalis-message-id", message.message_id.to_string())
                    .header("legalis-event-type", message.event_type.clone());
                let metadata = self
                    .producer
                    .send(&self.topic, record)
                    .await
                    .map_err(map_net_error)?;
                let offset = metadata.offset().ok_or_else(|| {
                    ServiceError::OutcomeUnknown(format!(
                        "the broker acknowledged {} without an offset",
                        self.topic
                    ))
                })?;
                Ok(PublishReceipt {
                    destination: StreamDestination::Kafka,
                    reference: format!("{}/{}@{offset}", metadata.topic(), metadata.partition()),
                    duplicate: false,
                })
            })
        }
    }
}

#[cfg(not(feature = "stream-kafka"))]
mod kafka {
    use super::*;

    pub(super) async fn connect(
        _config: &StreamConfig,
        _options: &StreamConnectOptions,
    ) -> ServiceResult<Arc<dyn StreamPublisher>> {
        Err(ServiceError::unsupported(
            "Kafka streams (enable the `stream-kafka` feature of legalis-registry)",
        ))
    }
}

#[cfg(feature = "stream-nats")]
mod nats {
    use super::*;
    use legalis_net::nats::NatsClient;
    use legalis_net::nats::jetstream::{JetStream, PublishOptions};

    /// JetStream publisher of one subject.
    pub struct NatsPublisher {
        pub(super) jetstream: JetStream,
        pub(super) subject: String,
    }

    impl fmt::Debug for NatsPublisher {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("NatsPublisher")
                .field("subject", &self.subject)
                .finish_non_exhaustive()
        }
    }

    pub(super) async fn connect(
        config: &StreamConfig,
        options: &StreamConnectOptions,
    ) -> ServiceResult<Arc<dyn StreamPublisher>> {
        let url = config.connection.trim();
        let mut builder = NatsClient::builder_from_url(url)?;
        if !options.allow_plaintext || url.starts_with("tls://") {
            builder = builder.tls(options.tls.clone());
        }
        if let Some(token) = auth(config, "token") {
            builder = builder.token(token)?;
        } else if let Some(user) = auth(config, "username") {
            builder = builder.user_password(user, required(config, "password")?)?;
        }
        if options.allow_plaintext {
            builder = builder.allow_auth_without_tls(true);
        }
        let client = builder.connect().await?;
        let mut jetstream = client.jetstream();
        if let Some(timeout) = options.ack_timeout {
            jetstream = jetstream.timeout(timeout);
        }
        if let Some(policy) = &options.retry_policy {
            jetstream = jetstream.publish_attempts(policy.max_attempts_value().max(1));
        }
        Ok(Arc::new(NatsPublisher {
            jetstream,
            subject: config.topic.clone(),
        }))
    }

    impl StreamPublisher for NatsPublisher {
        fn publish<'a>(&'a self, message: &'a StreamMessage) -> PublishFuture<'a> {
            Box::pin(async move {
                let ack = self
                    .jetstream
                    .publish_with(
                        &self.subject,
                        PublishOptions::new().message_id(message.message_id.to_string()),
                        encode(message)?,
                    )
                    .await
                    .map_err(map_net_error)?;
                Ok(PublishReceipt {
                    destination: StreamDestination::Nats,
                    reference: format!("{}#{}", ack.stream(), ack.sequence()),
                    duplicate: ack.is_duplicate(),
                })
            })
        }
    }
}

#[cfg(not(feature = "stream-nats"))]
mod nats {
    use super::*;

    pub(super) async fn connect(
        _config: &StreamConfig,
        _options: &StreamConnectOptions,
    ) -> ServiceResult<Arc<dyn StreamPublisher>> {
        Err(ServiceError::unsupported(
            "NATS streams (enable the `stream-nats` feature of legalis-registry)",
        ))
    }
}

#[cfg(feature = "stream-kinesis")]
mod kinesis {
    use super::*;
    use legalis_net::kinesis::{KinesisClient, KinesisRecord};
    use legalis_net::sigv4::Credentials;

    /// Kinesis producer of one stream.
    pub struct KinesisPublisher {
        pub(super) client: KinesisClient,
        pub(super) stream: String,
    }

    impl fmt::Debug for KinesisPublisher {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("KinesisPublisher")
                .field("stream", &self.stream)
                .finish_non_exhaustive()
        }
    }

    pub(super) fn connect(
        config: &StreamConfig,
        options: &StreamConnectOptions,
    ) -> ServiceResult<Arc<dyn StreamPublisher>> {
        let mut credentials = Credentials::new(
            required(config, "access_key_id")?,
            required(config, "secret_access_key")?,
        );
        if let Some(token) = auth(config, "session_token") {
            credentials = credentials.with_session_token(token);
        }
        let mut builder = KinesisClient::builder(config.connection.trim(), credentials)
            .http_client(options.client()?);
        if let Some(policy) = &options.retry_policy {
            builder = builder.retry_policy(policy.clone());
        }
        if let Some(endpoint) = auth(config, "endpoint") {
            builder = builder
                .endpoint(endpoint)
                .allow_plain_http(options.allow_plaintext);
        }
        Ok(Arc::new(KinesisPublisher {
            client: builder.build()?,
            stream: config.topic.clone(),
        }))
    }

    impl StreamPublisher for KinesisPublisher {
        fn publish<'a>(&'a self, message: &'a StreamMessage) -> PublishFuture<'a> {
            Box::pin(async move {
                let record = KinesisRecord::new(message.statute_id.clone(), encode(message)?);
                let output = self
                    .client
                    .put_record(&self.stream, &record)
                    .await
                    .map_err(map_net_error)?;
                Ok(PublishReceipt {
                    destination: StreamDestination::Kinesis,
                    reference: format!("{}/{}", output.shard_id(), output.sequence_number()),
                    duplicate: false,
                })
            })
        }
    }
}

#[cfg(not(feature = "stream-kinesis"))]
mod kinesis {
    use super::*;

    pub(super) fn connect(
        _config: &StreamConfig,
        _options: &StreamConnectOptions,
    ) -> ServiceResult<Arc<dyn StreamPublisher>> {
        Err(ServiceError::unsupported(
            "Kinesis streams (enable the `stream-kinesis` feature of legalis-registry)",
        ))
    }
}

#[cfg(feature = "stream-kafka")]
pub use kafka::KafkaPublisher;
#[cfg(feature = "stream-kinesis")]
pub use kinesis::KinesisPublisher;
#[cfg(feature = "stream-nats")]
pub use nats::NatsPublisher;
