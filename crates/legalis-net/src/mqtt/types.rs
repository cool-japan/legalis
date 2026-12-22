//! Public MQTT value types: QoS, protocol versions, wills, messages and
//! publish / subscribe options.

use std::fmt;
use std::time::Duration;

use super::codec::{Properties, Version};

/// Quality of service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[non_exhaustive]
pub enum QoS {
    /// At most once (QoS 0): no acknowledgement.
    #[default]
    AtMostOnce,
    /// At least once (QoS 1): acknowledged, may be duplicated.
    AtLeastOnce,
    /// Exactly once (QoS 2): a four-step handshake.
    ExactlyOnce,
}

impl QoS {
    pub(crate) fn bits(self) -> u8 {
        match self {
            Self::AtMostOnce => 0,
            Self::AtLeastOnce => 1,
            Self::ExactlyOnce => 2,
        }
    }

    pub(crate) fn from_bits(bits: u8) -> Option<Self> {
        match bits {
            0 => Some(Self::AtMostOnce),
            1 => Some(Self::AtLeastOnce),
            2 => Some(Self::ExactlyOnce),
            _ => None,
        }
    }
}

/// The protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ProtocolVersion {
    /// MQTT 3.1.1 (OASIS standard, 2014).
    V311,
    /// MQTT 5.0 (OASIS standard, 2019; the default).
    #[default]
    V5,
}

impl ProtocolVersion {
    pub(crate) fn codec(self) -> Version {
        match self {
            Self::V311 => Version::V311,
            Self::V5 => Version::V5,
        }
    }
}

/// MQTT 5 message properties a publisher sets and a subscriber reads
/// (ignored by 3.1.1 brokers, which have no properties).
///
/// ```
/// use std::time::Duration;
/// use legalis_net::mqtt::MessageProperties;
///
/// let props = MessageProperties::new()
///     .content_type("application/json")
///     .message_expiry(Duration::from_secs(60))
///     .user_property("schema", "twin-v2");
/// assert_eq!(props.content_type_value(), Some("application/json"));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MessageProperties {
    payload_is_utf8: bool,
    message_expiry: Option<Duration>,
    content_type: Option<String>,
    response_topic: Option<String>,
    correlation_data: Option<Vec<u8>>,
    user_properties: Vec<(String, String)>,
}

impl MessageProperties {
    /// No properties.
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare the payload UTF-8 text.
    pub fn payload_is_utf8(mut self, utf8: bool) -> Self {
        self.payload_is_utf8 = utf8;
        self
    }

    /// Lifetime of the message on the broker (whole seconds).
    pub fn message_expiry(mut self, expiry: Duration) -> Self {
        self.message_expiry = Some(expiry);
        self
    }

    /// MIME type of the payload.
    pub fn content_type(mut self, content_type: impl Into<String>) -> Self {
        self.content_type = Some(content_type.into());
        self
    }

    /// Topic for a reply.
    pub fn response_topic(mut self, topic: impl Into<String>) -> Self {
        self.response_topic = Some(topic.into());
        self
    }

    /// Correlation data for a reply.
    pub fn correlation_data(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.correlation_data = Some(data.into());
        self
    }

    /// Add a user property (names may repeat).
    pub fn user_property(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.user_properties.push((name.into(), value.into()));
        self
    }

    /// Whether the payload is declared UTF-8.
    pub fn is_payload_utf8(&self) -> bool {
        self.payload_is_utf8
    }

    /// The message expiry, if set.
    pub fn message_expiry_value(&self) -> Option<Duration> {
        self.message_expiry
    }

    /// The content type, if set.
    pub fn content_type_value(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    /// The response topic, if set.
    pub fn response_topic_value(&self) -> Option<&str> {
        self.response_topic.as_deref()
    }

    /// The correlation data, if set.
    pub fn correlation_data_value(&self) -> Option<&[u8]> {
        self.correlation_data.as_deref()
    }

    /// The user properties, in order.
    pub fn user_properties(&self) -> &[(String, String)] {
        &self.user_properties
    }

    /// Every string and binary field, for length validation.
    pub(crate) fn fields(&self) -> Vec<&[u8]> {
        let mut out: Vec<&[u8]> = Vec::new();
        out.extend(self.content_type.as_deref().map(str::as_bytes));
        out.extend(self.response_topic.as_deref().map(str::as_bytes));
        out.extend(self.correlation_data.as_deref());
        for (k, v) in &self.user_properties {
            out.push(k.as_bytes());
            out.push(v.as_bytes());
        }
        out
    }

    pub(crate) fn to_codec(&self) -> Properties {
        Properties {
            payload_format_utf8: self.payload_is_utf8.then_some(true),
            message_expiry: self
                .message_expiry
                .map(|d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX)),
            content_type: self.content_type.clone(),
            response_topic: self.response_topic.clone(),
            correlation_data: self.correlation_data.clone(),
            user: self.user_properties.clone(),
            ..Properties::default()
        }
    }

