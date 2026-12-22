//! A NATS mock server (feature `test-util` with `nats`) that speaks the
//! client protocol with real routing, so code that uses a NATS client can
//! be tested without `nats-server`.
//!
//! Supported: `INFO` / `CONNECT` / `PING` / `PONG`, `PUB` and `HPUB`,
//! `SUB` (with queue groups: each message goes to one member, in turn) and
//! `UNSUB` (with a maximum), `MSG` / `HMSG` delivery, `echo`, no-responder
//! replies (status 503) for requests nobody answers, `max_payload`
//! enforcement (`-ERR 'Maximum Payload Violation'` and the connection is
//! closed), publish permissions (`-ERR 'Permissions Violation ...'`, the
//! connection stays open), TLS after `INFO` or TLS first, and
//! authentication by token, user and password, NKey (the Ed25519
//! signature of the nonce is verified) or user JWT (the signature is
//! verified against the JWT's `sub` key; the JWT's own issuer signature
//! is not checked).
//!
//! With [`MockNatsServerBuilder::jetstream`] it also emulates the parts of
//! JetStream that [`crate::nats::jetstream`] uses: streams (create,
//! update, info, delete; limits and work-queue retention; `max_msgs`;
//! de-duplication by `Nats-Msg-Id`; `Nats-Expected-Stream` and
//! `Nats-Expected-Last-Sequence`), durable pull consumers (create, info,
//! delete; `MSG.NEXT` with `batch`, `expires` and `no_wait`, ending with
//! status 404 or 408), and acknowledgements (`+ACK`, `-NAK` with delay,
//! `+WPI`, `+TERM`, redelivery after `ack_wait`, `max_deliver`), with a
//! reply when the acknowledgement asks for one.
//!
//! Faults can be injected: every connection closed at once
//! ([`MockNatsServer::kill_connections`]), JetStream publish
//! acknowledgements lost ([`MockNatsServer::drop_pub_acks`]), and `PING`s
//! left unanswered ([`MockNatsServer::ignore_pings`]).
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_net::nats::NatsClient;
//! use legalis_net::test_util::nats::MockNatsServer;
//!
//! let server = MockNatsServer::start()?;
//! let nats = NatsClient::connect_url(&server.url()).await?;
//! let mut events = nats.subscribe("statutes.>").await?;
//! nats.publish("statutes.amended", b"42").await?;
//! let message = events.next().await.ok_or("closed")?;
//! assert_eq!(message.payload(), b"42");
//! assert_eq!(server.published().len(), 1);
//! # Ok(())
//! # }
//! ```
//!
//! The nonce is a counter-derived string, not random: the mock is for
//! tests, not for authenticating anyone.

mod jetstream;
mod session;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use zeroize::Zeroizing;

use super::TestPki;
use super::io::{ServerThread, accept_loop, bind_local, wait_until};
use crate::error::NetError;
use jetstream::JsState;

