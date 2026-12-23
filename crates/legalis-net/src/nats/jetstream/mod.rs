//! JetStream: persisted streams, publishing with an acknowledgement, and
//! durable pull consumers with explicit acknowledgement (at-least-once
//! delivery).
//!
//! The client speaks the JetStream JSON API over request/reply
//! (`$JS.API.*`):
//!
//! * [`JetStream::publish`] attaches a `Nats-Msg-Id` (random unless
//!   given) and waits for the [`PubAck`]. If the acknowledgement is lost
//!   (timeout, no responders during a leader election, a reconnect), it
//!   sends the same message with the same id again, up to
//!   [`JetStream::publish_attempts`] times: within the stream's duplicate
//!   window the server stores it once and reports
//!   [`PubAck::is_duplicate`]. When every attempt fails, the error is
//!   [`NatsError::PublishOutcomeUnknown`] with the message id, so the
//!   caller can publish again under the same id instead of creating a
//!   duplicate.
//! * [`PullConsumer::fetch`] asks for a batch, and each [`JsMessage`] is
//!   acknowledged with [`JsMessage::ack`], [`JsMessage::nak`],
//!   [`JsMessage::in_progress`] or [`JsMessage::term`]. A message neither
//!   acknowledged nor terminated is delivered again after the consumer's
//!   `ack_wait`, so the consumer must tolerate duplicates.
//!
//! # Not provided
//!
//! Push consumers, ordered consumers, the key/value and object stores,
//! stream mirrors and sources, and the `$JS.API.STREAM.MSG.GET` direct
//! get are not implemented; [`JetStream::push_consumer`] returns
//! [`NatsError::Unsupported`] so callers find out at the call, not by
//! silence.
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::time::Duration;
//! use legalis_net::nats::NatsClient;
//! use legalis_net::nats::jetstream::{ConsumerConfig, StreamConfig};
//! use legalis_net::test_util::nats::MockNatsServer;
//!
//! let server = MockNatsServer::builder().jetstream(true).start()?;
//! let nats = NatsClient::connect_url(&server.url()).await?;
//! let js = nats.jetstream();
//! js.create_stream(&StreamConfig::new("EVENTS", ["events.>"])).await?;
//! let ack = js.publish("events.statute", b"enacted").await?;
//! assert_eq!(ack.sequence(), 1);
//!
//! let consumer = js
//!     .create_consumer("EVENTS", &ConsumerConfig::durable("indexer"))
//!     .await?;
//! for message in consumer.fetch(10, Duration::from_millis(200)).await? {
//!     assert_eq!(message.payload(), b"enacted");
//!     message.ack_confirmed().await?;
//! }
//! # Ok(())
//! # }
//! ```

mod consumer;
#[cfg(test)]
mod fuzz;
mod message;
mod types;

use std::time::Duration;

use serde::Deserialize;

pub use consumer::{MAX_FETCH_BATCH, PullConsumer, PushConsumer};
pub use message::{JsMessage, JsMetadata};
pub use types::{
    ConsumerConfig, ConsumerInfo, DeliverPolicy, PubAck, Retention, Storage, StreamConfig,
    StreamInfo,
};

use super::client::NatsClient;
use super::error::NatsError;
use super::headers::Headers;
use super::message::Message;
use super::proto::check_subject;
use crate::error::NetError;
use types::{RawConsumerInfo, RawStreamInfo, api_reply, check_name};

/// Default number of attempts of [`JetStream::publish`].
pub const DEFAULT_PUBLISH_ATTEMPTS: u32 = 3;

/// Options of [`JetStream::publish_with`].
///
/// ```
/// use legalis_net::nats::jetstream::PublishOptions;
///
/// let options = PublishOptions::new()
///     .message_id("statute-42-v3")
///     .expected_stream("EVENTS");
/// assert_eq!(options.message_id_value(), Some("statute-42-v3"));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishOptions {
    message_id: Option<String>,
    expected_stream: Option<String>,
    expected_last_sequence: Option<u64>,
    headers: Option<Headers>,
}

