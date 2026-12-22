//! JetStream configuration and API reply types.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::nats::error::NatsError;

fn nanos(d: Duration) -> i64 {
    i64::try_from(d.as_nanos()).unwrap_or(i64::MAX)
}

fn from_nanos(n: i64) -> Duration {
    Duration::from_nanos(u64::try_from(n).unwrap_or(0))
}

/// Check a stream or consumer name: 1 to 255 bytes, no whitespace, `.`,
/// `*`, `>`, path separators or control characters (they would change
/// the API subject).
pub(crate) fn check_name(what: &str, name: &str) -> Result<(), NatsError> {
    let bad =
        |c: char| c.is_whitespace() || c.is_control() || matches!(c, '.' | '*' | '>' | '/' | '\\');
    if name.is_empty() || name.len() > 255 || name.chars().any(bad) {
        return Err(NatsError::invalid(format!(
            "a {what} name must be 1 to 255 characters without whitespace, '.', '*', '>', '/' or '\\'"
        )));
    }
    Ok(())
}

/// How a stream keeps messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Retention {
    /// Until the limits (count, bytes, age) are reached (default).
    #[default]
    Limits,
    /// While a consumer is interested.
    Interest,
    /// Until acknowledged by one consumer (a work queue).
    WorkQueue,
}

impl Retention {
    fn as_str(self) -> &'static str {
        match self {
            Self::Limits => "limits",
            Self::Interest => "interest",
            Self::WorkQueue => "workqueue",
        }
    }
}

/// Where a stream stores messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Storage {
    /// On disk (default).
    #[default]
    File,
    /// In memory.
    Memory,
}

/// The configuration of a stream.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::nats::jetstream::{Retention, StreamConfig};
///
/// let config = StreamConfig::new("EVENTS", ["events.>"])
///     .retention(Retention::WorkQueue)
///     .max_age(Duration::from_secs(86_400))
///     .duplicate_window(Duration::from_secs(120));
/// assert_eq!(config.name(), "EVENTS");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamConfig {
    name: String,
    subjects: Vec<String>,
    retention: Retention,
    storage: Storage,
    max_messages: Option<i64>,
    max_bytes: Option<i64>,
    max_age: Option<Duration>,
    duplicate_window: Option<Duration>,
    replicas: u32,
}

impl StreamConfig {
    /// A stream named `name` capturing `subjects` (wildcards allowed).
    pub fn new<I, S>(name: impl Into<String>, subjects: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            name: name.into(),
            subjects: subjects.into_iter().map(Into::into).collect(),
            retention: Retention::Limits,
            storage: Storage::File,
            max_messages: None,
            max_bytes: None,
            max_age: None,
            duplicate_window: None,
            replicas: 1,
        }
    }

    /// Retention policy.
    pub fn retention(mut self, retention: Retention) -> Self {
        self.retention = retention;
        self
    }

    /// Storage.
    pub fn storage(mut self, storage: Storage) -> Self {
        self.storage = storage;
        self
    }

    /// Most messages kept.
    pub fn max_messages(mut self, count: i64) -> Self {
        self.max_messages = Some(count);
        self
    }

    /// Most bytes kept.
    pub fn max_bytes(mut self, bytes: i64) -> Self {
        self.max_bytes = Some(bytes);
        self
    }

    /// Oldest message kept.
    pub fn max_age(mut self, age: Duration) -> Self {
        self.max_age = Some(age);
        self
    }

    /// The window in which a repeated `Nats-Msg-Id` is recognised as a
    /// duplicate (server default 2 minutes).
    pub fn duplicate_window(mut self, window: Duration) -> Self {
        self.duplicate_window = Some(window);
        self
    }

    /// Number of replicas in a cluster.
    pub fn replicas(mut self, replicas: u32) -> Self {
        self.replicas = replicas.max(1);
        self
    }

    /// The stream name.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut doc = json!({
            "name": self.name,
            "subjects": self.subjects,
            "retention": self.retention.as_str(),
            "storage": match self.storage { Storage::File => "file", Storage::Memory => "memory" },
            "num_replicas": self.replicas,
        });
        if let Some(n) = self.max_messages {
            doc["max_msgs"] = json!(n);
        }
        if let Some(n) = self.max_bytes {
            doc["max_bytes"] = json!(n);
        }
        if let Some(d) = self.max_age {
            doc["max_age"] = json!(nanos(d));
        }
        if let Some(d) = self.duplicate_window {
            doc["duplicate_window"] = json!(nanos(d));
        }
        doc
    }
}

