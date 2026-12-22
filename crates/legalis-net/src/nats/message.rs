//! Received messages.

use std::fmt;

use super::headers::Headers;

/// A message delivered to a subscription or received as a reply.
///
/// `Debug` shows the subject, reply subject, headers and the payload
/// length, not the payload.
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    subject: String,
    reply: Option<String>,
    headers: Option<Headers>,
    payload: Vec<u8>,
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("subject", &self.subject)
            .field("reply", &self.reply)
            .field("headers", &self.headers)
            .field("payload_len", &self.payload.len())
            .finish()
    }
}

impl Message {
    pub(crate) fn new(
        subject: String,
        reply: Option<String>,
        headers: Option<Headers>,
        payload: Vec<u8>,
    ) -> Self {
        Self {
            subject,
            reply,
            headers,
            payload,
        }
    }

    /// The subject it was published to.
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The subject to reply to, if the publisher set one.
    pub fn reply(&self) -> Option<&str> {
        self.reply.as_deref()
    }

    /// The headers, if the message had any.
    pub fn headers(&self) -> Option<&Headers> {
        self.headers.as_ref()
    }

    /// The status code of the header line (no responders, JetStream
    /// statuses), if any.
    pub fn status(&self) -> Option<u16> {
        self.headers.as_ref().and_then(Headers::status)
    }

    /// The payload.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Consume the message into its payload.
    pub fn into_payload(self) -> Vec<u8> {
        self.payload
    }
}
