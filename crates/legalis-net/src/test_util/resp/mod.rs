//! A RESP2 / RESP3 (Redis serialization protocol) mock server with real
//! state, so code that uses a Redis client can be tested without a Redis
//! server.
//!
//! Supported: `PING`, `ECHO`, `AUTH` (password of the `default` user, or
//! an ACL user and password), `HELLO` (protocol 2 or 3, with `AUTH` and
//! `SETNAME`), `SELECT` (16 databases by default), `GET`, `SET` with `EX` /
//! `PX` / `NX` / `XX` / `KEEPTTL` / `GET`, `SETEX`, `PSETEX`, `MGET`,
//! `MSET`, `STRLEN`, `TYPE`, `DEL`, `EXISTS`, `EXPIRE`, `PEXPIRE`,
//! `PERSIST`, `TTL`, `PTTL`, `INCR`, `INCRBY`, `DECR`, `DECRBY`, `HSET`,
//! `HMSET`, `HGET`, `HMGET`, `HDEL`, `HGETALL`, `HLEN`, `HEXISTS`,
//! `HINCRBY`, `KEYS`, `SCAN` (with `MATCH`, `COUNT`, `TYPE`), `PUBLISH`,
//! `SUBSCRIBE`, `PSUBSCRIBE`, `UNSUBSCRIBE`, `PUNSUBSCRIBE` (messages are
//! delivered to subscribers on other connections, as push frames in
//! RESP3), `DBSIZE`, `FLUSHDB`, `FLUSHALL`, `CLIENT SETINFO` / `SETNAME` /
//! `ID`, `QUIT`; inline commands and pipelining; implicit TLS. Unknown
//! commands get Redis's `-ERR unknown command` reply and the connection
//! stays open; a malformed frame gets `-ERR Protocol error` and the
//! connection is closed. Expiry follows a clock the test moves with
//! [`MockRedisServer::advance`]. Faults can be injected: a lost reply
//! ([`MockRedisServer::drop_reply_to`]), a slow reply
//! ([`MockRedisServer::stall_reply_to`]), and every connection reset at
//! once ([`MockRedisServer::kill_connections`]).
//!
//! When ACL users are configured and no `default` password is set, the
//! `default` user is disabled: every connection must authenticate.
//!
//! Like the memcached mock it reads counted, binary-safe bulk strings, so
//! it is built on the shared socket plumbing rather than on
//! [`super::MockLineServer`].

mod glob;
mod reply;
mod session;
mod store;

use std::collections::{BTreeSet, HashMap};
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
use store::Keyspace;

/// A connection is closed after this long without traffic.
const IDLE_LIMIT: Duration = Duration::from_secs(60);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What an injected fault does to the matching command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FaultAction {
    /// Execute the command, then reset the connection without replying.
    DropReply,
    /// Wait this long before executing and replying.
    Stall(Duration),
}

#[derive(Debug, Clone)]
struct Fault {
    command: String,
    action: FaultAction,
    remaining: usize,
}

/// A subscribed connection, for `PUBLISH` fan-out.
struct Subscription {
    sender: Sender<Vec<u8>>,
    protocol: u8,
    channels: BTreeSet<Vec<u8>>,
    patterns: BTreeSet<Vec<u8>>,
}

/// Builder for [`MockRedisServer`].
#[derive(Clone)]
pub struct MockRedisServerBuilder {
    password: Option<Zeroizing<String>>,
    users: HashMap<String, Zeroizing<String>>,
    databases: usize,
    tls: Option<TestPki>,
    resp2_only: bool,
}

impl fmt::Debug for MockRedisServerBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockRedisServerBuilder")
            .field("password", &self.password.is_some())
            .field("users", &self.users.keys().collect::<Vec<_>>())
            .field("databases", &self.databases)
            .field("tls", &self.tls.is_some())
            .field("resp2_only", &self.resp2_only)
            .finish()
    }
}

impl Default for MockRedisServerBuilder {
    fn default() -> Self {
        Self {
            password: None,
            users: HashMap::new(),
            databases: 16,
            tls: None,
            resp2_only: false,
        }
    }
}

