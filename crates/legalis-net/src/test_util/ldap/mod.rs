//! A stateful mock LDAP server for the tests of LDAP clients.
//!
//! It holds a small directory ([`DirectoryEntry`]), checks simple-bind
//! passwords, evaluates search filters and scopes, supports StartTLS and
//! LDAPS with a run-time [`TestPki`], and can script failures
//! ([`LdapFault`]): rejected credentials, any result code, size limits,
//! referrals, malformed replies, dropped connections, Notices of
//! Disconnection, stalls, and data injected after the StartTLS response.
//!
//! Like real servers that allow it, the mock answers a simple bind with a
//! DN and an *empty* password with success (an RFC 4513 unauthenticated
//! bind). That is exactly why a client must never send one as a login;
//! [`MockLdapServer::binds`] shows whether it did.

mod directory;
mod session;

use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::io::{ServerThread, accept_loop, bind_local, wait_until};
use super::pki::TestPki;
use crate::error::NetError;
use crate::tls::TlsOptions;

pub use directory::DirectoryEntry;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The kind of request a fault applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LdapRequestKind {
    /// Simple (or SASL) bind.
    Bind,
    /// Search.
    Search,
    /// The StartTLS extended operation.
    StartTls,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FaultAction {
    /// Answer with this result (and referral URIs).
    Result {
        code: u32,
        message: String,
        referral: Vec<String>,
    },
    /// Return at most this many entries, then sizeLimitExceeded.
    SizeLimit(usize),
    /// Send bytes that are not a valid LDAP message.
    Malformed,
    /// Close the connection without answering.
    Disconnect,
    /// Send a Notice of Disconnection and close.
    Notice,
    /// Do not answer for this long.
    Stall(Duration),
    /// Append clear-text bytes to the StartTLS response.
    InjectAfterStartTls,
    /// Before the entries of a search, send this many search result
    /// references, each carrying one URI of this many bytes.
    References { count: usize, uri_bytes: usize },
}

/// A failure the mock injects for every request of a kind.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::test_util::ldap::{LdapFault, LdapRequestKind, MockLdapServer};
///
/// let server = MockLdapServer::builder()
///     .fault(LdapFault::invalid_credentials())
///     .fault(LdapFault::size_limit(1))
///     .fault(LdapFault::stall(LdapRequestKind::StartTls, Duration::from_secs(2)))
///     .start()?;
/// # drop(server);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LdapFault {
    pub(super) kind: LdapRequestKind,
    pub(super) action: FaultAction,
}

impl LdapFault {
    /// Every bind fails with `invalidCredentials` (49), even with the
    /// right password.
    pub fn invalid_credentials() -> Self {
        Self::result(LdapRequestKind::Bind, 49, "invalid credentials")
    }

    /// Answer every request of `kind` with result `code`.
    pub fn result(kind: LdapRequestKind, code: u32, message: impl Into<String>) -> Self {
        Self {
            kind,
            action: FaultAction::Result {
                code,
                message: message.into(),
                referral: Vec::new(),
            },
        }
    }

    /// Answer every request of `kind` with a referral (code 10) to `uris`.
    pub fn referral<S: Into<String>>(
        kind: LdapRequestKind,
        uris: impl IntoIterator<Item = S>,
    ) -> Self {
        Self {
            kind,
            action: FaultAction::Result {
                code: 10,
                message: "referral".to_string(),
                referral: uris.into_iter().map(Into::into).collect(),
            },
        }
    }

    /// Every search first returns `count` search result references, each
    /// with one URI of `uri_bytes` bytes (a hostile server flooding the
    /// client), then its entries.
    pub fn references(count: usize, uri_bytes: usize) -> Self {
        Self {
            kind: LdapRequestKind::Search,
            action: FaultAction::References { count, uri_bytes },
        }
    }

    /// Searches return at most `entries` entries, then
    /// `sizeLimitExceeded` (4) if more matched.
    pub fn size_limit(entries: usize) -> Self {
        Self {
            kind: LdapRequestKind::Search,
            action: FaultAction::SizeLimit(entries),
        }
    }

