//! RFC 5322 / MIME message builder.
//!
//! The builder is the only way to produce a [`Message`], and it makes
//! header injection impossible: every header value and address is checked
//! for CR, LF and other control characters, non-ASCII text is written as
//! RFC 2047 encoded words, the body is quoted-printable or base64, and
//! attachments are base64 parts of a `multipart/mixed` message. The
//! `Date` header comes from an injected [`Clock`] and the `Message-ID`
//! and MIME boundary from an injected [`RandomSource`], so output is
//! reproducible in tests.

use std::fmt;
use std::sync::Arc;

use super::address::{Envelope, Mailbox};
use super::encoding::{
    base64_lines, fold, has_forbidden_control, header_with_parameters, is_token, mime_parameter,
    quoted_printable, unstructured, validate_header_name,
};
use crate::civil_time::CivilTime;
use crate::error::NetError;
use crate::http::{Clock, OsRandom, RandomSource, SystemClock};

/// Header names the builder writes itself; custom headers may not use them.
const MANAGED_HEADERS: &[&str] = &[
    "date",
    "from",
    "sender",
    "reply-to",
    "to",
    "cc",
    "bcc",
    "subject",
    "message-id",
    "mime-version",
    "content-type",
    "content-transfer-encoding",
    "content-disposition",
];

/// Transfer encoding of the text body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum BodyEncoding {
    /// Quoted-printable (RFC 2045 §6.7): readable for mostly-ASCII text.
    #[default]
    QuotedPrintable,
    /// Base64 (RFC 2045 §6.8): compact for non-Latin scripts.
    Base64,
}

/// A file attached to a message.
///
/// ```
/// use legalis_net::smtp::Attachment;
///
/// let pdf = Attachment::new("judgment.pdf", "application/pdf", b"%PDF-1.7".to_vec())?;
/// assert_eq!(pdf.filename(), "judgment.pdf");
/// assert!(Attachment::new("a.txt", "text plain", vec![]).is_err());
/// assert!(Attachment::new("a\r\n.txt", "text/plain", vec![]).is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Attachment {
    filename: String,
    content_type: String,
    data: Vec<u8>,
}

impl fmt::Debug for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attachment")
            .field("filename", &self.filename)
            .field("content_type", &self.content_type)
            .field("len", &self.data.len())
            .finish()
    }
}

impl Attachment {
    /// An attachment named `filename` (any Unicode, encoded per RFC 2231)
    /// of MIME type `content_type` (`type/subtype`).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for an empty filename, a filename with
    /// control characters, or a content type that is not `token/token`.
    pub fn new(
        filename: impl Into<String>,
        content_type: impl Into<String>,
        data: Vec<u8>,
    ) -> Result<Self, NetError> {
        let filename = filename.into();
        let content_type = content_type.into();
        if filename.trim().is_empty() || has_forbidden_control(&filename) {
            return Err(NetError::invalid_request(
                "an attachment filename must be non-empty and free of control characters",
            ));
        }
        let valid_type = content_type
            .split_once('/')
            .is_some_and(|(kind, sub)| is_token(kind) && is_token(sub));
        if !valid_type {
            return Err(NetError::invalid_request(format!(
                "invalid attachment content type {:?}: expected type/subtype",
                content_type.chars().take(64).collect::<String>()
            )));
        }
        Ok(Self {
            filename,
            content_type,
            data,
        })
    }

    /// The file name.
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// The MIME type.
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// The content.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

/// A complete message: the formatted RFC 5322 bytes and the envelope
/// derived from its headers (`From` as the reverse path; `To`, `Cc` and
/// `Bcc` as recipients).
///
/// ```
/// use legalis_net::smtp::{Mailbox, Message};
///
/// let message = Message::builder()
///     .from(Mailbox::new("registry@example.com")?)
///     .to(Mailbox::new("counsel@example.org")?)
///     .bcc(Mailbox::new("archive@example.com")?)
///     .subject("Filing received")
///     .text("Your filing was received.")
///     .build()?;
/// let text = String::from_utf8_lossy(message.formatted());
/// assert!(text.contains("Subject: Filing received\r\n"));
/// assert!(!text.contains("archive@example.com"), "Bcc is envelope-only");
/// assert_eq!(message.envelope().recipients().len(), 2);
/// assert!(message.message_id().ends_with("@example.com>"));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    envelope: Envelope,
    message_id: String,
    formatted: Vec<u8>,
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("message_id", &self.message_id)
            .field("recipients", &self.envelope.recipients().len())
            .field("len", &self.formatted.len())
            .finish()
    }
}