impl PublishOptions {
    /// No options: a random message id, no expectations.
    pub fn new() -> Self {
        Self::default()
    }

    /// The `Nats-Msg-Id` used for de-duplication (default: 22 random
    /// characters). Use a business key to make republishing idempotent
    /// across processes.
    pub fn message_id(mut self, id: impl Into<String>) -> Self {
        self.message_id = Some(id.into());
        self
    }

    /// Refuse unless the subject belongs to this stream.
    pub fn expected_stream(mut self, stream: impl Into<String>) -> Self {
        self.expected_stream = Some(stream.into());
        self
    }

    /// Refuse unless the stream's last sequence is this (optimistic
    /// concurrency).
    pub fn expected_last_sequence(mut self, sequence: u64) -> Self {
        self.expected_last_sequence = Some(sequence);
        self
    }

    /// Further headers.
    pub fn headers(mut self, headers: Headers) -> Self {
        self.headers = Some(headers);
        self
    }

    /// The message id, if set.
    pub fn message_id_value(&self) -> Option<&str> {
        self.message_id.as_deref()
    }
}

/// The JetStream API of a [`NatsClient`].
#[derive(Debug, Clone)]
pub struct JetStream {
    client: NatsClient,
    prefix: String,
    timeout: Duration,
    publish_attempts: u32,
}

impl NatsClient {
    /// The JetStream API of this connection (`$JS.API`).
    pub fn jetstream(&self) -> JetStream {
        JetStream {
            client: self.clone(),
            prefix: "$JS.API".to_string(),
            timeout: self.handle.shared.settings.timeouts.request_timeout(),
            publish_attempts: DEFAULT_PUBLISH_ATTEMPTS,
        }
    }
}

#[derive(Debug, Deserialize)]
struct DeleteReply {
    #[serde(default)]
    success: bool,
}

impl JetStream {
    /// Use the API of JetStream domain `domain` (`$JS.<domain>.API`).
    ///
    /// # Errors
    ///
    /// [`NatsError::InvalidRequest`] for a name that is not a subject
    /// token.
    pub fn with_domain(mut self, domain: &str) -> Result<Self, NetError> {
        check_name("domain", domain)?;
        self.prefix = format!("$JS.{domain}.API");
        Ok(self)
    }

    /// The deadline of each API call (default: the client's request
    /// timeout).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// How often [`Self::publish`] sends a message whose acknowledgement
    /// was lost (default [`DEFAULT_PUBLISH_ATTEMPTS`]; at least 1).
    pub fn publish_attempts(mut self, attempts: u32) -> Self {
        self.publish_attempts = attempts.max(1);
        self
    }

    /// The underlying client.
    pub fn client(&self) -> &NatsClient {
        &self.client
    }

    pub(crate) fn timeout_value(&self) -> Duration {
        self.timeout
    }

    pub(crate) fn api_subject(&self, tail: &str) -> String {
        format!("{}.{tail}", self.prefix)
    }

    /// Call `$JS.API.<tail>` with a JSON body and parse the reply.
    pub(crate) async fn api<T: for<'de> Deserialize<'de>>(
        &self,
        tail: &str,
        body: &[u8],
    ) -> Result<T, NetError> {
        let subject = self.api_subject(tail);
        let reply = self
            .client
            .request_with(&subject, None, body, self.timeout)
            .await
            .map_err(|e| match e.as_nats() {
                // No responders on the API means JetStream is not enabled
                // for this account (or not reachable).
                Some(NatsError::NoResponders { .. }) => NetError::from(NatsError::JetStream {
                    code: 503,
                    err_code: 0,
                    description: "JetStream not enabled or not available".into(),
                }),
                _ => e,
            })?;
        Ok(api_reply(tail, reply.payload())?)
    }

