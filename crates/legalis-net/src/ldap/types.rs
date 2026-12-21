//! Requests, results, credentials and settings of the LDAP client.

use std::fmt;
use std::time::Duration;

use crate::error::NetError;
use crate::redact::REDACTED;

use super::error::LdapError;
use super::filter::Filter;

/// The scope of a search (RFC 4511 section 4.5.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SearchScope {
    /// Only the base entry.
    Base,
    /// The immediate children of the base entry.
    OneLevel,
    /// The base entry and everything below it.
    #[default]
    Subtree,
}

impl SearchScope {
    pub(crate) fn code(self) -> u32 {
        match self {
            Self::Base => 0,
            Self::OneLevel => 1,
            Self::Subtree => 2,
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Base),
            1 => Some(Self::OneLevel),
            2 => Some(Self::Subtree),
            _ => None,
        }
    }
}

/// Alias dereferencing during a search (RFC 4511 section 4.5.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DerefAliases {
    /// Never dereference aliases.
    #[default]
    Never,
    /// Dereference aliases below the base only.
    InSearching,
    /// Dereference the base only.
    FindingBase,
    /// Always dereference.
    Always,
}

impl DerefAliases {
    pub(crate) fn code(self) -> u32 {
        match self {
            Self::Never => 0,
            Self::InSearching => 1,
            Self::FindingBase => 2,
            Self::Always => 3,
        }
    }
}

/// A search: base DN, scope, filter, limits and the attributes to return.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::ldap::{Filter, SearchRequest, SearchScope};
///
/// let request = SearchRequest::new("ou=people,dc=example,dc=org", Filter::parse("(uid=alice)")?)
///     .scope(SearchScope::OneLevel)
///     .attributes(["cn", "mail", "memberOf"])
///     .size_limit(10)
///     .time_limit(Duration::from_secs(5));
/// assert_eq!(request.filter().to_string(), "(uid=alice)");
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRequest {
    pub(crate) base: String,
    pub(crate) scope: SearchScope,
    pub(crate) deref: DerefAliases,
    pub(crate) filter: Filter,
    pub(crate) attributes: Vec<String>,
    pub(crate) size_limit: u32,
    pub(crate) time_limit: Duration,
    pub(crate) types_only: bool,
}

impl SearchRequest {
    /// A subtree search under `base` for `filter`, returning all user
    /// attributes, with no server-side size or time limit (the client's own
    /// limits still apply).
    pub fn new(base: impl Into<String>, filter: Filter) -> Self {
        Self {
            base: base.into(),
            scope: SearchScope::Subtree,
            deref: DerefAliases::Never,
            filter,
            attributes: Vec::new(),
            size_limit: 0,
            time_limit: Duration::ZERO,
            types_only: false,
        }
    }

    /// The search scope (default [`SearchScope::Subtree`]).
    pub fn scope(mut self, scope: SearchScope) -> Self {
        self.scope = scope;
        self
    }

    /// Alias dereferencing (default [`DerefAliases::Never`]).
    pub fn deref_aliases(mut self, deref: DerefAliases) -> Self {
        self.deref = deref;
        self
    }

    /// Return only these attributes (default: all user attributes). Use
    /// `"1.1"` alone to return no attributes, `"*"` and `"+"` for all user
    /// and operational attributes.
    pub fn attributes<S: Into<String>>(mut self, attributes: impl IntoIterator<Item = S>) -> Self {
        self.attributes = attributes.into_iter().map(Into::into).collect();
        self
    }

    /// Ask the server to return at most `entries` entries (0: no limit).
    pub fn size_limit(mut self, entries: u32) -> Self {
        self.size_limit = entries;
        self
    }

    /// Ask the server to spend at most `limit` (whole seconds, rounded up;
    /// zero: no limit).
    pub fn time_limit(mut self, limit: Duration) -> Self {
        self.time_limit = limit;
        self
    }