impl MockRedisServerBuilder {
    /// Require `AUTH` with this password for the `default` user (like
    /// `requirepass`).
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(Zeroizing::new(password.into()));
        self
    }

    /// Add an ACL user (`AUTH user password`, `HELLO 3 AUTH user
    /// password`). Disables the password-less `default` user.
    pub fn user(mut self, name: impl Into<String>, password: impl Into<String>) -> Self {
        self.users
            .insert(name.into(), Zeroizing::new(password.into()));
        self
    }

    /// Number of databases for `SELECT` (default 16).
    pub fn databases(mut self, count: usize) -> Self {
        self.databases = count.max(1);
        self
    }

    /// Accept only TLS connections, with the server certificate of `pki`.
    pub fn tls(mut self, pki: &TestPki) -> Self {
        self.tls = Some(pki.clone());
        self
    }

    /// Answer `HELLO` like a server older than Redis 6 (unknown command).
    pub fn resp2_only(mut self) -> Self {
        self.resp2_only = true;
        self
    }

    /// Start the server on `127.0.0.1`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created; the
    /// errors of [`TestPki::server_config`].
    pub fn start(self) -> Result<MockRedisServer, NetError> {
        let tls = match &self.tls {
            Some(pki) => Some(pki.server_config(&[])?),
            None => None,
        };
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(Shared {
            keyspace: Mutex::new(Keyspace::new(self.databases)),
            commands: Mutex::new(Vec::new()),
            connections: AtomicUsize::new(0),
            password: self.password,
            users: self.users,
            tls,
            resp2_only: self.resp2_only,
            subscribers: Mutex::new(HashMap::new()),
            client_names: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            kill_epoch: AtomicU64::new(0),
            faults: Mutex::new(Vec::new()),
            failures: Mutex::new(Vec::new()),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-redis", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    shared.connections.fetch_add(1, Ordering::SeqCst);
                    session::serve(tcp, &shared, &conn_flag);
                });
            })?
        };
        Ok(MockRedisServer {
            addr,
            shared,
            _thread: thread,
        })
    }
}

struct Shared {
    keyspace: Mutex<Keyspace>,
    commands: Mutex<Vec<Vec<String>>>,
    connections: AtomicUsize,
    password: Option<Zeroizing<String>>,
    users: HashMap<String, Zeroizing<String>>,
    tls: Option<Arc<rustls::ServerConfig>>,
    resp2_only: bool,
    subscribers: Mutex<HashMap<u64, Subscription>>,
    client_names: Mutex<HashMap<u64, String>>,
    next_id: AtomicU64,
    kill_epoch: AtomicU64,
    faults: Mutex<Vec<Fault>>,
    failures: Mutex<Vec<String>>,
}

/// A running RESP2 / RESP3 mock server; stops when dropped.
///
/// ```
/// use std::io::{Read, Write};
/// use std::time::Duration;
/// use legalis_net::test_util::resp::MockRedisServer;
///
/// let server = MockRedisServer::start()?;
/// let mut tcp = std::net::TcpStream::connect(server.addr())?;
/// tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
/// tcp.write_all(b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n*2\r\n$3\r\nGET\r\n$1\r\nk\r\n")?;
/// let mut reply = [0_u8; 12];
/// tcp.read_exact(&mut reply)?;
/// assert_eq!(&reply, b"+OK\r\n$1\r\nv\r\n");
/// assert!(server.url().starts_with("redis://127.0.0.1:"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct MockRedisServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    _thread: ServerThread,
}

impl fmt::Debug for MockRedisServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockRedisServer")
            .field("addr", &self.addr)
            .field("password", &self.shared.password.is_some())
            .field("tls", &self.shared.tls.is_some())
            .finish_non_exhaustive()
    }
}

impl MockRedisServer {
    /// A server without a password.
    ///
    /// # Errors
    ///
    /// See [`MockRedisServerBuilder::start`].
    pub fn start() -> Result<Self, NetError> {
        Self::builder().start()
    }