    /// Answer requests of `kind` with bytes that are not an LDAP message.
    pub fn protocol_error(kind: LdapRequestKind) -> Self {
        Self {
            kind,
            action: FaultAction::Malformed,
        }
    }

    /// Close the connection when a request of `kind` arrives.
    pub fn disconnect(kind: LdapRequestKind) -> Self {
        Self {
            kind,
            action: FaultAction::Disconnect,
        }
    }

    /// Send a Notice of Disconnection (`unavailable`) instead of answering
    /// a request of `kind`, then close.
    pub fn notice_of_disconnection(kind: LdapRequestKind) -> Self {
        Self {
            kind,
            action: FaultAction::Notice,
        }
    }

    /// Wait `delay` before handling a request of `kind`.
    pub fn stall(kind: LdapRequestKind, delay: Duration) -> Self {
        Self {
            kind,
            action: FaultAction::Stall(delay),
        }
    }

    /// Send clear-text bytes right after the StartTLS success response, as
    /// an attacker in the middle could (a correct client must refuse
    /// them).
    pub fn inject_after_start_tls() -> Self {
        Self {
            kind: LdapRequestKind::StartTls,
            action: FaultAction::InjectAfterStartTls,
        }
    }
}

/// A bind the mock received. The password is never recorded, only
/// whether one was supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedBind {
    dn: String,
    password_supplied: bool,
    tls: bool,
    result_code: u32,
}

impl RecordedBind {
    /// The bind DN.
    pub fn dn(&self) -> &str {
        &self.dn
    }

    /// Whether a non-empty password was sent.
    pub fn password_supplied(&self) -> bool {
        self.password_supplied
    }

    /// Whether the connection used TLS.
    pub fn tls(&self) -> bool {
        self.tls
    }

    /// The result code the mock answered with.
    pub fn result_code(&self) -> u32 {
        self.result_code
    }
}

/// A search the mock received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedSearch {
    base: String,
    filter: String,
    size_limit: u32,
    attributes: Vec<String>,
    tls: bool,
}

impl RecordedSearch {
    /// The base DN.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// The filter, in RFC 4515 text form.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The requested size limit.
    pub fn size_limit(&self) -> u32 {
        self.size_limit
    }

    /// The requested attributes.
    pub fn attributes(&self) -> &[String] {
        &self.attributes
    }

    /// Whether the connection used TLS.
    pub fn tls(&self) -> bool {
        self.tls
    }
}

#[derive(Debug, Default)]
pub(super) struct Shared {
    pub(super) binds: Mutex<Vec<RecordedBind>>,
    pub(super) searches: Mutex<Vec<RecordedSearch>>,
    pub(super) errors: Mutex<Vec<String>>,
    pub(super) connections: AtomicUsize,
    pub(super) start_tls: AtomicUsize,
}

/// Builder for [`MockLdapServer`].
#[derive(Debug, Clone)]
pub struct MockLdapServerBuilder {
    pub(super) entries: Vec<DirectoryEntry>,
    pub(super) start_tls: bool,
    pub(super) ldaps: bool,
    pub(super) require_tls_for_bind: bool,
    pub(super) pki: Option<TestPki>,
    pub(super) faults: Vec<LdapFault>,
}

impl Default for MockLdapServerBuilder {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            start_tls: true,
            ldaps: false,
            require_tls_for_bind: false,
            pki: None,
            faults: Vec::new(),
        }
    }
}

impl MockLdapServerBuilder {
    /// Add an entry to the directory.
    pub fn entry(mut self, entry: DirectoryEntry) -> Self {
        self.entries.push(entry);
        self
    }

    /// Offer StartTLS (default on). When off, the mock refuses it with
    /// `protocolError` like a server without TLS.
    pub fn start_tls(mut self, enabled: bool) -> Self {
        self.start_tls = enabled;
        self
    }

    /// TLS from the first byte (LDAPS).
    pub fn ldaps(mut self) -> Self {
        self.ldaps = true;
        self
    }