    pub(crate) fn from_codec(p: &Properties) -> Self {
        Self {
            payload_is_utf8: p.payload_format_utf8.unwrap_or(false),
            message_expiry: p.message_expiry.map(|s| Duration::from_secs(u64::from(s))),
            content_type: p.content_type.clone(),
            response_topic: p.response_topic.clone(),
            correlation_data: p.correlation_data.clone(),
            user_properties: p.user.clone(),
        }
    }
}

/// The message the broker publishes when the client disappears without a
/// `DISCONNECT`.
///
/// ```
/// use legalis_net::mqtt::{QoS, Will};
///
/// let will = Will::new("twins/42/status", b"offline").qos(QoS::AtLeastOnce).retain(true);
/// assert_eq!(will.topic(), "twins/42/status");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Will {
    pub(crate) topic: String,
    pub(crate) payload: Vec<u8>,
    pub(crate) qos: QoS,
    pub(crate) retain: bool,
    pub(crate) delay: Option<Duration>,
    pub(crate) properties: MessageProperties,
}

impl Will {
    /// A will on `topic` with `payload`, QoS 0, not retained.
    pub fn new(topic: impl Into<String>, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            topic: topic.into(),
            payload: payload.into(),
            qos: QoS::AtMostOnce,
            retain: false,
            delay: None,
            properties: MessageProperties::new(),
        }
    }

    /// Its QoS.
    pub fn qos(mut self, qos: QoS) -> Self {
        self.qos = qos;
        self
    }

    /// Whether the broker retains it.
    pub fn retain(mut self, retain: bool) -> Self {
        self.retain = retain;
        self
    }

    /// MQTT 5: wait this long before publishing it (a quick reconnect
    /// cancels it).
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    /// MQTT 5 message properties.
    pub fn properties(mut self, properties: MessageProperties) -> Self {
        self.properties = properties;
        self
    }

    /// The topic.
    pub fn topic(&self) -> &str {
        &self.topic
    }
}

/// A message received on a subscription.
///
/// `Debug` shows the topic, QoS, flags and the payload length, not the
/// payload.
#[derive(Clone, PartialEq, Eq)]
pub struct MqttMessage {
    pub(crate) topic: String,
    pub(crate) payload: Vec<u8>,
    pub(crate) qos: QoS,
    pub(crate) retain: bool,
    pub(crate) dup: bool,
    pub(crate) properties: MessageProperties,
    pub(crate) subscription_ids: Vec<u32>,
}

impl fmt::Debug for MqttMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttMessage")
            .field("topic", &self.topic)
            .field("qos", &self.qos)
            .field("retain", &self.retain)
            .field("dup", &self.dup)
            .field("payload_len", &self.payload.len())
            .finish_non_exhaustive()
    }
}

impl MqttMessage {
    /// The topic it was published to.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The payload.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Consume into the payload.
    pub fn into_payload(self) -> Vec<u8> {
        self.payload
    }

    /// The QoS it was delivered with.
    pub fn qos(&self) -> QoS {
        self.qos
    }

    /// Whether it is a retained message sent on subscribing (MQTT 5 with
    /// retain-as-published: whether it was published retained).
    pub fn is_retained(&self) -> bool {
        self.retain
    }

    /// Whether the broker marked it as a possible duplicate.
    pub fn is_duplicate(&self) -> bool {
        self.dup
    }

    /// MQTT 5 properties (empty for 3.1.1).
    pub fn properties(&self) -> &MessageProperties {
        &self.properties
    }
}

/// How retained messages are sent when subscribing (MQTT 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum RetainHandling {
    /// Send retained messages on every subscribe (default; 3.1.1
    /// behaviour).
    #[default]
    SendOnSubscribe,
    /// Only when the subscription is new.
    SendIfNew,
    /// Never.
    DoNotSend,
}

/// Options of one subscription.
///
/// ```
/// use legalis_net::mqtt::{QoS, SubscribeOptions};
///
/// let options = SubscribeOptions::new(QoS::AtLeastOnce).no_local(true);
/// assert_eq!(options.qos_value(), QoS::AtLeastOnce);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SubscribeOptions {
    qos: QoS,
    no_local: bool,
    retain_as_published: bool,
    retain_handling: RetainHandling,
}

impl SubscribeOptions {
    /// Maximum QoS `qos`, the other options at their defaults.
    pub fn new(qos: QoS) -> Self {
        Self {
            qos,
            ..Self::default()
        }
    }

    /// MQTT 5: do not receive this client's own publishes.
    pub fn no_local(mut self, no_local: bool) -> Self {
        self.no_local = no_local;
        self
    }