impl Message {
    /// Start building a message.
    pub fn builder() -> MessageBuilder {
        MessageBuilder::default()
    }

    /// The envelope derived from the headers.
    pub fn envelope(&self) -> &Envelope {
        &self.envelope
    }

    /// The `Message-ID` header value, with angle brackets.
    pub fn message_id(&self) -> &str {
        &self.message_id
    }

    /// The formatted message (headers, blank line, body), CRLF line
    /// endings, 7-bit unless an address needs SMTPUTF8.
    pub fn formatted(&self) -> &[u8] {
        &self.formatted
    }
}

/// Builder for [`Message`]; see [`Message::builder`].
#[derive(Clone)]
pub struct MessageBuilder {
    from: Option<Mailbox>,
    sender: Option<Mailbox>,
    reply_to: Vec<Mailbox>,
    to: Vec<Mailbox>,
    cc: Vec<Mailbox>,
    bcc: Vec<Mailbox>,
    subject: Option<String>,
    headers: Vec<(String, String)>,
    text: String,
    encoding: BodyEncoding,
    attachments: Vec<Attachment>,
    clock: Arc<dyn Clock>,
    random: Arc<dyn RandomSource>,
    message_id_domain: Option<String>,
}

impl Default for MessageBuilder {
    fn default() -> Self {
        Self {
            from: None,
            sender: None,
            reply_to: Vec::new(),
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: None,
            headers: Vec::new(),
            text: String::new(),
            encoding: BodyEncoding::default(),
            attachments: Vec::new(),
            clock: Arc::new(SystemClock),
            random: Arc::new(OsRandom),
            message_id_domain: None,
        }
    }
}

impl fmt::Debug for MessageBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageBuilder")
            .field("from", &self.from)
            .field("to", &self.to.len())
            .field("cc", &self.cc.len())
            .field("bcc", &self.bcc.len())
            .field("attachments", &self.attachments.len())
            .finish_non_exhaustive()
    }
}

impl MessageBuilder {
    /// The author (`From`, and the envelope reverse path). Required.
    pub fn from(mut self, mailbox: Mailbox) -> Self {
        self.from = Some(mailbox);
        self
    }

    /// The `Sender` header (the agent that actually sent the message).
    pub fn sender(mut self, mailbox: Mailbox) -> Self {
        self.sender = Some(mailbox);
        self
    }

    /// Add a `Reply-To` address.
    pub fn reply_to(mut self, mailbox: Mailbox) -> Self {
        self.reply_to.push(mailbox);
        self
    }

    /// Add a `To` recipient.
    pub fn to(mut self, mailbox: Mailbox) -> Self {
        self.to.push(mailbox);
        self
    }

    /// Add a `Cc` recipient.
    pub fn cc(mut self, mailbox: Mailbox) -> Self {
        self.cc.push(mailbox);
        self
    }

    /// Add a blind recipient: it is part of the envelope only and never
    /// appears in a header.
    pub fn bcc(mut self, mailbox: Mailbox) -> Self {
        self.bcc.push(mailbox);
        self
    }

