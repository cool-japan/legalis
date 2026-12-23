//! SMTP message submission (RFC 5321 / RFC 6409) with STARTTLS (RFC 3207)
//! or implicit TLS (RFC 8314), and an RFC 5322 / MIME message builder.
//!
//! - [`SmtpClient`]: one connection per submission. TLS is required by
//!   default: when the server does not offer `STARTTLS` the client stops
//!   after `EHLO` with [`SmtpError::StartTlsUnavailable`] instead of
//!   continuing in clear text. `AUTH PLAIN` and `AUTH LOGIN` are only used
//!   over TLS unless explicitly allowed, and credentials never appear in an
//!   error, `Debug` output or log line. Multi-line replies and RFC 3463
//!   enhanced status codes are parsed, each recipient gets its own result,
//!   and every phase has a deadline ([`SmtpTimeouts`]).
//! - [`Message`] / [`MessageBuilder`]: headers with RFC 2047 encoded words
//!   for non-ASCII text, `Message-ID`, `Date` from an injected clock, a
//!   UTF-8 text body as quoted-printable or base64, attachments as
//!   `multipart/mixed`. A CR or LF in any header value or address is an
//!   error, so header injection is impossible.
//! - The mock server for tests is
//!   `legalis_net::test_util::smtp::MockSmtpServer` (feature `test-util`).
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_net::NetError;
//! use legalis_net::smtp::{Mailbox, Message, SmtpClient, SmtpError};
//! use legalis_net::test_util::smtp::MockSmtpServer;
//!
//! // A server without STARTTLS: the default client refuses to go on.
//! let server = MockSmtpServer::builder().start()?;
//! let client = SmtpClient::builder("localhost", server.port()).build()?;
//! let message = Message::builder()
//!     .from(Mailbox::new("registry@example.com")?)
//!     .to(Mailbox::new("counsel@example.org")?)
//!     .text("hello")
//!     .build()?;
//! let err = client.send(&message).await.err().ok_or("must fail")?;
//! assert!(matches!(
//!     &err,
//!     NetError::Smtp(e) if matches!(**e, SmtpError::StartTlsUnavailable { .. })
//! ));
//! assert!(server.messages().is_empty());
//! # Ok(())
//! # }
//! ```

mod address;
mod client;
mod data;
mod encoding;
mod error;
#[cfg(test)]
mod fuzz;
mod message;
mod reply;
mod session;

pub use address::{Envelope, Mailbox};
pub use client::{
    AuthMechanism, RecipientResult, SUBMISSION_PORT, SUBMISSIONS_PORT, SendReport, SmtpClient,
    SmtpClientBuilder, SmtpCredentials, SmtpTimeouts, TlsMode,
};
pub use error::{SmtpError, SmtpStep};
pub use message::{Attachment, BodyEncoding, Message, MessageBuilder};
pub use reply::{EnhancedCode, Reply};