    /// Create a stream, or confirm one with the same configuration.
    ///
    /// # Errors
    ///
    /// [`NatsError::JetStream`] (`10058` a stream with another
    /// configuration exists, ...); [`NatsError::InvalidRequest`] for an
    /// invalid name.
    pub async fn create_stream(&self, config: &StreamConfig) -> Result<StreamInfo, NetError> {
        check_name("stream", config.name())?;
        let body = config.to_json().to_string();
        let raw: RawStreamInfo = self
            .api(&format!("STREAM.CREATE.{}", config.name()), body.as_bytes())
            .await?;
        Ok(raw.into())
    }

    /// Change a stream's configuration.
    ///
    /// # Errors
    ///
    /// As [`Self::create_stream`].
    pub async fn update_stream(&self, config: &StreamConfig) -> Result<StreamInfo, NetError> {
        check_name("stream", config.name())?;
        let body = config.to_json().to_string();
        let raw: RawStreamInfo = self
            .api(&format!("STREAM.UPDATE.{}", config.name()), body.as_bytes())
            .await?;
        Ok(raw.into())
    }

    /// A stream's configuration and state.
    ///
    /// # Errors
    ///
    /// [`NatsError::JetStream`] with code 404 / `10059` when it does not
    /// exist.
    pub async fn stream_info(&self, name: &str) -> Result<StreamInfo, NetError> {
        check_name("stream", name)?;
        let raw: RawStreamInfo = self.api(&format!("STREAM.INFO.{name}"), b"").await?;
        Ok(raw.into())
    }

    /// Delete a stream and its messages.
    ///
    /// # Errors
    ///
    /// As [`Self::stream_info`]; [`NatsError::UnexpectedReply`] when the
    /// server does not confirm.
    pub async fn delete_stream(&self, name: &str) -> Result<(), NetError> {
        check_name("stream", name)?;
        let tail = format!("STREAM.DELETE.{name}");
        let reply: DeleteReply = self.api(&tail, b"").await?;
        if !reply.success {
            return Err(NatsError::UnexpectedReply {
                api: tail,
                reason: "success is not true".into(),
            }
            .into());
        }
        Ok(())
    }

    /// Create a durable pull consumer, or bind to one with the same
    /// configuration.
    ///
    /// # Errors
    ///
    /// [`NatsError::JetStream`] (stream not found, a consumer with another
    /// configuration exists, ...); [`NatsError::InvalidRequest`].
    pub async fn create_consumer(
        &self,
        stream: &str,
        config: &ConsumerConfig,
    ) -> Result<PullConsumer, NetError> {
        check_name("stream", stream)?;
        check_name("consumer", config.name())?;
        let body = config.to_json(stream).to_string();
        let raw: RawConsumerInfo = self
            .api(
                &format!("CONSUMER.CREATE.{stream}.{}", config.name()),
                body.as_bytes(),
            )
            .await?;
        let info = ConsumerInfo::from(raw);
        Ok(PullConsumer::new(
            self.clone(),
            info.stream().to_string(),
            info.name().to_string(),
        ))
    }

    /// Bind to an existing consumer.
    ///
    /// # Errors
    ///
    /// [`NatsError::JetStream`] with code 404 / `10014` when it does not
    /// exist.
    pub async fn consumer(&self, stream: &str, name: &str) -> Result<PullConsumer, NetError> {
        let info = self.consumer_info(stream, name).await?;
        Ok(PullConsumer::new(
            self.clone(),
            info.stream().to_string(),
            info.name().to_string(),
        ))
    }

    /// A consumer's state.
    ///
    /// # Errors
    ///
    /// As [`Self::consumer`].
    pub async fn consumer_info(&self, stream: &str, name: &str) -> Result<ConsumerInfo, NetError> {
        check_name("stream", stream)?;
        check_name("consumer", name)?;
        let raw: RawConsumerInfo = self
            .api(&format!("CONSUMER.INFO.{stream}.{name}"), b"")
            .await?;
        Ok(raw.into())
    }