    /// The subject (any Unicode; checked for control characters when the
    /// message is built).
    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Add a custom header such as `X-Case-Id`. The name must be RFC 5322
    /// `ftext` and must not be one the builder manages (`From`, `Date`,
    /// `Content-Type`, ...); both are checked when the message is built.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The plain-text body (UTF-8; any line endings).
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }

    /// The transfer encoding of the text body (default quoted-printable).
    pub fn body_encoding(mut self, encoding: BodyEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    /// Attach a file; the message becomes `multipart/mixed`.
    pub fn attachment(mut self, attachment: Attachment) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// The clock the `Date` header is taken from (default: system time).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The random source for the `Message-ID` and MIME boundary (default:
    /// the operating system CSPRNG).
    pub fn random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// The domain on the right of the `Message-ID` (default: the domain of
    /// the `From` address).
    pub fn message_id_domain(mut self, domain: impl Into<String>) -> Self {
        self.message_id_domain = Some(domain.into());
        self
    }

    fn random_hex(&self, words: usize) -> Result<String, NetError> {
        let mut out = String::with_capacity(words * 16);
        for _ in 0..words {
            let value = self.random.next_u64().ok_or_else(|| NetError::Crypto {
                reason: "the random source failed while generating a Message-ID or boundary".into(),
            })?;
            out.push_str(&format!("{value:016x}"));
        }
        Ok(out)
    }

    fn message_id(&self, from: &Mailbox) -> Result<String, NetError> {
        let domain = self
            .message_id_domain
            .clone()
            .unwrap_or_else(|| from.domain().to_string());
        let valid = !domain.is_empty()
            && domain.len() <= 255
            && domain
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':'));
        if !valid {
            return Err(NetError::invalid_request(
                "the Message-ID domain must be ASCII (set message_id_domain for an \
                 internationalised sender domain)",
            ));
        }
        Ok(format!("<{}@{domain}>", self.random_hex(2)?))
    }

    fn address_header(name: &str, mailboxes: &[Mailbox]) -> String {
        let tokens: Vec<String> = mailboxes.iter().map(Mailbox::header_form).collect();
        fold(name, &tokens, ", ")
    }

    fn text_part_headers(&self) -> String {
        let encoding = match self.encoding {
            BodyEncoding::QuotedPrintable => "quoted-printable",
            BodyEncoding::Base64 => "base64",
        };
        format!(
            "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: {encoding}\r\n"
        )
    }

    fn text_part_body(&self) -> String {
        match self.encoding {
            BodyEncoding::QuotedPrintable => quoted_printable(&self.text),
            BodyEncoding::Base64 => base64_lines(self.text.as_bytes()),
        }
    }

    /// Format the message.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] when `From` or every recipient is
    /// missing, or a header name or value is invalid (control characters,
    /// a managed header name); [`NetError::Crypto`] when the random source
    /// fails.
    pub fn build(self) -> Result<Message, NetError> {
        let from = self
            .from
            .clone()
            .ok_or_else(|| NetError::invalid_request("a message needs a From address"))?;
        let recipients: Vec<Mailbox> = self
            .to
            .iter()
            .chain(&self.cc)
            .chain(&self.bcc)
            .cloned()
            .collect();
        let envelope = Envelope::new(from.clone(), recipients)?;

        let date = CivilTime::from_system_time(self.clock.wall_time())?.rfc5322();
        let message_id = self.message_id(&from)?;

        let mut head = String::new();
        head.push_str(&format!("Date: {date}\r\n"));
        head.push_str(&Self::address_header("From", std::slice::from_ref(&from)));
        if let Some(sender) = &self.sender {
            head.push_str(&Self::address_header(
                "Sender",
                std::slice::from_ref(sender),
            ));
        }
        if !self.reply_to.is_empty() {
            head.push_str(&Self::address_header("Reply-To", &self.reply_to));
        }
        if !self.to.is_empty() {
            head.push_str(&Self::address_header("To", &self.to));
        }
        if !self.cc.is_empty() {
            head.push_str(&Self::address_header("Cc", &self.cc));
        }
        if let Some(subject) = &self.subject {
            head.push_str(&unstructured("Subject", subject)?);
        }
        head.push_str(&format!("Message-ID: {message_id}\r\n"));
        for (name, value) in &self.headers {
            validate_header_name(name)?;
            if MANAGED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
                return Err(NetError::invalid_request(format!(
                    "header {name} is managed by the message builder"
                )));
            }
            head.push_str(&unstructured(name, value)?);
        }
        head.push_str("MIME-Version: 1.0\r\n");

        let mut out = head;
        if self.attachments.is_empty() {
            out.push_str(&self.text_part_headers());
            out.push_str("\r\n");
            out.push_str(&self.text_part_body());
        } else {
            // "=_" never occurs in quoted-printable or base64 output, so the
            // boundary cannot collide with any part's content.
            let boundary = format!("=_legalis_{}", self.random_hex(2)?);
            out.push_str(&format!(
                "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n"
            ));
            out.push_str("This is a multi-part message in MIME format.\r\n");
            out.push_str(&format!("--{boundary}\r\n"));
            out.push_str(&self.text_part_headers());
            out.push_str("\r\n");
            out.push_str(&self.text_part_body());
            for attachment in &self.attachments {
                out.push_str(&format!("--{boundary}\r\n"));
                out.push_str(&header_with_parameters(
                    "Content-Type",
                    &attachment.content_type,
                    &mime_parameter("name", &attachment.filename),
                ));
                out.push_str(&header_with_parameters(
                    "Content-Disposition",
                    "attachment",
                    &mime_parameter("filename", &attachment.filename),
                ));
                out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
                out.push_str(&base64_lines(&attachment.data));
            }
            out.push_str(&format!("--{boundary}--\r\n"));
        }
        Ok(Message {
            envelope,
            message_id,
            formatted: out.into_bytes(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[derive(Debug)]
    struct FixedClock(SystemTime);

    impl Clock for FixedClock {
        fn now(&self) -> std::time::Instant {
            std::time::Instant::now()
        }
        fn wall_time(&self) -> SystemTime {
            self.0
        }
        fn sleep(&self, _: Duration) -> crate::http::SleepFuture {
            Box::pin(std::future::ready(()))
        }
    }

    #[derive(Debug)]
    struct Counter(std::sync::atomic::AtomicU64);

    impl RandomSource for Counter {
        fn next_u64(&self) -> Option<u64> {
            Some(self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
        }
    }

    #[derive(Debug)]
    struct Broken;

    impl RandomSource for Broken {
        fn next_u64(&self) -> Option<u64> {
            None
        }
    }

    fn base() -> Result<MessageBuilder, NetError> {
        Ok(Message::builder()
            .from(Mailbox::new("a@example.com")?)
            .to(Mailbox::new("b@example.org")?)
            .clock(Arc::new(FixedClock(
                UNIX_EPOCH + Duration::from_secs(1_797_930_300),
            )))
            .random(Arc::new(Counter(std::sync::atomic::AtomicU64::new(10)))))
    }

    fn text(message: &Message) -> String {
        String::from_utf8_lossy(message.formatted()).into_owned()
    }

    #[test]
    fn deterministic_headers_from_injected_clock_and_random() -> Result<(), NetError> {
        let message = base()?.subject("Hi").text("Body").build()?;
        assert_eq!(
            text(&message),
            "Date: Tue, 22 Dec 2026 09:05:00 +0000\r\n\
             From: a@example.com\r\n\
             To: b@example.org\r\n\
             Subject: Hi\r\n\
             Message-ID: <000000000000000a000000000000000b@example.com>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: quoted-printable\r\n\
             \r\n\
             Body\r\n"
        );
        Ok(())
    }

    #[test]
    fn header_injection_is_impossible() -> Result<(), NetError> {
        assert!(
            base()?
                .subject("x\r\nBcc: evil@example.net")
                .build()
                .is_err()
        );
        assert!(base()?.header("X-Note", "a\nb").build().is_err());
        assert!(base()?.header("X Note", "a").build().is_err());
        assert!(base()?.header("Bcc", "evil@example.net").build().is_err());
        assert!(base()?.header("content-type", "text/html").build().is_err());
        assert!(base()?.header("X-Ok", "fine").build().is_ok());
        Ok(())
    }

    #[test]
    fn required_parts_are_checked() -> Result<(), NetError> {
        assert!(
            Message::builder()
                .to(Mailbox::new("b@example.org")?)
                .build()
                .is_err()
        );
        assert!(
            Message::builder()
                .from(Mailbox::new("a@example.com")?)
                .build()
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn random_failure_is_an_error_not_a_made_up_id() -> Result<(), NetError> {
        let result = base()?.random(Arc::new(Broken)).build();
        assert!(matches!(result, Err(NetError::Crypto { .. })));
        Ok(())
    }

    #[test]
    fn base64_body_and_long_recipient_lists_fold() -> Result<(), NetError> {
        let mut builder = base()?
            .body_encoding(BodyEncoding::Base64)
            .text("日本語の本文");
        for i in 0..12 {
            builder = builder.cc(Mailbox::new(format!("person{i}@example.org"))?);
        }
        let out = text(&builder.build()?);
        assert!(
            out.contains("Content-Transfer-Encoding: base64\r\n\r\n5pel5pys6Kqe44Gu5pys5paH\r\n")
        );
        assert!(out.lines().all(|l| l.len() <= 78), "{out}");
        Ok(())
    }

    #[test]
    fn international_sender_needs_explicit_message_id_domain() -> Result<(), NetError> {
        let builder = base()?.from(Mailbox::new("a@例え.jp")?);
        assert!(builder.clone().build().is_err());
        assert!(builder.message_id_domain("example.jp").build().is_ok());
        Ok(())
    }
}