    /// Configure a server.
    pub fn builder() -> MockRedisServerBuilder {
        MockRedisServerBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The listening port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// `redis://127.0.0.1:<port>/` (`rediss://` with TLS; database 0, no
    /// password; append a database number to select another).
    pub fn url(&self) -> String {
        let scheme = if self.shared.tls.is_some() {
            "rediss"
        } else {
            "redis"
        };
        format!("{scheme}://{}/", self.addr)
    }

    /// `redis://:<password>@127.0.0.1:<port>/`.
    pub fn url_with_password(&self, password: &str) -> String {
        format!("redis://:{password}@{}/", self.addr)
    }

    /// Move the server's clock forward (keys expire accordingly).
    pub fn advance(&self, by: Duration) {
        lock(&self.shared.keyspace).advance(by);
    }

    /// Every command received, as lossily decoded arguments (`AUTH`
    /// arguments and the user and password of `HELLO ... AUTH` are
    /// replaced by `"REDACTED"`).
    pub fn commands(&self) -> Vec<Vec<String>> {
        lock(&self.shared.commands).clone()
    }

    /// How many commands named `name` (case-insensitive) were received.
    pub fn command_count(&self, name: &str) -> usize {
        lock(&self.shared.commands)
            .iter()
            .filter(|c| c.first().is_some_and(|n| n.eq_ignore_ascii_case(name)))
            .count()
    }

    /// Every `PUBLISH`, as (channel, message), in order.
    pub fn published(&self) -> Vec<(String, Vec<u8>)> {
        lock(&self.shared.keyspace).published.clone()
    }

    /// How many messages were published to `channel`.
    pub fn publish_count(&self, channel: &str) -> usize {
        lock(&self.shared.keyspace)
            .published
            .iter()
            .filter(|(c, _)| c == channel)
            .count()
    }

    /// Publish counts per channel.
    pub fn publish_counts(&self) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        for (channel, _) in &lock(&self.shared.keyspace).published {
            *counts.entry(channel.clone()).or_insert(0) += 1;
        }
        counts
    }

    /// Publish `message` to `channel` from the server side (as another
    /// client would); the number of deliveries.
    pub fn publish(&self, channel: &str, message: &[u8]) -> usize {
        usize::try_from(self.shared.publish(channel.as_bytes(), message)).unwrap_or(0)
    }

    /// Connections currently subscribed to at least one channel or
    /// pattern.
    pub fn subscriber_count(&self) -> usize {
        lock(&self.shared.subscribers).len()
    }

    /// Connections accepted so far.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// Names set with `CLIENT SETNAME` or `HELLO ... SETNAME` by the open
    /// connections.
    pub fn client_names(&self) -> Vec<String> {
        lock(&self.shared.client_names).values().cloned().collect()
    }

    /// Server-side failures (TLS handshakes that did not complete).
    pub fn failures(&self) -> Vec<String> {
        lock(&self.shared.failures).clone()
    }

    /// The next `times` commands named `command` are executed, then the
    /// connection is reset without a reply (a reply lost in transit).
    pub fn drop_reply_to(&self, command: &str, times: usize) {
        self.add_fault(command, FaultAction::DropReply, times);
    }

    /// The next `times` commands named `command` are answered only after
    /// `delay`.
    pub fn stall_reply_to(&self, command: &str, delay: Duration, times: usize) {
        self.add_fault(command, FaultAction::Stall(delay), times);
    }

    fn add_fault(&self, command: &str, action: FaultAction, times: usize) {
        if times == 0 {
            return;
        }
        lock(&self.shared.faults).push(Fault {
            command: command.to_ascii_uppercase(),
            action,
            remaining: times,
        });
    }

    /// Reset every open connection (TCP RST) the next time its thread
    /// looks, within a few milliseconds.
    pub fn kill_connections(&self) {
        self.shared.kill_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Wait until at least `count` commands have been received.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for_commands(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<Vec<Vec<String>>, NetError> {
        wait_until("mock Redis commands", timeout, || {
            let c = lock(&self.shared.commands);
            (c.len() >= count).then(|| c.clone())
        })
    }

    /// Wait until at least `count` connections are subscribed.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for_subscribers(&self, count: usize, timeout: Duration) -> Result<(), NetError> {
        wait_until("mock Redis subscribers", timeout, || {
            (lock(&self.shared.subscribers).len() >= count).then_some(())
        })
    }
}
