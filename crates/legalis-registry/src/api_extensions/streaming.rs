//! Publishing registry events to Kafka, NATS JetStream, Kinesis and signed
//! webhooks; see [`publishers`] for the wire form, the acknowledgement of
//! each destination and the configuration keys.

use super::*;
use std::fmt;
use std::sync::{Arc, Mutex};

use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::lock;

pub mod publishers;

#[cfg(feature = "stream-kafka")]
pub use publishers::KafkaPublisher;
#[cfg(feature = "stream-kinesis")]
pub use publishers::KinesisPublisher;
#[cfg(feature = "stream-nats")]
pub use publishers::NatsPublisher;
pub use publishers::{
    PublishFuture, PublishReceipt, StreamConnectOptions, StreamPublisher, WebhookPublisher,
    connect_publisher,
};

/// Stream destination type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamDestination {
    /// Apache Kafka
    Kafka,
    /// NATS messaging
    Nats,
    /// Amazon Kinesis
    Kinesis,
    /// Custom webhook
    Webhook,
}

/// Stream configuration. Its `Debug` form shows the keys of `auth` but
/// not their values.
#[derive(Clone, Serialize, Deserialize)]
pub struct StreamConfig {
    /// Stream name
    pub name: String,
    /// Destination type
    pub destination: StreamDestination,
    /// Connection string (URL, broker address, etc.)
    pub connection: String,
    /// Topic/subject name
    pub topic: String,
    /// Optional authentication
    pub auth: Option<HashMap<String, String>>,
    /// Buffer size
    pub buffer_size: usize,
    /// Enable/disable flag
    pub enabled: bool,
}

impl fmt::Debug for StreamConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let auth_keys: Option<Vec<&String>> = self.auth.as_ref().map(|auth| {
            let mut keys: Vec<&String> = auth.keys().collect();
            keys.sort();
            keys
        });
        f.debug_struct("StreamConfig")
            .field("name", &self.name)
            .field("destination", &self.destination)
            .field(
                "connection",
                &legalis_net::redact::redact_url(&self.connection),
            )
            .field("topic", &self.topic)
            .field("auth_keys", &auth_keys)
            .field("buffer_size", &self.buffer_size)
            .field("enabled", &self.enabled)
            .finish()
    }
}

impl StreamConfig {
    /// Creates a new stream configuration.
    pub fn new(
        name: impl Into<String>,
        destination: StreamDestination,
        connection: impl Into<String>,
        topic: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            destination,
            connection: connection.into(),
            topic: topic.into(),
            auth: None,
            buffer_size: 1000,
            enabled: true,
        }
    }

    /// Adds authentication.
    pub fn with_auth(mut self, auth: HashMap<String, String>) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Sets buffer size.
    pub fn with_buffer_size(mut self, size: usize) -> Self {
        self.buffer_size = size;
        self
    }

    /// Sets enabled flag.
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// Event stream message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamMessage {
    /// Message ID
    pub message_id: Uuid,
    /// Event type
    pub event_type: String,
    /// Statute ID
    pub statute_id: String,
    /// Event payload (JSON)
    pub payload: String,
    /// Timestamp
    pub timestamp: DateTime<Utc>,
    /// Metadata
    pub metadata: HashMap<String, String>,
}

impl StreamMessage {
    /// Creates a new stream message.
    pub fn new(
        event_type: impl Into<String>,
        statute_id: impl Into<String>,
        payload: impl Into<String>,
    ) -> Self {
        Self {
            message_id: Uuid::new_v4(),
            event_type: event_type.into(),
            statute_id: statute_id.into(),
            payload: payload.into(),
            timestamp: Utc::now(),
            metadata: HashMap::new(),
        }
    }

    /// Adds metadata.
    pub fn with_metadata(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }
}