/// A connection is closed after this long without traffic.
const IDLE_LIMIT: Duration = Duration::from_secs(60);
/// Default `max_payload`.
pub const DEFAULT_MAX_PAYLOAD: usize = 1024 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether `subject` matches the subscription `pattern` (`*` one token,
/// `>` one or more trailing tokens).
pub(crate) fn subject_matches(pattern: &str, subject: &str) -> bool {
    let mut pattern_tokens = pattern.split('.');
    let mut subject_tokens = subject.split('.');
    loop {
        match (pattern_tokens.next(), subject_tokens.next()) {
            (Some(">"), Some(_)) => return true,
            (Some("*"), Some(_)) => {}
            (Some(p), Some(s)) if p == s => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// How clients must authenticate.
#[derive(Clone, Default)]
enum AuthMode {
    #[default]
    None,
    Token(Zeroizing<String>),
    Users(Vec<(String, Zeroizing<String>)>),
    Nkeys(Vec<String>),
    Jwt,
}

/// Configures a [`MockNatsServer`].
#[derive(Default)]
pub struct MockNatsServerBuilder {
    auth: AuthMode,
    tls: Option<Arc<rustls::ServerConfig>>,
    tls_error: Option<NetError>,
    tls_first: bool,
    tls_optional: bool,
    max_payload: Option<usize>,
    no_headers: bool,
    jetstream: bool,
    deny_publish: Vec<String>,
}

impl fmt::Debug for MockNatsServerBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockNatsServerBuilder")
            .field("tls", &self.tls.is_some())
            .field("jetstream", &self.jetstream)
            .finish_non_exhaustive()
    }
}

impl MockNatsServerBuilder {
    /// Require this token.
    pub fn token(mut self, token: &str) -> Self {
        self.auth = AuthMode::Token(Zeroizing::new(token.to_string()));
        self
    }

    /// Accept this user and password (call again for more users).
    pub fn user(mut self, name: &str, password: &str) -> Self {
        let entry = (name.to_string(), Zeroizing::new(password.to_string()));
        match &mut self.auth {
            AuthMode::Users(users) => users.push(entry),
            _ => self.auth = AuthMode::Users(vec![entry]),
        }
        self
    }

    /// Accept NKey authentication by this user public key (`U...`; call
    /// again for more keys).
    pub fn nkey(mut self, public_key: &str) -> Self {
        match &mut self.auth {
            AuthMode::Nkeys(keys) => keys.push(public_key.to_string()),
            _ => self.auth = AuthMode::Nkeys(vec![public_key.to_string()]),
        }
        self
    }

    /// Require a user JWT and a nonce signature by the key in its `sub`.
    pub fn jwt(mut self) -> Self {
        self.auth = AuthMode::Jwt;
        self
    }

    /// Require TLS with the server certificate of `pki` (upgraded after
    /// `INFO`, as NATS does).
    pub fn tls(mut self, pki: &TestPki) -> Self {
        match pki.server_config(&[]) {
            Ok(config) => self.tls = Some(config),
            Err(e) => self.tls_error = Some(e),
        }
        self
    }

    /// Start TLS before `INFO` (`handshake_first`).
    pub fn tls_first(mut self, first: bool) -> Self {
        self.tls_first = first;
        self
    }

    /// Offer TLS without requiring it (`tls_available`). Clients that do
    /// not upgrade are served in plain text.
    pub fn tls_optional(mut self, optional: bool) -> Self {
        self.tls_optional = optional;
        self
    }

    /// The `max_payload` announced and enforced (default
    /// [`DEFAULT_MAX_PAYLOAD`]).
    pub fn max_payload(mut self, bytes: usize) -> Self {
        self.max_payload = Some(bytes);
        self
    }

    /// Announce no header support (a server before 2.2).
    pub fn without_headers(mut self) -> Self {
        self.no_headers = true;
        self
    }

    /// Enable the JetStream emulation.
    pub fn jetstream(mut self, enabled: bool) -> Self {
        self.jetstream = enabled;
        self
    }

    /// Refuse publishes to subjects matching `pattern`.
    pub fn deny_publish(mut self, pattern: &str) -> Self {
        self.deny_publish.push(pattern.to_string());
        self
    }

    /// Bind `127.0.0.1:0` and start serving.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails; TLS configuration errors.
    pub fn start(self) -> Result<MockNatsServer, NetError> {
        if let Some(e) = self.tls_error {
            return Err(e);
        }
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(Shared {
            auth: self.auth,
            tls: self.tls,
            tls_first: self.tls_first,
            tls_optional: self.tls_optional,
            max_payload: self.max_payload.unwrap_or(DEFAULT_MAX_PAYLOAD),
            headers: !self.no_headers,
            jetstream: self.jetstream,
            deny_publish: self.deny_publish,
            conns: Mutex::new(HashMap::new()),
            queue_turn: AtomicU64::new(0),
            next_id: AtomicU64::new(1),
            connections: AtomicUsize::new(0),
            kill_epoch: AtomicU64::new(0),
            drop_pub_acks: AtomicUsize::new(0),
            ignore_pings: AtomicBool::new(false),
            published: Mutex::new(Vec::new()),
            connects: Mutex::new(Vec::new()),
            failures: Mutex::new(Vec::new()),
            tls_groups: Mutex::new(Vec::new()),
            js: Mutex::new(JsState::default()),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-nats", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    shared.connections.fetch_add(1, Ordering::SeqCst);
                    session::serve(tcp, &shared, &conn_flag);
                });
            })?
        };
        Ok(MockNatsServer {
            addr,
            shared,
            _thread: thread,
        })
    }
}

/// A subscription of a connection.
struct SubEntry {
    subject: String,
    queue: Option<String>,
    remaining: Option<u64>,
}

/// A connection, as the router sees it.
struct ConnEntry {
    outbox: Sender<Vec<u8>>,
    headers: bool,
    echo: bool,
    subs: BTreeMap<u64, SubEntry>,
}