    /// Return attribute names without values.
    pub fn types_only(mut self, types_only: bool) -> Self {
        self.types_only = types_only;
        self
    }

    /// The base DN.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// The filter.
    pub fn filter(&self) -> &Filter {
        &self.filter
    }

    pub(crate) fn time_limit_seconds(&self) -> u32 {
        let secs = self.time_limit.as_secs() + u64::from(self.time_limit.subsec_nanos() > 0);
        u32::try_from(secs).unwrap_or(u32::MAX)
    }
}

/// One attribute of an entry: its type and values (binary-safe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    name: String,
    values: Vec<Vec<u8>>,
}

impl Attribute {
    /// An attribute.
    pub fn new(name: impl Into<String>, values: Vec<Vec<u8>>) -> Self {
        Self {
            name: name.into(),
            values,
        }
    }

    /// The attribute description as the server sent it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The raw values.
    pub fn values(&self) -> &[Vec<u8>] {
        &self.values
    }

    /// The values that are valid UTF-8.
    pub fn str_values(&self) -> impl Iterator<Item = &str> {
        self.values
            .iter()
            .filter_map(|v| std::str::from_utf8(v).ok())
    }
}

/// A directory entry returned by a search.
///
/// Attribute names are matched case-insensitively, as LDAP requires.
///
/// ```
/// use legalis_net::ldap::{Attribute, SearchEntry};
///
/// let entry = SearchEntry::new(
///     "uid=alice,dc=example,dc=org",
///     vec![Attribute::new("memberOf", vec![b"cn=staff".to_vec(), b"cn=admins".to_vec()])],
/// );
/// assert_eq!(entry.values_str("MEMBEROF"), ["cn=staff", "cn=admins"]);
/// assert_eq!(entry.first_str("memberof"), Some("cn=staff"));
/// assert_eq!(entry.first_str("mail"), None);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchEntry {
    dn: String,
    attributes: Vec<Attribute>,
}

impl SearchEntry {
    /// An entry.
    pub fn new(dn: impl Into<String>, attributes: Vec<Attribute>) -> Self {
        Self {
            dn: dn.into(),
            attributes,
        }
    }

    /// The distinguished name.
    pub fn dn(&self) -> &str {
        &self.dn
    }

    /// All attributes, in the order the server sent them.
    pub fn attributes(&self) -> &[Attribute] {
        &self.attributes
    }

    /// The attribute named `name` (case-insensitive).
    pub fn attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(name))
    }

    /// The UTF-8 values of `name` (empty if absent).
    pub fn values_str(&self, name: &str) -> Vec<&str> {
        self.attribute(name)
            .map(|a| a.str_values().collect())
            .unwrap_or_default()
    }

    /// The first UTF-8 value of `name`.
    pub fn first_str(&self, name: &str) -> Option<&str> {
        self.attribute(name).and_then(|a| a.str_values().next())
    }
}

/// The outcome of a search: entries and continuation references.
///
/// Continuation references (RFC 4511 section 4.5.3) point to other servers
/// that may hold more entries; they are reported, never followed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResult {
    pub(crate) entries: Vec<SearchEntry>,
    pub(crate) references: Vec<String>,
}

impl SearchResult {
    /// The entries, in the order received.
    pub fn entries(&self) -> &[SearchEntry] {
        &self.entries
    }

    /// Take the entries.
    pub fn into_entries(self) -> Vec<SearchEntry> {
        self.entries
    }

    /// The continuation reference URIs (not followed).
    pub fn references(&self) -> &[String] {
        &self.references
    }
}

