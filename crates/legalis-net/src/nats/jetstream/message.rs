//! Messages delivered by a pull consumer, and their acknowledgement.

use std::fmt;
use std::time::Duration;

use super::super::client::NatsClient;
use super::super::error::NatsError;
use super::super::headers::Headers;
use super::super::message::Message;
use crate::error::NetError;

/// Delivery metadata, from the acknowledgement subject.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct JsMetadata {
    /// The JetStream domain, if any.
    domain: Option<String>,
    /// The stream.
    stream: String,
    /// The consumer.
    consumer: String,
    /// How often this message has been delivered (1 the first time).
    delivered: u64,
    /// Its sequence in the stream.
    stream_sequence: u64,
    /// Its sequence in the consumer.
    consumer_sequence: u64,
    /// When it was stored, in nanoseconds since the Unix epoch.
    timestamp_nanos: u64,
    /// Messages still pending for the consumer.
    pending: u64,
}

impl JsMetadata {
    /// The JetStream domain, if any.
    pub fn domain(&self) -> Option<&str> {
        self.domain.as_deref()
    }

    /// The stream.
    pub fn stream(&self) -> &str {
        &self.stream
    }

    /// The consumer.
    pub fn consumer(&self) -> &str {
        &self.consumer
    }

    /// How often this message has been delivered (1 the first time).
    pub fn delivered(&self) -> u64 {
        self.delivered
    }

    /// Its sequence in the stream.
    pub fn stream_sequence(&self) -> u64 {
        self.stream_sequence
    }

    /// Its sequence in the consumer.
    pub fn consumer_sequence(&self) -> u64 {
        self.consumer_sequence
    }

    /// When it was stored, in nanoseconds since the Unix epoch.
    pub fn timestamp_nanos(&self) -> u64 {
        self.timestamp_nanos
    }

    /// Messages still pending for the consumer.
    pub fn pending(&self) -> u64 {
        self.pending
    }
}

impl JsMetadata {
    /// Parse `$JS.ACK.<stream>.<consumer>.<delivered>.<sseq>.<cseq>.<ts>.<pending>`
    /// (9 tokens) or the form with domain and account hash
    /// `$JS.ACK.<domain>.<hash>.<stream>.<consumer>.<delivered>.<sseq>.<cseq>.<ts>.<pending>[.<token>...]`
    /// (11 or more tokens).
    pub(crate) fn parse(subject: &str) -> Result<Self, NatsError> {
        let bad = |reason: &str| NatsError::UnexpectedReply {
            api: "message metadata".into(),
            reason: reason.into(),
        };
        let tokens: Vec<&str> = subject.split('.').collect();
        if tokens.len() < 2 || tokens[0] != "$JS" || tokens[1] != "ACK" {
            return Err(bad(
                "the reply subject is not a JetStream acknowledgement subject",
            ));
        }
        let (domain, rest) = match tokens.len() {
            9 => (None, &tokens[2..]),
            n if n >= 11 => {
                let domain = tokens[2];
                ((domain != "_").then(|| domain.to_string()), &tokens[4..11])
            }
            _ => return Err(bad("the acknowledgement subject has an unknown layout")),
        };
        let number = |text: &str| -> Result<u64, NatsError> {
            if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad("a non-numeric field in the acknowledgement subject"));
            }
            text.parse()
                .map_err(|_| bad("a numeric field overflows in the acknowledgement subject"))
        };
        match rest {
            [stream, consumer, delivered, sseq, cseq, ts, pending] => Ok(Self {
                domain,
                stream: (*stream).to_string(),
                consumer: (*consumer).to_string(),
                delivered: number(delivered)?,
                stream_sequence: number(sseq)?,
                consumer_sequence: number(cseq)?,
                timestamp_nanos: number(ts)?,
                pending: number(pending)?,
            }),
            _ => Err(bad("the acknowledgement subject has an unknown layout")),
        }
    }
}

/// A message from a [`super::PullConsumer`].
///
/// Acknowledge it with [`Self::ack`] (or [`Self::ack_confirmed`] to know
/// the server recorded it), ask for redelivery with [`Self::nak`], extend
/// the deadline with [`Self::in_progress`], or stop its delivery with
/// [`Self::term`]. Otherwise it is delivered again after the consumer's
/// `ack_wait`.
pub struct JsMessage {
    message: Message,
    reply: String,
    metadata: JsMetadata,
    client: NatsClient,
    timeout: Duration,
}

impl fmt::Debug for JsMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsMessage")
            .field("message", &self.message)
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