struct Shared {
    auth: AuthMode,
    tls: Option<Arc<rustls::ServerConfig>>,
    tls_first: bool,
    tls_optional: bool,
    max_payload: usize,
    headers: bool,
    jetstream: bool,
    deny_publish: Vec<String>,
    conns: Mutex<HashMap<u64, ConnEntry>>,
    queue_turn: AtomicU64,
    next_id: AtomicU64,
    connections: AtomicUsize,
    kill_epoch: AtomicU64,
    drop_pub_acks: AtomicUsize,
    ignore_pings: AtomicBool,
    published: Mutex<Vec<(String, Vec<u8>)>>,
    connects: Mutex<Vec<serde_json::Value>>,
    failures: Mutex<Vec<String>>,
    tls_groups: Mutex<Vec<String>>,
    js: Mutex<JsState>,
}

fn encode_msg(
    subject: &str,
    sid: u64,
    reply: Option<&str>,
    headers: Option<&[u8]>,
    payload: &[u8],
    with_headers: bool,
) -> Vec<u8> {
    let reply = reply.map(|r| format!(" {r}")).unwrap_or_default();
    let mut out = Vec::with_capacity(payload.len() + subject.len() + 48);
    match headers.filter(|_| with_headers) {
        Some(block) => {
            out.extend_from_slice(
                format!(
                    "HMSG {subject} {sid}{reply} {} {}\r\n",
                    block.len(),
                    block.len() + payload.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(block);
        }
        None => out.extend_from_slice(
            format!("MSG {subject} {sid}{reply} {}\r\n", payload.len()).as_bytes(),
        ),
    }
    out.extend_from_slice(payload);
    out.extend_from_slice(b"\r\n");
    out
}

impl Shared {
    /// Deliver a message to every matching subscription (one member per
    /// queue group); `from` is the publishing connection (for `echo`).
    /// Returns how many subscriptions received it.
    fn route(
        &self,
        from: Option<u64>,
        subject: &str,
        reply: Option<&str>,
        headers: Option<&[u8]>,
        payload: &[u8],
    ) -> usize {
        self.route_inner(from, subject, subject, reply, headers, payload)
    }

    /// Route by `subject` from the server, showing `shown_as` (when given)
    /// as the message subject.
    fn route_shown_as(
        &self,
        subject: &str,
        shown_as: Option<&str>,
        reply: Option<&str>,
        headers: Option<&[u8]>,
        payload: &[u8],
    ) -> usize {
        self.route_inner(
            None,
            subject,
            shown_as.unwrap_or(subject),
            reply,
            headers,
            payload,
        )
    }

    fn route_inner(
        &self,
        from: Option<u64>,
        subject: &str,
        shown_as: &str,
        reply: Option<&str>,
        headers: Option<&[u8]>,
        payload: &[u8],
    ) -> usize {
        let mut conns = lock(&self.conns);
        let mut plain: Vec<(u64, u64)> = Vec::new();
        let mut groups: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
        for (id, conn) in conns.iter() {
            if !conn.echo && Some(*id) == from {
                continue;
            }
            for (sid, sub) in &conn.subs {
                if subject_matches(&sub.subject, subject) {
                    match &sub.queue {
                        Some(q) => groups.entry(q.clone()).or_default().push((*id, *sid)),
                        None => plain.push((*id, *sid)),
                    }
                }
            }
        }
        for members in groups.values_mut() {
            members.sort_unstable();
            let turn = self.queue_turn.fetch_add(1, Ordering::SeqCst);
            let index = usize::try_from(turn).unwrap_or(0) % members.len();
            plain.push(members[index]);
        }
        let mut delivered = 0;
        for (id, sid) in plain {
            let Some(conn) = conns.get_mut(&id) else {
                continue;
            };
            let frame = encode_msg(shown_as, sid, reply, headers, payload, conn.headers);
            if conn.outbox.send(frame).is_ok() {
                delivered += 1;
            }
            let finished = conn
                .subs
                .get_mut(&sid)
                .is_some_and(|sub| match &mut sub.remaining {
                    Some(n) => {
                        *n = n.saturating_sub(1);
                        *n == 0
                    }
                    None => false,
                });
            if finished {
                conn.subs.remove(&sid);
            }
        }
        delivered
    }

    /// Send a status-only message (`NATS/1.0 <code> <description>`).
    fn status(&self, subject: &str, code: u16, description: &str) {
        let block = if description.is_empty() {
            format!("NATS/1.0 {code}\r\n\r\n")
        } else {
            format!("NATS/1.0 {code} {description}\r\n\r\n")
        };
        self.route(None, subject, None, Some(block.as_bytes()), b"");
    }
}

/// A running NATS mock server; stops when dropped.
pub struct MockNatsServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    _thread: ServerThread,
}

impl fmt::Debug for MockNatsServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockNatsServer")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl MockNatsServer {
    /// Start a server without authentication, TLS or JetStream.
    ///
    /// # Errors
    ///
    /// As [`MockNatsServerBuilder::start`].
    pub fn start() -> Result<Self, NetError> {
        Self::builder().start()
    }

    /// Configure a server.
    pub fn builder() -> MockNatsServerBuilder {
        MockNatsServerBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The listening port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// `nats://127.0.0.1:<port>` (`tls://` when TLS is required).
    pub fn url(&self) -> String {
        let scheme = if self.shared.tls.is_some() && !self.shared.tls_optional {
            "tls"
        } else {
            "nats"
        };
        format!("{scheme}://127.0.0.1:{}", self.addr.port())
    }

    /// Connections accepted so far.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// Client publishes received (subject and payload), in order, without
    /// JetStream API calls and acknowledgements.
    pub fn published(&self) -> Vec<(String, Vec<u8>)> {
        lock(&self.shared.published).clone()
    }

    /// The `CONNECT` documents received, with `auth_token`, `pass` and
    /// `sig` replaced by `"[redacted]"`.
    pub fn connects(&self) -> Vec<serde_json::Value> {
        lock(&self.shared.connects).clone()
    }

    /// Problems the server noticed (failed handshakes, refused
    /// credentials, protocol errors).
    pub fn failures(&self) -> Vec<String> {
        lock(&self.shared.failures).clone()
    }

    /// The key-exchange groups of TLS connections, in order.
    pub fn tls_key_exchange_groups(&self) -> Vec<String> {
        lock(&self.shared.tls_groups).clone()
    }

    /// Subscriptions currently registered over all connections.
    pub fn subscription_count(&self) -> usize {
        lock(&self.shared.conns)
            .values()
            .map(|c| c.subs.len())
            .sum()
    }

    /// Subscriptions whose subject is exactly `subject`.
    pub fn subscribers_of(&self, subject: &str) -> usize {
        lock(&self.shared.conns)
            .values()
            .flat_map(|c| c.subs.values())
            .filter(|s| s.subject == subject)
            .count()
    }

    /// Wait until at least `count` subscriptions on `subject` exist.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] after `timeout`.
    pub fn wait_for_subscribers(
        &self,
        subject: &str,
        count: usize,
        timeout: Duration,
    ) -> Result<(), NetError> {
        wait_until("mock NATS subscribers", timeout, || {
            (self.subscribers_of(subject) >= count).then_some(())
        })
    }

    /// Wait until at least `count` publishes were received.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] after `timeout`.
    pub fn wait_for_published(&self, count: usize, timeout: Duration) -> Result<(), NetError> {
        wait_until("mock NATS publishes", timeout, || {
            (lock(&self.shared.published).len() >= count).then_some(())
        })
    }

    /// Publish from the server side to `subject`; returns how many
    /// subscriptions received it.
    pub fn publish(&self, subject: &str, payload: &[u8]) -> usize {
        self.shared.route(None, subject, None, None, payload)
    }

    /// Close every open connection (with a TCP reset).
    pub fn kill_connections(&self) {
        self.shared.kill_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Store the next `count` JetStream publishes but send no
    /// acknowledgement for them.
    pub fn drop_pub_acks(&self, count: usize) {
        self.shared.drop_pub_acks.store(count, Ordering::SeqCst);
    }

    /// Stop (or resume) answering `PING` with `PONG`.
    pub fn ignore_pings(&self, ignore: bool) {
        self.shared.ignore_pings.store(ignore, Ordering::SeqCst);
    }

    /// Messages stored in a JetStream stream, `None` if it does not exist.
    pub fn stream_message_count(&self, stream: &str) -> Option<usize> {
        lock(&self.shared.js).message_count(stream)
    }

    /// Acknowledgements (`+ACK`) a consumer has received.
    pub fn consumer_acks(&self, stream: &str, consumer: &str) -> Option<u64> {
        lock(&self.shared.js).acks(stream, consumer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_match_patterns() {
        assert!(subject_matches("a.b", "a.b"));
        assert!(subject_matches("a.*", "a.b"));
        assert!(!subject_matches("a.*", "a.b.c"));
        assert!(subject_matches("a.>", "a.b.c"));
        assert!(!subject_matches("a.>", "a"));
        assert!(subject_matches(">", "a"));
        assert!(!subject_matches("a.b", "a.c"));
        assert!(!subject_matches("a.b.c", "a.b"));
    }
}