    /// Delete a consumer.
    ///
    /// # Errors
    ///
    /// As [`Self::consumer`].
    pub async fn delete_consumer(&self, stream: &str, name: &str) -> Result<(), NetError> {
        check_name("stream", stream)?;
        check_name("consumer", name)?;
        let tail = format!("CONSUMER.DELETE.{stream}.{name}");
        let reply: DeleteReply = self.api(&tail, b"").await?;
        if !reply.success {
            return Err(NatsError::UnexpectedReply {
                api: tail,
                reason: "success is not true".into(),
            }
            .into());
        }
        Ok(())
    }

    /// Push consumers are not implemented; use [`PullConsumer`].
    ///
    /// # Errors
    ///
    /// Always [`NatsError::Unsupported`].
    pub async fn push_consumer(
        &self,
        _stream: &str,
        _name: &str,
    ) -> Result<PushConsumer, NetError> {
        Err(NatsError::Unsupported {
            what: "JetStream push consumers (use a pull consumer)".into(),
        }
        .into())
    }

    /// Publish into the stream that captures `subject` and wait for its
    /// acknowledgement, with a random `Nats-Msg-Id`.
    ///
    /// # Errors
    ///
    /// As [`Self::publish_with`].
    pub async fn publish(
        &self,
        subject: &str,
        payload: impl AsRef<[u8]>,
    ) -> Result<PubAck, NetError> {
        self.publish_with(subject, PublishOptions::new(), payload)
            .await
    }

    /// Publish with options. A lost acknowledgement (timeout, no
    /// responders, disconnect) is retried with the same message id.
    ///
    /// # Errors
    ///
    /// [`NatsError::JetStream`] when the stream refuses the message (no
    /// stream for the subject: 503 / no responders; a failed expectation:
    /// 400 with `10060` / `10071`; limits reached);
    /// [`NatsError::PublishOutcomeUnknown`], carrying the message id to
    /// publish again with, when no acknowledgement arrived within the
    /// attempts (timeouts, lost connections); the errors of
    /// [`NatsClient::publish_with`].
    pub async fn publish_with(
        &self,
        subject: &str,
        options: PublishOptions,
        payload: impl AsRef<[u8]>,
    ) -> Result<PubAck, NetError> {
        check_subject(subject, false).map_err(NatsError::invalid)?;
        let mut headers = options.headers.unwrap_or_default();
        let id = match options.message_id {
            Some(id) => id,
            None => self.client.handle.token()?,
        };
        headers.insert("Nats-Msg-Id", id.clone());
        if let Some(stream) = options.expected_stream {
            headers.insert("Nats-Expected-Stream", stream);
        }
        if let Some(sequence) = options.expected_last_sequence {
            headers.insert("Nats-Expected-Last-Sequence", sequence.to_string());
        }
        let payload = payload.as_ref();
        let mut attempt = 1;
        loop {
            let outcome = self
                .client
                .request_with(subject, Some(&headers), payload, self.timeout)
                .await;
            let transient = match &outcome {
                Ok(_) => false,
                Err(e) => match e.as_nats() {
                    Some(NatsError::NoResponders { .. } | NatsError::Disconnected { .. }) => true,
                    Some(_) => false,
                    None => matches!(e, NetError::Timeout { .. }),
                },
            };
            if transient && attempt < self.publish_attempts {
                attempt += 1;
                tracing::debug!(
                    subject,
                    attempt,
                    "JetStream publish acknowledgement lost; sending again"
                );
                continue;
            }
            let reply: Message = outcome.map_err(|e| match e.as_nats() {
                Some(NatsError::NoResponders { .. }) => NetError::from(NatsError::JetStream {
                    code: 503,
                    err_code: 0,
                    description: format!("no stream captures {subject}"),
                }),
                _ if transient => NetError::from(NatsError::PublishOutcomeUnknown {
                    message_id: id.clone(),
                    reason: e.to_string(),
                }),
                _ => e,
            })?;
            return Ok(api_reply("publish", reply.payload())?);
        }
    }
}
