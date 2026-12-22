//! MQTT-specific failures, carried in [`NetError::Mqtt`].

use super::types::ReasonCode;
use crate::error::NetError;

/// An MQTT error: a refusal by the broker, a lost session, or a request
/// refused before anything was sent.
///
/// Transport failures, timeouts and malformed packets are reported as
/// [`NetError::Transport`], [`NetError::Timeout`] and
/// [`NetError::Protocol`]. Credentials never appear in messages.
///
/// ```
/// use legalis_net::NetError;
/// use legalis_net::mqtt::MqttError;
///
/// fn advice(err: &NetError) -> &'static str {
///     match err.as_mqtt() {
///         Some(e) if e.is_auth_failure() => "check the user name and password",
///         Some(MqttError::SessionLost) => "check whether the message arrived",
///         Some(_) => "the broker refused the request",
///         None => "a transport, timeout or protocol failure",
///     }
/// }
/// let err: NetError = MqttError::SessionLost.into();
/// assert_eq!(advice(&err), "check whether the message arrived");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MqttError {
    /// The broker refused the connection (`CONNACK` with a failure code;
    /// 3.1.1 return codes are reported as their 5.0 equivalents).
    #[error("MQTT connection refused: {code}: {reason}")]
    #[non_exhaustive]
    ConnectionRefused {
        /// The reason code.
        code: ReasonCode,
        /// The broker's reason string, or the code's name.
        reason: String,
    },

    /// Credentials are configured for a connection without TLS, and
    /// sending them in clear text was not allowed.
    #[error("MQTT credentials would be sent without TLS (use TLS, or allow_auth_without_tls)")]
    AuthRequiresTls,

    /// The broker refused a publish (MQTT 5 `PUBACK` / `PUBREC` with a
    /// failure code).
    #[error("MQTT publish refused: {code}: {reason}")]
    #[non_exhaustive]
    PublishRefused {
        /// The reason code.
        code: ReasonCode,
        /// The broker's reason string, or the code's name.
        reason: String,
    },

    /// The broker refused a subscription (`SUBACK` code 0x80 or above).
    #[error("MQTT subscription to {filter} refused: {code}")]
    #[non_exhaustive]
    SubscriptionRefused {
        /// The filter.
        filter: String,
        /// The reason code (0x80 for 3.1.1).
        code: ReasonCode,
    },

    /// The broker closed the connection with a `DISCONNECT` (MQTT 5).
    #[error("the MQTT broker disconnected: {code}: {reason}")]
    #[non_exhaustive]
    ServerDisconnected {
        /// The reason code.
        code: ReasonCode,
        /// The broker's reason string, or the code's name.
        reason: String,
    },

    /// The packet would exceed the broker's announced maximum packet size
    /// or the client's own outbound limit; nothing was sent.
    #[error("MQTT packet of {size} bytes exceeds the maximum of {limit}")]
    #[non_exhaustive]
    PacketTooLarge {
        /// The encoded packet.
        size: u64,
        /// The broker's limit.
        limit: u64,
    },

    /// The broker does not support what was asked (a QoS above its
    /// maximum, retained messages); nothing was sent.
    #[error("not supported by the MQTT broker: {what}")]
    #[non_exhaustive]
    NotSupportedByBroker {
        /// What.
        what: String,
    },

    /// A topic, filter, client id or option is not valid; nothing was sent.
    #[error("invalid MQTT request: {reason}")]
    #[non_exhaustive]
    InvalidRequest {
        /// Why.
        reason: String,
    },

    /// The broker did not resume the session after a reconnect, so a QoS 2
    /// publish in flight cannot complete exactly once. Whether the broker
    /// delivered it is unknown; it is not sent again.
    #[error("the MQTT session was lost; the QoS 2 publish may or may not have been delivered")]
    SessionLost,

    /// The connection was lost `attempts` times in a row, each time while
    /// this QoS 1 / 2 publish was being (re-)sent and without any
    /// acknowledgement in between. A broker that cannot accept the message
    /// typically does this (an MQTT 3.1.1 broker closes the connection on a
    /// packet above its size limit). The publish was removed from the
    /// session and is not sent again; whether the broker delivered it is
    /// unknown.
    #[error(
        "the MQTT connection was lost {attempts} times while sending this publish; it was given up"
    )]
    #[non_exhaustive]
    SendFailed {
        /// Consecutive connection losses while the publish was being sent.
        attempts: u32,
    },

    /// The connection was lost while a subscribe or unsubscribe waited for
    /// its acknowledgement; whether the broker applied it is unknown (it is
    /// applied again on reconnection when the session was lost).
    #[error("the MQTT connection was lost during {operation}")]
    #[non_exhaustive]
    Disconnected {
        /// What was waiting.
        operation: String,
    },

    /// The client is closed (by [`super::MqttClient::disconnect`], or
    /// after reconnection gave up).
    #[error("the MQTT client is closed")]
    Closed,

    /// The client offers no implementation of this feature. Nothing was
    /// sent.
    #[error("not supported by this MQTT client: {what}")]
    #[non_exhaustive]
    Unsupported {
        /// What.
        what: String,
    },
}

impl MqttError {
    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidRequest {
            reason: reason.into(),
        }
    }

    /// Whether the broker refused the credentials (0x86 bad user name or
    /// password, 0x87 not authorized; 3.1.1 codes 4 and 5).
    pub fn is_auth_failure(&self) -> bool {
        matches!(self, Self::ConnectionRefused { code, .. } if matches!(code.value(), 0x86 | 0x87))
    }
}

impl From<MqttError> for NetError {
    fn from(err: MqttError) -> Self {
        NetError::Mqtt(Box::new(err))
    }
}