impl JsMessage {
    pub(crate) fn new(
        message: Message,
        client: NatsClient,
        timeout: Duration,
    ) -> Result<Self, NatsError> {
        let reply = message
            .reply()
            .ok_or_else(|| NatsError::UnexpectedReply {
                api: "fetch".into(),
                reason: "a message without an acknowledgement subject".into(),
            })?
            .to_string();
        let metadata = JsMetadata::parse(&reply)?;
        Ok(Self {
            message,
            reply,
            metadata,
            client,
            timeout,
        })
    }

    /// The subject it was published to.
    pub fn subject(&self) -> &str {
        self.message.subject()
    }

    /// The payload.
    pub fn payload(&self) -> &[u8] {
        self.message.payload()
    }

    /// The headers, if any.
    pub fn headers(&self) -> Option<&Headers> {
        self.message.headers()
    }

    /// The delivery metadata.
    pub fn metadata(&self) -> &JsMetadata {
        &self.metadata
    }

    /// The underlying message.
    pub fn message(&self) -> &Message {
        &self.message
    }

    async fn send(&self, body: &[u8]) -> Result<(), NetError> {
        self.client.publish(&self.reply, body).await
    }

    /// Acknowledge (`+ACK`). Returns once written; the acknowledgement can
    /// still be lost, and the message then delivered again.
    ///
    /// # Errors
    ///
    /// The errors of [`NatsClient::publish`].
    pub async fn ack(&self) -> Result<(), NetError> {
        self.send(b"+ACK").await
    }

    /// Acknowledge and wait for the server to confirm it recorded the
    /// acknowledgement. After `Ok`, the message is not delivered again.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] when unconfirmed (the message may or may not
    /// be delivered again); [`NatsError::NoResponders`] when the consumer
    /// is gone; the errors of [`NatsClient::request_with`].
    pub async fn ack_confirmed(&self) -> Result<(), NetError> {
        self.client
            .request_with(&self.reply, None, b"+ACK", self.timeout)
            .await
            .map(|_| ())
    }

    /// Ask for redelivery now (`-NAK`).
    ///
    /// # Errors
    ///
    /// As [`Self::ack`].
    pub async fn nak(&self) -> Result<(), NetError> {
        self.send(b"-NAK").await
    }

    /// Ask for redelivery after `delay` (`-NAK {"delay":ns}`).
    ///
    /// # Errors
    ///
    /// As [`Self::ack`].
    pub async fn nak_with_delay(&self, delay: Duration) -> Result<(), NetError> {
        let nanos = u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX);
        self.send(format!("-NAK {{\"delay\":{nanos}}}").as_bytes())
            .await
    }

    /// Still working: restart the `ack_wait` timer (`+WPI`).
    ///
    /// # Errors
    ///
    /// As [`Self::ack`].
    pub async fn in_progress(&self) -> Result<(), NetError> {
        self.send(b"+WPI").await
    }

    /// Never deliver this message again (`+TERM`).
    ///
    /// # Errors
    ///
    /// As [`Self::ack`].
    pub async fn term(&self) -> Result<(), NetError> {
        self.send(b"+TERM").await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn acknowledgement_subjects() -> Result<(), NatsError> {
        let m = JsMetadata::parse("$JS.ACK.EVENTS.workers.2.15.7.1700000000000000000.3")?;
        assert_eq!(
            (m.stream.as_str(), m.consumer.as_str()),
            ("EVENTS", "workers")
        );
        assert_eq!(
            (
                m.delivered,
                m.stream_sequence,
                m.consumer_sequence,
                m.pending
            ),
            (2, 15, 7, 3)
        );
        assert_eq!(m.domain, None);
        let m = JsMetadata::parse("$JS.ACK.hub.ACCHASH.EVENTS.workers.1.2.3.4.5.rnd")?;
        assert_eq!(m.domain.as_deref(), Some("hub"));
        assert_eq!(m.stream_sequence, 2);
        let m = JsMetadata::parse("$JS.ACK._.ACCHASH.S.C.1.2.3.4.5")?;
        assert_eq!(m.domain, None);
        for bad in [
            "x.ACK.S.C.1.2.3.4.5",
            "$JS.ACK.S.C.1.2.3.4",
            "$JS.ACK.S.C.1.x.3.4.5",
            "$JS.ACK.S.C.1.2.3.4.99999999999999999999999",
            "$JS.ACK.a.b.c.d.e.f.g.h",
        ] {
            assert!(JsMetadata::parse(bad).is_err(), "{bad}");
        }
        Ok(())
    }

    proptest! {
        #[test]
        fn arbitrary_subjects_never_panic(subject in "[$A-Za-z0-9._]{0,80}") {
            let _ = JsMetadata::parse(&subject);
        }
    }
}