/// Where a new consumer starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DeliverPolicy {
    /// From the first message (default).
    #[default]
    All,
    /// Only messages published after the consumer was created.
    New,
    /// From the last message.
    Last,
    /// From this stream sequence.
    ByStartSequence(u64),
}

/// The configuration of a durable pull consumer with explicit
/// acknowledgement.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::nats::jetstream::ConsumerConfig;
///
/// let config = ConsumerConfig::durable("workers")
///     .filter_subject("events.statutes.>")
///     .ack_wait(Duration::from_secs(30))
///     .max_deliver(5);
/// assert_eq!(config.name(), "workers");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConsumerConfig {
    name: String,
    description: Option<String>,
    filter_subject: Option<String>,
    deliver_policy: DeliverPolicy,
    ack_wait: Option<Duration>,
    max_deliver: Option<i64>,
    max_ack_pending: Option<i64>,
}

impl ConsumerConfig {
    /// A durable consumer named `name` (it survives disconnects and is
    /// shared by every client that binds to it).
    pub fn durable(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: None,
            filter_subject: None,
            deliver_policy: DeliverPolicy::All,
            ack_wait: None,
            max_deliver: None,
            max_ack_pending: None,
        }
    }

    /// A description.
    pub fn description(mut self, text: impl Into<String>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// Only messages on this subject (wildcards allowed).
    pub fn filter_subject(mut self, subject: impl Into<String>) -> Self {
        self.filter_subject = Some(subject.into());
        self
    }

    /// Where to start.
    pub fn deliver_policy(mut self, policy: DeliverPolicy) -> Self {
        self.deliver_policy = policy;
        self
    }

    /// How long the server waits for an acknowledgement before it
    /// delivers the message again (server default 30 s).
    pub fn ack_wait(mut self, wait: Duration) -> Self {
        self.ack_wait = Some(wait);
        self
    }

    /// Most deliveries of one message (server default unlimited).
    pub fn max_deliver(mut self, count: i64) -> Self {
        self.max_deliver = Some(count);
        self
    }

    /// Most messages delivered and not yet acknowledged.
    pub fn max_ack_pending(mut self, count: i64) -> Self {
        self.max_ack_pending = Some(count);
        self
    }

    /// The consumer name.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn to_json(&self, stream: &str) -> Value {
        let mut config = json!({
            "durable_name": self.name,
            "name": self.name,
            "ack_policy": "explicit",
            "replay_policy": "instant",
        });
        match self.deliver_policy {
            DeliverPolicy::All => config["deliver_policy"] = json!("all"),
            DeliverPolicy::New => config["deliver_policy"] = json!("new"),
            DeliverPolicy::Last => config["deliver_policy"] = json!("last"),
            DeliverPolicy::ByStartSequence(seq) => {
                config["deliver_policy"] = json!("by_start_sequence");
                config["opt_start_seq"] = json!(seq);
            }
        }
        if let Some(d) = &self.description {
            config["description"] = json!(d);
        }
        if let Some(s) = &self.filter_subject {
            config["filter_subject"] = json!(s);
        }
        if let Some(d) = self.ack_wait {
            config["ack_wait"] = json!(nanos(d));
        }
        if let Some(n) = self.max_deliver {
            config["max_deliver"] = json!(n);
        }
        if let Some(n) = self.max_ack_pending {
            config["max_ack_pending"] = json!(n);
        }
        json!({ "stream_name": stream, "config": config })
    }
}

