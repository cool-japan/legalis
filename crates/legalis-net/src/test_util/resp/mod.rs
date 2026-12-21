//! A RESP2 (Redis serialization protocol) mock server with real state, so
//! code that uses a Redis client can be tested without a Redis server.
//!
//! Supported: `PING`, `ECHO`, `AUTH` (password, or `default` user and
//! password), `SELECT` (16 databases by default), `GET`, `SET` with `EX` /
//! `PX` / `NX` / `XX` / `KEEPTTL` / `GET`, `SETEX`, `PSETEX`, `DEL`,
//! `EXISTS`, `EXPIRE`, `PEXPIRE`, `PERSIST`, `TTL`, `PTTL`, `INCR`,
//! `INCRBY`, `DECR`, `DECRBY`, `HSET`, `HMSET`, `HGET`, `HDEL`, `HGETALL`,
//! `PUBLISH` (recorded and counted; there are no subscribers), `DBSIZE`,
//! `FLUSHDB`, `FLUSHALL`, `CLIENT SETINFO`, `QUIT`; inline commands and
//! pipelining. Unknown commands get Redis's `-ERR unknown command` reply
//! and the connection stays open; a malformed frame gets
//! `-ERR Protocol error` and the connection is closed. Expiry follows a
//! clock the test moves with [`MockRedisServer::advance`].
//!
//! Like the memcached mock it reads counted, binary-safe bulk strings, so
//! it is built on the shared socket plumbing rather than on
//! [`super::MockLineServer`].

mod store;

use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::io::{Conn, ServerThread, accept_loop, bind_local, wait_until};
use crate::error::NetError;
use store::{Keyspace, Reply};

/// Longest inline command or frame header line accepted.
const MAX_LINE: usize = 64 * 1024;
/// Largest bulk string accepted (Redis's default `proto-max-bulk-len` is
/// 512 MiB; the mock keeps it smaller).
const MAX_BULK: usize = 64 * 1024 * 1024;
/// Most arguments in one command.
const MAX_ARGS: usize = 1024 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Builder for [`MockRedisServer`].
#[derive(Debug, Clone)]
pub struct MockRedisServerBuilder {
    password: Option<String>,
    databases: usize,
}

impl Default for MockRedisServerBuilder {
    fn default() -> Self {
        Self {
            password: None,
            databases: 16,
        }
    }
}

impl MockRedisServerBuilder {
    /// Require `AUTH` with this password (like `requirepass`).
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    /// Number of databases for `SELECT` (default 16).
    pub fn databases(mut self, count: usize) -> Self {
        self.databases = count.max(1);
        self
    }

    /// Start the server on `127.0.0.1`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created.
    pub fn start(self) -> Result<MockRedisServer, NetError> {
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(Shared {
            keyspace: Mutex::new(Keyspace::new(self.databases)),
            commands: Mutex::new(Vec::new()),
            connections: AtomicUsize::new(0),
            password: self.password,
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-redis", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    shared.connections.fetch_add(1, Ordering::SeqCst);
                    serve(tcp, &shared, &conn_flag);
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
    password: Option<String>,
}

/// A running RESP2 mock server; stops when dropped.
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

    /// `redis://127.0.0.1:<port>/` (database 0, no password; append a
    /// database number to select another).
    pub fn url(&self) -> String {
        format!("redis://{}/", self.addr)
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
    /// arguments are replaced by `"<redacted>"`).
    pub fn commands(&self) -> Vec<Vec<String>> {
        lock(&self.shared.commands).clone()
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

    /// Connections accepted so far.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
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
}

/// Why a request could not be read.
enum ReadError {
    /// The client broke the protocol; answer and close.
    Protocol(String),
    /// The connection failed; just close.
    Io,
}

fn parse_len(line: &[u8]) -> Option<i64> {
    std::str::from_utf8(line).ok()?.parse().ok()
}

/// Read one command: a RESP array of bulk strings, or an inline command.
/// `Ok(None)` at end of stream.
fn read_command(conn: &mut Conn, shutdown: &AtomicBool) -> Result<Option<Vec<Vec<u8>>>, ReadError> {
    loop {
        let line = match conn.read_line(shutdown, MAX_LINE) {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                return Err(ReadError::Protocol("too big inline request".into()));
            }
            Err(_) => return Err(ReadError::Io),
        };
        let Some(count) = line.strip_prefix(b"*") else {
            let args: Vec<Vec<u8>> = line
                .split(|b| b.is_ascii_whitespace())
                .filter(|a| !a.is_empty())
                .map(<[u8]>::to_vec)
                .collect();
            if args.is_empty() {
                continue;
            }
            return Ok(Some(args));
        };
        let count = parse_len(count)
            .filter(|n| *n <= i64::try_from(MAX_ARGS).unwrap_or(i64::MAX))
            .ok_or_else(|| ReadError::Protocol("invalid multibulk length".into()))?;
        if count <= 0 {
            continue;
        }
        let mut args = Vec::with_capacity(usize::try_from(count).unwrap_or(0).min(64));
        for _ in 0..count {
            let header = match conn.read_line(shutdown, MAX_LINE) {
                Ok(Some(line)) => line,
                _ => return Err(ReadError::Io),
            };
            let Some(len) = header.strip_prefix(b"$") else {
                let got = header.first().map_or(' ', |b| char::from(*b));
                return Err(ReadError::Protocol(format!("expected '$', got '{got}'")));
            };
            let len = parse_len(len)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n <= MAX_BULK)
                .ok_or_else(|| ReadError::Protocol("invalid bulk length".into()))?;
            let mut data = conn
                .read_exact_patient(len + 2, shutdown)
                .map_err(|_| ReadError::Io)?;
            if !data.ends_with(b"\r\n") {
                return Err(ReadError::Protocol(
                    "bulk string not terminated by CRLF".into(),
                ));
            }
            data.truncate(len);
            args.push(data);
        }
        return Ok(Some(args));
    }
}

struct Session<'a> {
    shared: &'a Shared,
    db: usize,
    authenticated: bool,
}

enum Next {
    Continue,
    Close,
}

impl Session<'_> {
    fn record(&self, args: &[Vec<u8>]) {
        let is_auth = args
            .first()
            .is_some_and(|a| a.eq_ignore_ascii_case(b"AUTH"));
        let shown: Vec<String> = args
            .iter()
            .enumerate()
            .map(|(i, a)| {
                if is_auth && i > 0 {
                    crate::redact::REDACTED.to_string()
                } else {
                    String::from_utf8_lossy(a).into_owned()
                }
            })
            .collect();
        lock(&self.shared.commands).push(shown);
    }

