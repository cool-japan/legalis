//! LDAPv3 client (RFC 4511) for directory authentication.
//!
//! - [`LdapClient`] connects over StartTLS (default), LDAPS, or (only when
//!   asked) clear text, and verifies the server certificate through
//!   [`crate::TlsOptions`]. Every connect, handshake and operation has a
//!   deadline ([`LdapTimeouts`]).
//! - [`LdapConnection`] runs simple binds, searches and unbinds. A simple
//!   bind needs [`LdapCredentials`], which refuse an empty password or DN:
//!   RFC 4513 makes such a bind *unauthenticated*, and many servers answer
//!   it with success, so it must never count as a login. Passwords are not
//!   sent over a connection without TLS unless that is explicitly allowed.
//! - [`Filter`] parses the RFC 4515 string form (all of it: `&`, `|`, `!`,
//!   equality, substrings, `>=`, `<=`, `~=`, presence, extensible matches,
//!   `\HH` escapes) into the structure that goes on the wire.
//!   [`escape_filter_value`] and [`escape_dn_value`] make user input safe
//!   to embed.
//! - [`LdapAuthenticator`] implements the usual login flow: service bind,
//!   search for exactly one entry with an escaped filter, bind as that
//!   entry, return its attributes and groups.
//! - Result codes map to [`ResultCode`] inside a typed [`LdapError`]
//!   (boxed in [`crate::NetError::Ldap`]); referrals are reported, never
//!   followed; a Notice of Disconnection ends the connection.
//!
//! The BER decoder is bounded: definite lengths only, a limit on message
//! size and nesting depth, and arbitrary bytes never cause a panic.
//!
//! The mock server for tests is `legalis_net::test_util::ldap::MockLdapServer`
//! (feature `test-util`).
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_net::ldap::{LdapClient, LdapCredentials, LdapError, LdapTlsMode};
//! use legalis_net::test_util::ldap::{DirectoryEntry, MockLdapServer};
//!
//! let server = MockLdapServer::builder()
//!     .entry(DirectoryEntry::new("uid=carol,dc=example,dc=org").password("pw"))
//!     .start()?;
//!
//! // Without TLS, the password is not sent unless explicitly allowed.
//! let plain = LdapClient::builder("127.0.0.1")
//!     .port(server.port())
//!     .tls_mode(LdapTlsMode::Plaintext)
//!     .build()?;
//! let mut connection = plain.connect().await?;
//! let credentials = LdapCredentials::simple("uid=carol,dc=example,dc=org", "pw")?;
//! let err = connection.bind(&credentials).await.err().ok_or("refused")?;
//! assert_eq!(err.as_ldap(), Some(&LdapError::CleartextBindRefused));
//! assert_eq!(server.binds().len(), 0, "nothing was sent");
//! # Ok(())
//! # }
//! ```

mod auth;
mod client;
pub(crate) mod codec;
mod error;
mod escape;
pub(crate) mod filter;
mod types;

pub use auth::{
    AuthenticatedUser, DN_PLACEHOLDER, GroupSearch, LdapAuthenticator, LdapAuthenticatorBuilder,
    USER_PLACEHOLDER,
};
pub use client::{
    DEFAULT_MAX_ENTRIES, DEFAULT_MAX_MESSAGE_SIZE, DEFAULT_MAX_REFERENCES,
    DEFAULT_MAX_RESULT_BYTES, DEFAULT_PORT, LDAPS_PORT, LdapClient, LdapClientBuilder,
    LdapConnection,
};
pub use error::{LdapError, LdapOperation, ResultCode};
pub use escape::{escape_dn_value, escape_filter_bytes, escape_filter_value};
pub use filter::{Filter, MAX_FILTER_DEPTH};
pub use types::{
    Attribute, DerefAliases, LdapCredentials, LdapTimeouts, LdapTlsMode, SearchEntry,
    SearchRequest, SearchResult, SearchScope,
};