/// The server's acknowledgement of a JetStream publish.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PubAck {
    stream: String,
    #[serde(rename = "seq")]
    sequence: u64,
    #[serde(default)]
    duplicate: bool,
    #[serde(default)]
    domain: Option<String>,
}

impl PubAck {
    /// The stream that stored the message.
    pub fn stream(&self) -> &str {
        &self.stream
    }

    /// Its sequence number in the stream.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Whether the message id was seen before within the duplicate
    /// window, so this publish stored nothing new.
    pub fn is_duplicate(&self) -> bool {
        self.duplicate
    }

    /// The JetStream domain, if any.
    pub fn domain(&self) -> Option<&str> {
        self.domain.as_deref()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct RawStreamState {
    messages: u64,
    bytes: u64,
    first_seq: u64,
    last_seq: u64,
    consumer_count: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct RawStreamConfig {
    name: String,
    subjects: Vec<String>,
    duplicate_window: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RawStreamInfo {
    config: RawStreamConfig,
    #[serde(default)]
    state: RawStreamState,
}

/// A stream's configuration and state, as the server reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamInfo {
    /// The stream name.
    name: String,
    /// Its subjects.
    subjects: Vec<String>,
    /// The duplicate window.
    duplicate_window: Duration,
    /// Messages stored.
    messages: u64,
    /// Bytes stored.
    bytes: u64,
    /// The first sequence stored.
    first_sequence: u64,
    /// The last sequence stored.
    last_sequence: u64,
    /// Number of consumers.
    consumers: u64,
}

impl StreamInfo {
    /// The stream name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its subjects.
    pub fn subjects(&self) -> &[String] {
        &self.subjects
    }

    /// The duplicate window.
    pub fn duplicate_window(&self) -> Duration {
        self.duplicate_window
    }

    /// Messages stored.
    pub fn messages(&self) -> u64 {
        self.messages
    }

    /// Bytes stored.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The first sequence stored.
    pub fn first_sequence(&self) -> u64 {
        self.first_sequence
    }

    /// The last sequence stored.
    pub fn last_sequence(&self) -> u64 {
        self.last_sequence
    }

    /// Number of consumers.
    pub fn consumers(&self) -> u64 {
        self.consumers
    }
}

impl From<RawStreamInfo> for StreamInfo {
    fn from(raw: RawStreamInfo) -> Self {
        Self {
            name: raw.config.name,
            subjects: raw.config.subjects,
            duplicate_window: from_nanos(raw.config.duplicate_window),
            messages: raw.state.messages,
            bytes: raw.state.bytes,
            first_sequence: raw.state.first_seq,
            last_sequence: raw.state.last_seq,
            consumers: raw.state.consumer_count,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct RawSequence {
    consumer_seq: u64,
    stream_seq: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RawConsumerInfo {
    stream_name: String,
    name: String,
    #[serde(default)]
    delivered: RawSequence,
    #[serde(default)]
    ack_floor: RawSequence,
    #[serde(default)]
    num_ack_pending: u64,
    #[serde(default)]
    num_redelivered: u64,
    #[serde(default)]
    num_pending: u64,
}

/// A consumer's state, as the server reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConsumerInfo {
    /// The stream.
    stream: String,
    /// The consumer name.
    name: String,
    /// The last stream sequence delivered.
    delivered_stream_sequence: u64,
    /// The stream sequence up to which everything is acknowledged.
    ack_floor_stream_sequence: u64,
    /// Messages delivered and not yet acknowledged.
    ack_pending: u64,
    /// Messages delivered more than once.
    redelivered: u64,
    /// Messages not yet delivered.
    pending: u64,
}

impl ConsumerInfo {
    /// The stream.
    pub fn stream(&self) -> &str {
        &self.stream
    }

    /// The consumer name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The last stream sequence delivered.
    pub fn delivered_stream_sequence(&self) -> u64 {
        self.delivered_stream_sequence
    }

    /// The stream sequence up to which everything is acknowledged.
    pub fn ack_floor_stream_sequence(&self) -> u64 {
        self.ack_floor_stream_sequence
    }

    /// Messages delivered and not yet acknowledged.
    pub fn ack_pending(&self) -> u64 {
        self.ack_pending
    }

    /// Messages delivered more than once.
    pub fn redelivered(&self) -> u64 {
        self.redelivered
    }

    /// Messages not yet delivered.
    pub fn pending(&self) -> u64 {
        self.pending
    }
}

impl From<RawConsumerInfo> for ConsumerInfo {
    fn from(raw: RawConsumerInfo) -> Self {
        Self {
            stream: raw.stream_name,
            name: raw.name,
            delivered_stream_sequence: raw.delivered.stream_seq,
            ack_floor_stream_sequence: raw.ack_floor.stream_seq,
            ack_pending: raw.num_ack_pending,
            redelivered: raw.num_redelivered,
            pending: raw.num_pending,
        }
    }
}

/// Turn an API reply into `T`, or the error object into
/// [`NatsError::JetStream`].
pub(crate) fn api_reply<T: for<'de> Deserialize<'de>>(
    api: &str,
    payload: &[u8],
) -> Result<T, NatsError> {
    let unexpected = |reason: String| NatsError::UnexpectedReply {
        api: api.to_string(),
        reason,
    };
    let value: Value =
        serde_json::from_slice(payload).map_err(|e| unexpected(format!("not JSON: {e}")))?;
    if let Some(error) = value.get("error") {
        return Err(NatsError::JetStream {
            code: error
                .get("code")
                .and_then(Value::as_u64)
                .and_then(|c| u16::try_from(c).ok())
                .unwrap_or(0),
            err_code: error
                .get("err_code")
                .and_then(Value::as_u64)
                .and_then(|c| u32::try_from(c).ok())
                .unwrap_or(0),
            description: error
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(512)
                .collect(),
        });
    }
    serde_json::from_value(value).map_err(|e| unexpected(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn names_and_documents() {
        assert!(check_name("stream", "EVENTS").is_ok());
        for bad in ["", "a.b", "a b", "a*", "a>", "a/b", "a\nb"] {
            assert!(check_name("stream", bad).is_err(), "{bad:?}");
        }
        let doc = StreamConfig::new("S", ["a.>"])
            .duplicate_window(Duration::from_secs(1))
            .to_json();
        assert_eq!(doc["duplicate_window"], json!(1_000_000_000_i64));
        let doc = ConsumerConfig::durable("c")
            .deliver_policy(DeliverPolicy::ByStartSequence(5))
            .to_json("S");
        assert_eq!(doc["config"]["opt_start_seq"], json!(5));
        assert_eq!(doc["config"]["ack_policy"], json!("explicit"));
    }

    #[test]
    fn api_replies() {
        let ack: Result<PubAck, _> =
            api_reply("pub", br#"{"stream":"S","seq":7,"duplicate":true}"#);
        assert!(
            ack.as_ref()
                .is_ok_and(|a| a.sequence() == 7 && a.is_duplicate())
        );
        let err: Result<PubAck, _> = api_reply(
            "pub",
            br#"{"error":{"code":503,"err_code":10077,"description":"maximum messages exceeded"}}"#,
        );
        assert!(matches!(
            err,
            Err(NatsError::JetStream {
                code: 503,
                err_code: 10077,
                ..
            })
        ));
        let bad: Result<PubAck, _> = api_reply("pub", b"nope");
        assert!(matches!(bad, Err(NatsError::UnexpectedReply { .. })));
    }

    proptest! {
        #[test]
        fn arbitrary_replies_never_panic(data in proptest::collection::vec(any::<u8>(), 0..200)) {
            let _: Result<PubAck, _> = api_reply("x", &data);
            let _: Result<RawStreamInfo, _> = api_reply("x", &data);
        }

        #[test]
        fn arbitrary_json_never_panics(code in any::<i64>(), text in "\\PC{0,30}") {
            let doc = format!("{{\"error\":{{\"code\":{code},\"err_code\":{code},\"description\":{text:?}}}}}");
            let _: Result<PubAck, _> = api_reply("x", doc.as_bytes());
        }
    }
}