    fn handle(&mut self, args: &[Vec<u8>]) -> (Reply, Next) {
        self.record(args);
        let command = args
            .first()
            .map(|a| String::from_utf8_lossy(a).to_ascii_uppercase())
            .unwrap_or_default();
        let rest = args.get(1..).unwrap_or_default();
        match command.as_str() {
            "QUIT" => return (Reply::ok(), Next::Close),
            "AUTH" => return (self.auth(rest), Next::Continue),
            "HELLO" => {
                return (
                    Reply::error("NOPROTO this mock speaks RESP2 only"),
                    Next::Continue,
                );
            }
            _ => {}
        }
        if !self.authenticated {
            return (
                Reply::error("NOAUTH Authentication required."),
                Next::Continue,
            );
        }
        let reply = match command.as_str() {
            "SELECT" => match rest {
                [index] => {
                    let databases = lock(&self.shared.keyspace).databases();
                    match parse_len(index).and_then(|n| usize::try_from(n).ok()) {
                        Some(n) if n < databases => {
                            self.db = n;
                            Reply::ok()
                        }
                        Some(_) => Reply::error("ERR DB index is out of range"),
                        None => Reply::error("ERR value is not an integer or out of range"),
                    }
                }
                _ => Reply::wrong_arity("select"),
            },
            "CLIENT" => match rest.first().map(|s| s.to_ascii_uppercase()) {
                Some(sub) if sub == b"SETINFO" && rest.len() == 3 => Reply::ok(),
                Some(sub) => Reply::error(format!(
                    "ERR unknown subcommand '{}'. Try CLIENT HELP.",
                    String::from_utf8_lossy(&sub).to_ascii_lowercase()
                )),
                None => Reply::wrong_arity("client"),
            },
            _ => lock(&self.shared.keyspace).execute(self.db, args),
        };
        (reply, Next::Continue)
    }

    fn auth(&mut self, rest: &[Vec<u8>]) -> Reply {
        let (user, password) = match rest {
            [password] => (None, password),
            [user, password] => (Some(user), password),
            _ => return Reply::wrong_arity("auth"),
        };
        let Some(expected) = &self.shared.password else {
            return Reply::error(
                "ERR AUTH <password> called without any password configured for the default \
                 user. Are you sure your configuration is correct?",
            );
        };
        let user_ok = user.is_none_or(|u| u.as_slice() == b"default");
        if user_ok && password.as_slice() == expected.as_bytes() {
            self.authenticated = true;
            Reply::ok()
        } else {
            Reply::error("WRONGPASS invalid username-password pair or user is disabled.")
        }
    }
}

fn serve(tcp: TcpStream, shared: &Shared, shutdown: &AtomicBool) {
    let Ok(mut conn) = Conn::new(tcp) else {
        return;
    };
    let mut session = Session {
        shared,
        db: 0,
        authenticated: shared.password.is_none(),
    };
    loop {
        let args = match read_command(&mut conn, shutdown) {
            Ok(Some(args)) => args,
            Ok(None) | Err(ReadError::Io) => break,
            Err(ReadError::Protocol(reason)) => {
                let mut out = Vec::new();
                Reply::error(format!("ERR Protocol error: {reason}")).encode(&mut out);
                let _ = conn.write_all(&out).and_then(|()| conn.flush());
                break;
            }
        };
        let (reply, next) = session.handle(&args);
        let mut out = Vec::new();
        reply.encode(&mut out);
        if conn.write_all(&out).and_then(|()| conn.flush()).is_err() {
            break;
        }
        if matches!(next, Next::Close) {
            break;
        }
    }
    conn.finish();
}
