//! SMTP-specific failures, carried in [`NetError::Smtp`].

use std::fmt;

use super::client::{AuthMechanism, RecipientResult};
use super::reply::Reply;
use crate::error::NetError;

/// The SMTP command (or phase) a reply belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SmtpStep {
    /// The server greeting after connecting.
    Greeting,
    /// `EHLO`.
    Ehlo,
    /// `HELO` (fallback when `EHLO` is not supported).
    Helo,
    /// `STARTTLS`.
    StartTls,
    /// `AUTH` and its challenge-response exchange.
    Auth,
    /// `MAIL FROM`.
    MailFrom,
    /// `RCPT TO`.
    RcptTo,
    /// `DATA` (the `354` go-ahead).
    Data,
    /// The final reply after the message content and `.`.
    DataEnd,
    /// Sending the message content.
    DataTransfer,
    /// `RSET`.
    Rset,
    /// `QUIT`.
    Quit,
}

impl fmt::Display for SmtpStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Greeting => "greeting",
            Self::Ehlo => "EHLO",
            Self::Helo => "HELO",
            Self::StartTls => "STARTTLS",
            Self::Auth => "AUTH",
            Self::MailFrom => "MAIL FROM",
            Self::RcptTo => "RCPT TO",
            Self::Data => "DATA",
            Self::DataEnd => "end of data",
            Self::DataTransfer => "message transfer",
            Self::Rset => "RSET",
            Self::Quit => "QUIT",
        })
    }
}

/// Why an SMTP submission failed at the protocol level. Transport
/// failures, timeouts and malformed replies are reported as
/// [`NetError::Transport`], [`NetError::Timeout`] and
/// [`NetError::Protocol`].
///
/// No variant ever contains a credential: reply texts received during
/// authentication are scrubbed of the username, password and their
/// encoded forms.
///
/// ```
/// use legalis_net::NetError;
/// use legalis_net::smtp::SmtpError;
///
/// let err: NetError = SmtpError::AuthRequiresTls.into();
/// assert!(matches!(&err, NetError::Smtp(e) if matches!(**e, SmtpError::AuthRequiresTls)));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SmtpError {
    /// The server answered a command with a failure reply.
    #[error("SMTP server rejected {command}: {reply}")]
    #[non_exhaustive]
    Rejected {
        /// The command that was rejected.
        command: SmtpStep,
        /// The server's reply.
        reply: Reply,
    },

    /// The server rejected the credentials (typically `535 5.7.8`) or
    /// failed the exchange.
    #[error("SMTP authentication with {mechanism} failed: {reply}")]
    #[non_exhaustive]
    AuthenticationFailed {
        /// The mechanism used.
        mechanism: AuthMechanism,
        /// The server's (scrubbed) reply.
        reply: Reply,
    },

    /// TLS is required (the default) but the server does not offer
    /// `STARTTLS`. Nothing beyond `EHLO` was sent in clear text.
    #[error(
        "the SMTP server at {server} does not offer STARTTLS and TLS is required; \
         nothing was sent in clear text"
    )]
    #[non_exhaustive]
    StartTlsUnavailable {
        /// The server, as `smtp://host:port`.
        server: String,
    },

    /// Credentials are configured but the connection is not encrypted and
    /// clear-text authentication was not explicitly allowed.
    #[error(
        "refusing to send SMTP credentials over an unencrypted connection \
         (use TLS, or allow_auth_without_tls)"
    )]
    AuthRequiresTls,

    /// The server offers none of the configured authentication mechanisms.
    #[error("the SMTP server offers no usable authentication mechanism (offered: {offered:?})")]
    #[non_exhaustive]
    AuthUnavailable {
        /// Mechanisms the server advertised.
        offered: Vec<String>,
    },

    /// Every recipient was refused; no message was sent.
    #[error("the SMTP server rejected every recipient ({} in total)", results.len())]
    #[non_exhaustive]
    AllRecipientsRejected {
        /// The reply for each recipient.
        results: Vec<RecipientResult>,
    },

    /// The message is larger than the limit the server advertised with
    /// the `SIZE` extension; nothing was sent.
    #[error("message of {size} bytes exceeds the SMTP server limit of {limit} bytes")]
    #[non_exhaustive]
    MessageTooLarge {
        /// The message size in bytes.
        size: u64,
        /// The server limit in bytes.
        limit: u64,
    },

    /// An address is internationalised but the server does not offer
    /// `SMTPUTF8`.
    #[error("the message needs the SMTPUTF8 extension, which the server does not offer")]
    Utf8Unsupported,

    /// The content contains 8-bit bytes but the server does not offer
    /// `8BITMIME` (RFC 6152).
    #[error("the message contains 8-bit data but the server does not offer 8BITMIME")]
    EightBitUnsupported,
}

impl SmtpError {
    /// Whether this failure is an authentication failure.
    pub fn is_auth_failure(&self) -> bool {
        matches!(self, Self::AuthenticationFailed { .. })
    }

    /// Whether retrying later may succeed (a `4xx` reply).
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Rejected { reply, .. } | Self::AuthenticationFailed { reply, .. } => {
                reply.is_transient()
            }
            Self::AllRecipientsRejected { results } => {
                results.iter().any(RecipientResult::is_transient)
            }
            _ => false,
        }
    }
}

impl From<SmtpError> for NetError {
    fn from(err: SmtpError) -> Self {
        NetError::Smtp(Box::new(err))
    }
}