/// Event stream manager: named streams, each publishing to its
/// destination ([`publishers`]).
///
/// A stream's publisher is connected on its first publish and kept; the
/// connections run on a runtime owned by the manager (shared by its
/// clones), so the synchronous [`EventStreamManager::try_publish`] works
/// from plain threads and from inside async code alike (it blocks the
/// calling thread until the destination acknowledged).
#[derive(Debug, Clone)]
pub struct EventStreamManager {
    /// Stream configurations
    configs: HashMap<String, StreamConfig>,
    /// Published message count by stream
    message_count: HashMap<String, usize>,
    publishing: Arc<Mutex<publishers::Publishing>>,
}

impl EventStreamManager {
    /// Creates a new event stream manager.
    pub fn new() -> Self {
        Self {
            configs: HashMap::new(),
            message_count: HashMap::new(),
            publishing: Arc::new(Mutex::new(publishers::Publishing::new(
                StreamConnectOptions::new(),
            ))),
        }
    }

    /// Connects destinations with `options` (TLS roots, HTTP client,
    /// plain-text opt-in). Publishers already connected are kept.
    #[must_use]
    pub fn with_connect_options(self, options: StreamConnectOptions) -> Self {
        lock(&self.publishing).options = options;
        self
    }

    /// Publishes stream `name` through `publisher` instead of connecting
    /// one from the stream's configuration.
    pub fn set_publisher(&self, name: impl Into<String>, publisher: Arc<dyn StreamPublisher>) {
        lock(&self.publishing)
            .publishers
            .insert(name.into(), publisher);
    }

    /// Adds a stream configuration (replacing one of the same name and its
    /// publisher).
    pub fn add_stream(&mut self, config: StreamConfig) {
        let name = config.name.clone();
        lock(&self.publishing).publishers.remove(&name);
        self.configs.insert(name.clone(), config);
        self.message_count.insert(name, 0);
    }

    /// Removes a stream configuration.
    pub fn remove_stream(&mut self, name: &str) -> bool {
        self.message_count.remove(name);
        lock(&self.publishing).publishers.remove(name);
        self.configs.remove(name).is_some()
    }

    /// Gets a stream configuration.
    pub fn get_stream(&self, name: &str) -> Option<&StreamConfig> {
        self.configs.get(name)
    }

    /// Lists all streams.
    pub fn list_streams(&self) -> Vec<&StreamConfig> {
        self.configs.values().collect()
    }

    /// Publishes a message to a stream; see [`Self::try_publish`]. The
    /// error is the text of its error.
    ///
    /// # Errors
    ///
    /// As [`Self::try_publish`].
    pub fn publish(&mut self, stream_name: &str, message: StreamMessage) -> Result<(), String> {
        self.try_publish(stream_name, message)
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// Publishes `message` to stream `stream_name` and waits for the
    /// destination's acknowledgement; the stream's count grows only then.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown stream,
    /// [`ServiceError::Refused`] for a disabled one; the errors of
    /// [`connect_publisher`]; [`ServiceError::OutcomeUnknown`] when the
    /// message was sent but no acknowledgement arrived (it may have been
    /// stored: publish it again only where the destination de-duplicates,
    /// as NATS does by message id); network errors and refusals of the
    /// destination otherwise.
    pub fn try_publish(
        &mut self,
        stream_name: &str,
        message: StreamMessage,
    ) -> ServiceResult<PublishReceipt> {
        let config = self
            .configs
            .get(stream_name)
            .ok_or_else(|| ServiceError::invalid(format!("stream '{stream_name}' not found")))?
            .clone();
        if !config.enabled {
            return Err(ServiceError::Refused(format!(
                "stream '{stream_name}' is disabled"
            )));
        }
        let receipt = publishers::Publishing::publish(&self.publishing, &config, message)?;
        *self
            .message_count
            .entry(stream_name.to_string())
            .or_insert(0) += 1;
        Ok(receipt)
    }

    /// Gets message count for a stream.
    pub fn get_message_count(&self, stream_name: &str) -> usize {
        self.message_count.get(stream_name).copied().unwrap_or(0)
    }

    /// Resets message count for a stream.
    pub fn reset_count(&mut self, stream_name: &str) {
        if let Some(count) = self.message_count.get_mut(stream_name) {
            *count = 0;
        }
    }
}

impl Default for EventStreamManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