/// Simple-bind credentials: a DN and a non-empty password.
///
/// The password is never shown by `Debug` and never appears in an error.
///
/// ```
/// use legalis_net::ldap::{LdapCredentials, LdapError};
///
/// let credentials = LdapCredentials::simple("cn=svc,dc=example,dc=org", "s3cret")?;
/// assert!(!format!("{credentials:?}").contains("s3cret"));
///
/// // An empty password would be an unauthenticated bind (RFC 4513): refused.
/// let err = LdapCredentials::simple("cn=svc,dc=example,dc=org", "").err().ok_or("refused")?;
/// assert_eq!(err.as_ldap(), Some(&LdapError::EmptyPassword));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct LdapCredentials {
    dn: String,
    password: String,
}

impl LdapCredentials {
    /// Credentials for a simple bind as `dn`.
    ///
    /// # Errors
    ///
    /// [`LdapError::EmptyBindDn`] or [`LdapError::EmptyPassword`] (inside
    /// [`NetError::Ldap`]): either would turn the bind into an anonymous or
    /// unauthenticated one, which must never count as a login.
    pub fn simple(dn: impl Into<String>, password: impl Into<String>) -> Result<Self, NetError> {
        let dn = dn.into();
        let password = password.into();
        if dn.trim().is_empty() {
            return Err(LdapError::EmptyBindDn.into());
        }
        if password.is_empty() {
            return Err(LdapError::EmptyPassword.into());
        }
        Ok(Self { dn, password })
    }

    /// The bind DN.
    pub fn dn(&self) -> &str {
        &self.dn
    }

    pub(crate) fn password(&self) -> &str {
        &self.password
    }
}

impl fmt::Debug for LdapCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LdapCredentials")
            .field("dn", &self.dn)
            .field("password", &REDACTED)
            .finish()
    }
}

/// How the LDAP connection is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum LdapTlsMode {
    /// Connect in clear text and upgrade with the StartTLS extended
    /// operation before anything else (default; port 389). If the server
    /// refuses StartTLS the connection fails; it is never used in clear.
    #[default]
    StartTls,
    /// TLS from the first byte (LDAPS, port 636).
    Ldaps,
    /// No TLS. Binds are refused unless
    /// [`super::LdapClientBuilder::allow_cleartext_bind`] is set.
    Plaintext,
}

/// Limits for connecting, the TLS handshake and each operation.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::ldap::LdapTimeouts;
///
/// let timeouts = LdapTimeouts::new().operation(Duration::from_secs(5));
/// assert_eq!(timeouts.operation_timeout(), Duration::from_secs(5));
/// assert_eq!(timeouts.connect_timeout(), Duration::from_secs(10));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LdapTimeouts {
    connect: Duration,
    tls_handshake: Duration,
    operation: Duration,
}

impl Default for LdapTimeouts {
    fn default() -> Self {
        Self::new()
    }
}

impl LdapTimeouts {
    /// Connect 10 s, TLS handshake 10 s, each operation (request and the
    /// complete response) 30 s.
    pub fn new() -> Self {
        Self {
            connect: Duration::from_secs(10),
            tls_handshake: Duration::from_secs(10),
            operation: Duration::from_secs(30),
        }
    }

    /// The same limit for every step.
    pub fn uniform(limit: Duration) -> Self {
        Self {
            connect: limit,
            tls_handshake: limit,
            operation: limit,
        }
    }

    /// Limit for establishing the TCP connection.
    pub fn connect(mut self, limit: Duration) -> Self {
        self.connect = limit;
        self
    }

    /// Limit for the TLS handshake.
    pub fn tls_handshake(mut self, limit: Duration) -> Self {
        self.tls_handshake = limit;
        self
    }

    /// Limit for one operation: sending the request and receiving the
    /// complete response (all entries of a search).
    pub fn operation(mut self, limit: Duration) -> Self {
        self.operation = limit;
        self
    }

    /// The connect limit.
    pub fn connect_timeout(&self) -> Duration {
        self.connect
    }

    /// The TLS handshake limit.
    pub fn tls_handshake_timeout(&self) -> Duration {
        self.tls_handshake
    }

    /// The per-operation limit.
    pub fn operation_timeout(&self) -> Duration {
        self.operation
    }
}