    /// Answer binds over clear text with `confidentialityRequired` (13).
    pub fn require_tls_for_bind(mut self, required: bool) -> Self {
        self.require_tls_for_bind = required;
        self
    }

    /// Use this PKI instead of a fresh one.
    pub fn pki(mut self, pki: TestPki) -> Self {
        self.pki = Some(pki);
        self
    }

    /// Inject a failure.
    pub fn fault(mut self, fault: LdapFault) -> Self {
        self.faults.push(fault);
        self
    }

    /// Start the server on `127.0.0.1`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created; PKI
    /// errors.
    pub fn start(mut self) -> Result<MockLdapServer, NetError> {
        let pki = match self.pki.take() {
            Some(pki) => pki,
            None => TestPki::generate()?,
        };
        let tls_config = pki.server_config(&[])?;
        self.pki = Some(pki.clone());
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(Shared::default());
        let shutdown = Arc::new(AtomicBool::new(false));
        let script = Arc::new(self);
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-ldap", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    shared.connections.fetch_add(1, Ordering::SeqCst);
                    session::serve(tcp, &script, &tls_config, &shared, &conn_flag);
                });
            })?
        };
        Ok(MockLdapServer {
            addr,
            pki,
            shared,
            _thread: thread,
        })
    }
}

/// A running mock LDAP server; stops when dropped.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::ldap::{LdapClient, LdapCredentials};
/// use legalis_net::test_util::ldap::{DirectoryEntry, LdapFault, MockLdapServer};
///
/// let server = MockLdapServer::builder()
///     .entry(DirectoryEntry::new("cn=admin,dc=example,dc=org").password("right"))
///     .fault(LdapFault::invalid_credentials())
///     .start()?;
/// let client = LdapClient::builder("localhost")
///     .port(server.port())
///     .tls_options(server.tls_options())
///     .build()?;
/// let mut connection = client.connect().await?;
/// let credentials = LdapCredentials::simple("cn=admin,dc=example,dc=org", "right")?;
/// let err = connection.bind(&credentials).await.err().ok_or("rejected")?;
/// assert!(err.as_ldap().is_some_and(|e| e.is_invalid_credentials()));
/// assert_eq!(server.binds()[0].result_code(), 49);
/// assert!(server.binds()[0].tls());
/// # Ok(())
/// # }
/// ```
pub struct MockLdapServer {
    addr: SocketAddr,
    pki: TestPki,
    shared: Arc<Shared>,
    _thread: ServerThread,
}

impl fmt::Debug for MockLdapServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockLdapServer")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl MockLdapServer {
    /// Configure a server.
    pub fn builder() -> MockLdapServerBuilder {
        MockLdapServerBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The listening port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The PKI whose server certificate the mock presents (for
    /// `localhost` and `127.0.0.1`).
    pub fn pki(&self) -> &TestPki {
        &self.pki
    }

    /// Client trust settings that trust only the mock's CA.
    pub fn tls_options(&self) -> TlsOptions {
        self.pki.tls_options()
    }

    /// The binds received so far (passwords are never recorded).
    pub fn binds(&self) -> Vec<RecordedBind> {
        lock(&self.shared.binds).clone()
    }

    /// The searches received so far.
    pub fn searches(&self) -> Vec<RecordedSearch> {
        lock(&self.shared.searches).clone()
    }

    /// Connections accepted so far.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// Successful StartTLS upgrades so far.
    pub fn start_tls_count(&self) -> usize {
        self.shared.start_tls.load(Ordering::SeqCst)
    }

    /// Protocol problems the mock saw in what clients sent.
    pub fn errors(&self) -> Vec<String> {
        lock(&self.shared.errors).clone()
    }

    /// Wait until at least `count` binds were received.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] after `timeout`.
    pub fn wait_for_binds(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<Vec<RecordedBind>, NetError> {
        wait_until("mock LDAP binds", timeout, || {
            let binds = self.binds();
            (binds.len() >= count).then_some(binds)
        })
    }
}
