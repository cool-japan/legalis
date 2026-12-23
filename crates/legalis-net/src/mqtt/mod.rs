//! An MQTT 3.1.1 and 5.0 client (feature `mqtt`): publish at QoS 0, 1 and
//! 2, subscriptions with topic filters and shared subscriptions, retained
//! messages, wills, keep-alive, reconnection that resumes the session and
//! re-sends unacknowledged messages with the DUP flag, and MQTT over TLS.
//!
//! The protocol is implemented in this crate (no third-party MQTT crate),
//! on the crate's TLS configuration.
//!
//! * [`MqttClient`] — one connection owned by a background task; clones
//!   share it. Build it with [`MqttClient::builder`] or from an `mqtt://` /
//!   `mqtts://` URL.
//! * [`MqttSubscription`] — the messages matching one filter, read with
//!   [`MqttSubscription::next`] or [`MqttSubscription::next_event`] (which
//!   also reports reconnections and dropped QoS 0 messages).
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::time::Duration;
//! use legalis_net::mqtt::{MqttClient, ProtocolVersion, PublishOptions, QoS, Will};
//! use legalis_net::test_util::mqtt::MockMqttBroker;
//!
//! let broker = MockMqttBroker::start()?;
//! let twin = MqttClient::builder("127.0.0.1", broker.port())
//!     .version(ProtocolVersion::V5)
//!     .client_id("twin-7")
//!     .clean_start(false)
//!     .session_expiry(Duration::from_secs(3600))
//!     .will(Will::new("twins/7/status", b"offline").retain(true))
//!     .connect()
//!     .await?;
//! twin.publish_with("twins/7/status", b"online", PublishOptions::new(QoS::AtLeastOnce).retain(true))
//!     .await?;
//!
//! // A late subscriber still gets the retained status.
//! let mut status = twin.subscribe("twins/+/status", QoS::ExactlyOnce).await?;
//! let message = status.next().await.ok_or("closed")?;
//! assert!(message.is_retained());
//! assert_eq!(message.payload(), b"online");
//! twin.disconnect().await;
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! * TLS uses [`crate::TlsOptions`] (rustls, hybrid post-quantum key
//!   exchange first); there is no plain-text fallback.
//! * A user name or password is sent only over TLS unless
//!   [`MqttClientBuilder::allow_auth_without_tls`] allows otherwise. The
//!   password is zeroised on drop and never appears in `Debug` output or
//!   errors. MQTT 5 enhanced authentication (`AUTH`) is not implemented
//!   and is refused with a typed error.
//! * Everything read from the broker is bounded and parsed strictly:
//!   packets larger than [`MqttClientBuilder::max_packet_size`] are
//!   refused before they are buffered (MQTT 5 also announces the limit),
//!   malformed packets end the connection, topic aliases are refused (the
//!   client allows none), and subscription queues are bounded.
//! * Topics, filters, client ids and properties are validated before
//!   sending, and every packet is checked against the broker's maximum
//!   packet size, QoS and retain support, and against the client's own
//!   outbound limit ([`MqttClientBuilder::max_outbound_packet_size`]; by
//!   default 1 MiB for MQTT 3.1.1, whose brokers cannot announce theirs).
//! * A publish that makes the broker drop the connection every time it is
//!   re-sent cannot hold the client in a reconnection loop: such losses
//!   back off, and after a few of them the publish fails with
//!   [`MqttError::SendFailed`].
//!
//! # Delivery and reconnection
//!
//! See [`MqttClient`] for the guarantees of each QoS. Incoming QoS 1 / 2
//! messages are acknowledged once they are in every matching
//! subscription's queue; a full queue holds the acknowledgement (and stops
//! reading) until there is room. A message delivered at QoS 2 is passed on
//! once even if the broker sends it again before `PUBREL`.
//!
//! To resume a session after a reconnect, give a fixed
//! [`MqttClientBuilder::client_id`] and, for MQTT 5, a
//! [`MqttClientBuilder::session_expiry`] above zero (for 3.1.1,
//! [`MqttClientBuilder::clean_start`] `false`). When the broker did not
//! keep the session, the client subscribes again to every filter the
//! broker had granted (once each; one whose `SUBACK` is still pending goes
//! out only with its own `SUBSCRIBE`) and reports
//! [`MqttEvent::Reconnected`] with `session_present: false`. Messages the
//! broker queued for the session arrive right after `CONNACK`; create the
//! subscriptions with [`MqttClientBuilder::connect_with_subscriptions`] so
//! they exist before then (a message that matches no subscription is
//! acknowledged, discarded and counted in [`MqttStats::unrouted`]).
//!
//! # Not provided
//!
//! MQTT 5 enhanced authentication, topic aliases (in either direction),
//! request / response helpers, MQTT over WebSocket, and persistence of the
//! session state across process restarts are not implemented.

mod client;
mod codec;
mod connection;
mod driver;
mod error;
mod options;
mod topic;
mod types;

pub use client::{MqttClient, MqttEvent, MqttStats, MqttSubscription};
pub use connection::BrokerInfo;
pub use error::MqttError;
pub use options::{
    DEFAULT_KEEP_ALIVE, DEFAULT_MAX_INFLIGHT, DEFAULT_MAX_PACKET_SIZE, DEFAULT_PORT,
    DEFAULT_SUBSCRIPTION_CAPACITY, DEFAULT_TLS_PORT, DEFAULT_V311_MAX_OUTBOUND_PACKET_SIZE,
    MqttClientBuilder, MqttTimeouts,
};
pub use types::{
    MessageProperties, MqttMessage, ProtocolVersion, PublishOptions, QoS, ReasonCode,
    RetainHandling, SubscribeOptions, Will,
};

#[cfg(feature = "test-util")]
pub(crate) use codec::{
    Ack as CodecAck, ConnAck as CodecConnAck, Disconnect as CodecDisconnect, Packet as CodecPacket,
    Properties as CodecProperties, Publish as CodecPublish, SubAck as CodecSubAck,
    UnsubAck as CodecUnsubAck, Version as CodecVersion, decode as codec_decode,
};
#[cfg(feature = "test-util")]
pub(crate) use topic::{
    check_filter as check_topic_filter, check_topic as check_topic_name, matches as topic_matches,
};
