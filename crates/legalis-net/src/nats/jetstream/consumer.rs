//! Durable pull consumers.

use std::time::Duration;

use serde_json::json;

use super::JetStream;
use super::message::JsMessage;
use super::types::ConsumerInfo;
use crate::error::NetError;
use crate::nats::error::NatsError;
use crate::nats::subscription::SubscriptionEvent;

/// Largest batch one [`PullConsumer::fetch`] asks for.
pub const MAX_FETCH_BATCH: usize = 10_000;

/// Extra time beyond the pull's expiry before the client stops waiting
/// for the server's end-of-batch status.
const EXPIRY_MARGIN: Duration = Duration::from_millis(500);

/// A push consumer (the server sends messages to a subject). Not
/// implemented: [`JetStream::push_consumer`] always returns
/// [`NatsError::Unsupported`]; the type exists so that implementing it
/// later does not change that method's signature.
#[derive(Debug)]
pub struct PushConsumer {
    _private: (),
}

/// A durable pull consumer with explicit acknowledgement.
#[derive(Debug, Clone)]
pub struct PullConsumer {
    js: JetStream,
    stream: String,
    name: String,
}

impl PullConsumer {
    pub(crate) fn new(js: JetStream, stream: String, name: String) -> Self {
        Self { js, stream, name }
    }

    /// The stream.
    pub fn stream(&self) -> &str {
        &self.stream
    }

    /// The consumer name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The consumer's state.
    ///
    /// # Errors
    ///
    /// As [`JetStream::consumer_info`].
    pub async fn info(&self) -> Result<ConsumerInfo, NetError> {
        self.js.consumer_info(&self.stream, &self.name).await
    }

    /// Ask for up to `batch` messages and wait up to `expires` for them.
    /// Returns what arrived: a full batch, fewer when the wait ended, or
    /// none.
    ///
    /// Messages that arrive after the call returned (a slow server) stay
    /// unacknowledged and are delivered again after `ack_wait`.
    ///
    /// # Errors
    ///
    /// [`NatsError::InvalidRequest`] for a batch of 0 or above
    /// [`MAX_FETCH_BATCH`], or `expires` below 1 ms;
    /// [`NatsError::JetStream`] for a refusal (409: consumer deleted,
    /// too many waiting pulls, ...; 503: JetStream unavailable);
    /// [`NatsError::Disconnected`] when the connection was lost before
    /// anything arrived (what did arrive is returned instead).
    pub async fn fetch(&self, batch: usize, expires: Duration) -> Result<Vec<JsMessage>, NetError> {
        if batch == 0 || batch > MAX_FETCH_BATCH {
            return Err(
                NatsError::invalid(format!("a batch of 1 to {MAX_FETCH_BATCH} messages")).into(),
            );
        }
        if expires < Duration::from_millis(1) {
            return Err(NatsError::invalid("a pull must wait at least 1 ms").into());
        }
        let client = self.js.client();
        let inbox = client.new_inbox()?;
        let mut subscription = client.subscribe(&inbox).await?;
        let nanos = u64::try_from(expires.as_nanos()).unwrap_or(u64::MAX);
        let body = json!({ "batch": batch, "expires": nanos }).to_string();
        let subject = self
            .js
            .api_subject(&format!("CONSUMER.MSG.NEXT.{}.{}", self.stream, self.name));
        client
            .publish_with(&subject, Some(&inbox), None, body.as_bytes())
            .await?;
        let deadline = tokio::time::Instant::now() + expires + EXPIRY_MARGIN;
        let mut messages = Vec::new();
        while messages.len() < batch {
            let event = match tokio::time::timeout_at(deadline, subscription.next_event()).await {
                Err(_) => break,
                Ok(None) => {
                    if messages.is_empty() {
                        return Err(NatsError::Closed.into());
                    }
                    break;
                }
                Ok(Some(event)) => event,
            };
            let message = match event {
                SubscriptionEvent::Message(message) => message,
                // The pull request was bound to the old connection.
                SubscriptionEvent::Reconnected => {
                    if messages.is_empty() {
                        return Err(NatsError::disconnected("fetch").into());
                    }
                    break;
                }
                SubscriptionEvent::Dropped { .. } => continue,
            };
            match message.status() {
                None => {
                    messages.push(JsMessage::new(
                        message,
                        client.clone(),
                        self.js.timeout_value(),
                    )?);
                }
                // Idle heartbeat.
                Some(100) => {}
                // No messages (no_wait), or the pull expired.
                Some(404 | 408) => break,
                Some(code) => {
                    let description = message
                        .headers()
                        .and_then(|h| h.description())
                        .unwrap_or_default()
                        .to_string();
                    // 409 "Message Size Exceeds MaxBytes" / "Batch Completed"
                    // end the pull without an error.
                    if code == 409 && description.to_ascii_lowercase().contains("completed") {
                        break;
                    }
                    if !messages.is_empty() {
                        tracing::debug!(
                            code,
                            description,
                            "pull ended with a status after messages"
                        );
                        break;
                    }
                    return Err(NatsError::JetStream {
                        code,
                        err_code: 0,
                        description,
                    }
                    .into());
                }
            }
        }
        subscription.unsubscribe();
        Ok(messages)
    }
}