    /// MQTT 5: keep the retain flag as published.
    pub fn retain_as_published(mut self, keep: bool) -> Self {
        self.retain_as_published = keep;
        self
    }

    /// MQTT 5: when retained messages are sent.
    pub fn retain_handling(mut self, handling: RetainHandling) -> Self {
        self.retain_handling = handling;
        self
    }

    /// The maximum QoS requested.
    pub fn qos_value(&self) -> QoS {
        self.qos
    }

    pub(crate) fn byte(&self, version: ProtocolVersion) -> u8 {
        let mut b = self.qos.bits();
        if version == ProtocolVersion::V5 {
            if self.no_local {
                b |= 0x04;
            }
            if self.retain_as_published {
                b |= 0x08;
            }
            b |= match self.retain_handling {
                RetainHandling::SendOnSubscribe => 0,
                RetainHandling::SendIfNew => 1,
                RetainHandling::DoNotSend => 2,
            } << 4;
        }
        b
    }
}

/// Options of one publish.
///
/// ```
/// use legalis_net::mqtt::{PublishOptions, QoS};
///
/// let options = PublishOptions::new(QoS::AtLeastOnce).retain(true);
/// assert!(options.is_retained());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishOptions {
    pub(crate) qos: QoS,
    pub(crate) retain: bool,
    pub(crate) properties: MessageProperties,
}

impl PublishOptions {
    /// Publish with `qos`, not retained.
    pub fn new(qos: QoS) -> Self {
        Self {
            qos,
            ..Self::default()
        }
    }

    /// Ask the broker to retain it (the last retained message of a topic
    /// is sent to new subscribers; an empty retained payload clears it).
    pub fn retain(mut self, retain: bool) -> Self {
        self.retain = retain;
        self
    }

    /// MQTT 5 message properties (ignored for 3.1.1).
    pub fn properties(mut self, properties: MessageProperties) -> Self {
        self.properties = properties;
        self
    }

    /// Whether it is retained.
    pub fn is_retained(&self) -> bool {
        self.retain
    }
}

/// A `DISCONNECT` reason code (MQTT 5, section 3.14.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReasonCode(u8);

impl ReasonCode {
    /// The reason code `code`.
    pub const fn new(code: u8) -> Self {
        Self(code)
    }

    /// The numeric value.
    pub const fn value(self) -> u8 {
        self.0
    }

    /// Whether the code reports a failure (0x80 and above).
    pub const fn is_failure(self) -> bool {
        self.0 >= 0x80
    }

    /// Normal disconnection (0x00): the will is discarded.
    pub const NORMAL: Self = Self(0x00);
    /// Disconnect with will message (0x04): the broker publishes the will.
    pub const WITH_WILL: Self = Self(0x04);

    /// The code's name from the specification, or `"unknown"`.
    pub fn name(self) -> &'static str {
        match self.0 {
            0x00 => "success",
            0x01 => "granted QoS 1",
            0x02 => "granted QoS 2",
            0x04 => "disconnect with will message",
            0x10 => "no matching subscribers",
            0x11 => "no subscription existed",
            0x80 => "unspecified error",
            0x81 => "malformed packet",
            0x82 => "protocol error",
            0x83 => "implementation specific error",
            0x84 => "unsupported protocol version",
            0x85 => "client identifier not valid",
            0x86 => "bad user name or password",
            0x87 => "not authorized",
            0x88 => "server unavailable",
            0x89 => "server busy",
            0x8A => "banned",
            0x8B => "server shutting down",
            0x8C => "bad authentication method",
            0x8D => "keep alive timeout",
            0x8E => "session taken over",
            0x8F => "topic filter invalid",
            0x90 => "topic name invalid",
            0x91 => "packet identifier in use",
            0x92 => "packet identifier not found",
            0x93 => "receive maximum exceeded",
            0x94 => "topic alias invalid",
            0x95 => "packet too large",
            0x96 => "message rate too high",
            0x97 => "quota exceeded",
            0x98 => "administrative action",
            0x99 => "payload format invalid",
            0x9A => "retain not supported",
            0x9B => "QoS not supported",
            0x9C => "use another server",
            0x9D => "server moved",
            0x9E => "shared subscriptions not supported",
            0x9F => "connection rate exceeded",
            0xA0 => "maximum connect time",
            0xA1 => "subscription identifiers not supported",
            0xA2 => "wildcard subscriptions not supported",
            _ => "unknown",
        }
    }
}

impl fmt::Display for ReasonCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:02X} ({})", self.0, self.name())
    }
}

/// The name of a 3.1.1 `CONNACK` return code.
pub(crate) fn v311_connack_name(code: u8) -> &'static str {
    match code {
        0 => "accepted",
        1 => "unacceptable protocol version",
        2 => "identifier rejected",
        3 => "server unavailable",
        4 => "bad user name or password",
        5 => "not authorized",
        _ => "unknown",
    }
}
