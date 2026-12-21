//! Syslog sender: RFC 5424 messages over UDP (RFC 5426), TCP with
//! octet-counting framing (RFC 6587) and TLS (RFC 5425).
//!
//! - [`SyslogMessage`]: PRI from [`Facility`] and [`Severity`], version 1,
//!   an RFC 3339 timestamp in UTC with microseconds (from the message or
//!   an injected clock), HOSTNAME / APP-NAME / PROCID / MSGID validated
//!   against the RFC 5424 character set and lengths, structured data
//!   ([`SdElement`]) with `"`, `\` and `]` escaped, and a body that is
//!   either UTF-8 text (sent after a byte order mark, as §6.4 requires) or
//!   raw octets (no BOM).
//! - [`SyslogClient`]: one datagram per message over UDP, or a persistent
//!   TCP / TLS connection with `LEN SP MSG` framing that is re-opened when
//!   the collector closes it. Messages over the size limit are refused,
//!   never truncated. Every connect, handshake and write has a deadline.
//! - The mock collectors for tests are in
//!   `legalis_net::test_util::syslog` (feature `test-util`).
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::time::Duration;
//! use legalis_net::syslog::{Facility, SdElement, Severity, SyslogClient, SyslogMessage};
//! use legalis_net::test_util::syslog::MockSyslogCollector;
//!
//! let collector = MockSyslogCollector::udp()?;
//! let client = SyslogClient::udp("127.0.0.1", collector.port())
//!     .hostname("app01.example")?
//!     .app_name("legalis")?
//!     .build()?;
//! let message = SyslogMessage::new(Facility::Auth, Severity::Warning)
//!     .msgid("LOGIN")?
//!     .structured_data(SdElement::new("origin")?.param("ip", "192.0.2.7")?)
//!     .text("failed login");
//! client.send(&message).await?;
//! let frames = collector.wait_for(1, Duration::from_secs(5))?;
//! assert!(frames[0].text().starts_with("<36>1 "));
//! assert!(frames[0].text().contains(" app01.example legalis "));
//! assert!(frames[0].text().ends_with("[origin ip=\"192.0.2.7\"] \u{feff}failed login"));
//! # Ok(())
//! # }
//! ```

mod client;
mod error;
mod message;

pub use client::{
    DEFAULT_STREAM_MAX_MESSAGE, DEFAULT_UDP_MAX_MESSAGE, SyslogClient, SyslogClientBuilder,
    SyslogTimeouts, TLS_PORT, UDP_PORT,
};
pub use error::SyslogError;
pub use message::{BOM, Facility, NILVALUE, SdElement, Severity, SyslogMessage};
