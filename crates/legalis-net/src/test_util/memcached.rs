//! A stateful mock memcached server (text protocol) for the tests of
//! memcached clients.
//!
//! It keeps real state: items with flags, CAS tokens and expiry (against a
//! clock the test can move with [`MockMemcachedServer::advance`]), and
//! implements the storage, retrieval, `delete`, `incr` / `decr`, `touch`,
//! `flush_all`, `version` and `quit` commands, ASCII authentication and
//! TLS. Faults can stall a command (for timeout tests) or replace the
//! reply to a command (for server-error and malformed-reply tests). It is
//! built on the same socket plumbing as the other mocks; the counted,
//! binary-safe data blocks are why it is not a [`super::MockLineServer`]
//! script.

use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::io::{
    Conn, IDLE_TIMEOUT, ServerThread, accept_loop, bind_local, sleep_unless_shutdown, wait_until,
};
use super::pki::TestPki;
use crate::error::NetError;
use crate::tls::TlsOptions;

const MAX_LINE: usize = 64 * 1024;
const MAX_VALUE: usize = 64 * 1024 * 1024;
const RELATIVE_LIMIT: i64 = 30 * 24 * 60 * 60;
/// The version the mock reports.
pub const MOCK_VERSION: &str = "1.6.29-legalis-mock";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Fault {
    StallOn(String),
    ReplyTo(String, String),
}

/// A failure the mock injects.
///
/// ```
/// use legalis_net::test_util::memcached::{MemcachedFault, MockMemcachedServer};
///
/// let server = MockMemcachedServer::builder()
///     .fault(MemcachedFault::reply_to("set", "SERVER_ERROR out of memory storing object"))
///     .fault(MemcachedFault::stall_on("get slow-key"))
///     .start()?;
/// # drop(server);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemcachedFault(Fault);

impl MemcachedFault {
    /// Never answer a command line starting with `prefix` (the connection
    /// is held open until the idle timeout or shutdown).
    pub fn stall_on(prefix: impl Into<String>) -> Self {
        Self(Fault::StallOn(prefix.into()))
    }

    /// Answer every `command` (the first word, e.g. `"set"`) with `line`
    /// verbatim instead of executing it (a storage command's data block is
    /// still consumed).
    pub fn reply_to(command: impl Into<String>, line: impl Into<String>) -> Self {
        Self(Fault::ReplyTo(command.into(), line.into()))
    }
}

#[derive(Debug, Clone)]
struct Entry {
    value: Vec<u8>,
    flags: u32,
    cas: u64,
    expires: Option<SystemTime>,
}

#[derive(Debug, Default)]
struct Shared {
    items: Mutex<HashMap<String, Entry>>,
    commands: Mutex<Vec<String>>,
    connections: AtomicUsize,
    offset: Mutex<Duration>,
    cas: AtomicU64,
}

impl Shared {
    fn now(&self) -> SystemTime {
        SystemTime::now() + *lock(&self.offset)
    }

    fn next_cas(&self) -> u64 {
        self.cas.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Absolute expiry for a protocol `exptime`; `Err(())` means already
    /// expired.
    fn expiry(&self, exptime: i64) -> Result<Option<SystemTime>, ()> {
        match exptime {
            0 => Ok(None),
            e if e < 0 => Err(()),
            e if e <= RELATIVE_LIMIT => {
                Ok(Some(self.now() + Duration::from_secs(e.unsigned_abs())))
            }
            e => {
                let at = UNIX_EPOCH + Duration::from_secs(e.unsigned_abs());
                if at <= self.now() {
                    Err(())
                } else {
                    Ok(Some(at))
                }
            }
        }
    }

    fn live<'a>(&self, items: &'a mut HashMap<String, Entry>, key: &str) -> Option<&'a mut Entry> {
        let now = self.now();
        if items
            .get(key)
            .is_some_and(|e| e.expires.is_some_and(|at| at <= now))
        {
            items.remove(key);
        }
        items.get_mut(key)
    }
}

/// Builder for [`MockMemcachedServer`].
#[derive(Debug, Clone, Default)]
pub struct MockMemcachedServerBuilder {
    tls: bool,
    pki: Option<TestPki>,
    credentials: Option<(String, String)>,
    faults: Vec<Fault>,
}

impl MockMemcachedServerBuilder {
    /// Accept TLS only (a test PKI is generated unless [`Self::pki`] is
    /// given).
    pub fn tls(mut self) -> Self {
        self.tls = true;
        self
    }

    /// Use `pki` for TLS.
    pub fn pki(mut self, pki: TestPki) -> Self {
        self.pki = Some(pki);
        self
    }

    /// Require ASCII authentication (like `memcached -Y`) with these
    /// credentials.
    pub fn credentials(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.credentials = Some((username.into(), password.into()));
        self
    }

    /// Inject a failure.
    pub fn fault(mut self, fault: MemcachedFault) -> Self {
        self.faults.push(fault.0);
        self
    }

    /// Start the server on `127.0.0.1`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created; PKI
    /// errors when TLS is needed.
    pub fn start(mut self) -> Result<MockMemcachedServer, NetError> {
        if self.tls && self.pki.is_none() {
            self.pki = Some(TestPki::generate()?);
        }
        let tls_config = match (&self.pki, self.tls) {
            (Some(pki), true) => Some(pki.server_config(&[])?),
            _ => None,
        };
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(Shared::default());
        let shutdown = Arc::new(AtomicBool::new(false));
        let pki = if self.tls { self.pki.clone() } else { None };
        let script = Arc::new(self);
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn(
                "legalis-net-mock-memcached",
                Arc::clone(&shutdown),
                move || {
                    let conn_flag = Arc::clone(&flag);
                    accept_loop(&listener, &flag, move |tcp| {
                        shared.connections.fetch_add(1, Ordering::SeqCst);
                        serve(tcp, &script, tls_config.clone(), &shared, &conn_flag);
                    });
                },
            )?
        };
        Ok(MockMemcachedServer {
            addr,
            pki,
            shared,
            _thread: thread,
        })
    }
}

/// A running mock memcached server; stops when dropped.
///
/// ```
/// use std::io::{BufRead, BufReader, Write};
/// use std::time::Duration;
/// use legalis_net::test_util::memcached::MockMemcachedServer;
///
/// let server = MockMemcachedServer::start()?;
/// let mut tcp = std::net::TcpStream::connect(server.addr())?;
/// tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
/// tcp.write_all(b"set k 5 0 2\r\nhi\r\nget k\r\n")?;
/// let mut reader = BufReader::new(tcp);
/// let mut lines = Vec::new();
/// for _ in 0..4 {
///     let mut line = String::new();
///     reader.read_line(&mut line)?;
///     lines.push(line);
/// }
/// assert_eq!(lines, ["STORED\r\n", "VALUE k 5 2\r\n", "hi\r\n", "END\r\n"]);
/// assert_eq!(server.value("k"), Some(b"hi".to_vec()));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct MockMemcachedServer {
    addr: SocketAddr,
    pki: Option<TestPki>,
    shared: Arc<Shared>,
    _thread: ServerThread,
}

impl fmt::Debug for MockMemcachedServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockMemcachedServer")
            .field("addr", &self.addr)
            .field("tls", &self.pki.is_some())
            .finish_non_exhaustive()
    }
}

impl MockMemcachedServer {
    /// A plain server without authentication or faults.
    ///
    /// # Errors
    ///
    /// See [`MockMemcachedServerBuilder::start`].
    pub fn start() -> Result<Self, NetError> {
        Self::builder().start()
    }

    /// Configure a server.
    pub fn builder() -> MockMemcachedServerBuilder {
        MockMemcachedServerBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The listening port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Client trust settings for the server certificate (TLS only).
    pub fn tls_options(&self) -> Option<TlsOptions> {
        self.pki.as_ref().map(TestPki::tls_options)
    }

    /// Move the server's clock forward (items expire accordingly).
    pub fn advance(&self, by: Duration) {
        let mut offset = lock(&self.shared.offset);
        *offset = offset.saturating_add(by);
    }

    /// The value currently stored under `key`, if live.
    pub fn value(&self, key: &str) -> Option<Vec<u8>> {
        let mut items = lock(&self.shared.items);
        self.shared.live(&mut items, key).map(|e| e.value.clone())
    }

    /// Every command line received (data blocks and authentication data
    /// excluded), in order.
    pub fn commands(&self) -> Vec<String> {
        lock(&self.shared.commands).clone()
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
    ) -> Result<Vec<String>, NetError> {
        wait_until("mock memcached commands", timeout, || {
            let c = lock(&self.shared.commands);
            (c.len() >= count).then(|| c.clone())
        })
    }
}

enum Next {
    Continue,
    Close,
}

struct Session<'a> {
    conn: Conn,
    script: &'a MockMemcachedServerBuilder,
    shared: &'a Shared,
    authenticated: bool,
}

fn serve(
    tcp: TcpStream,
    script: &MockMemcachedServerBuilder,
    tls_config: Option<Arc<rustls::ServerConfig>>,
    shared: &Shared,
    shutdown: &AtomicBool,
) {
    let Ok(mut conn) = Conn::new(tcp) else {
        return;
    };
    if let Some(config) = tls_config {
        let Ok(tls) = conn.into_tls(config) else {
            return;
        };
        conn = tls;
        if conn.complete_handshake(shutdown).is_err() {
            conn.finish();
            return;
        }
    }
    let mut session = Session {
        conn,
        script,
        shared,
        authenticated: script.credentials.is_none(),
    };
    while let Ok(Some(raw)) = session.conn.read_line(shutdown, MAX_LINE) {
        let line = String::from_utf8_lossy(&raw).into_owned();
        lock(&shared.commands).push(line.clone());
        match session.handle(&line, shutdown) {
            Ok(Next::Continue) => {}
            Ok(Next::Close) | Err(_) => break,
        }
    }
    session.conn.finish();
}

impl Session<'_> {
    fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.conn.write_all(bytes)?;
        self.conn.flush()
    }

    fn line(&mut self, text: &str) -> std::io::Result<()> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.extend_from_slice(b"\r\n");
        self.send(&bytes)
    }

    /// Read a data block of `len` bytes and its CRLF; `None` when the CRLF
    /// is missing.
    fn data_block(
        &mut self,
        len: usize,
        shutdown: &AtomicBool,
    ) -> std::io::Result<Option<Vec<u8>>> {
        let mut data = self.conn.read_exact_patient(len + 2, shutdown)?;
        if !data.ends_with(b"\r\n") {
            return Ok(None);
        }
        data.truncate(len);
        Ok(Some(data))
    }

    fn handle(&mut self, line: &str, shutdown: &AtomicBool) -> std::io::Result<Next> {
        let words: Vec<&str> = line.split(' ').filter(|w| !w.is_empty()).collect();
        let verb = words.first().copied().unwrap_or_default();
        let storage = matches!(
            verb,
            "set" | "add" | "replace" | "append" | "prepend" | "cas"
        );

        for fault in &self.script.faults {
            match fault {
                Fault::StallOn(prefix) if line.starts_with(prefix.as_str()) => {
                    sleep_unless_shutdown(IDLE_TIMEOUT, shutdown);
                    return Ok(Next::Close);
                }
                Fault::ReplyTo(command, reply) if command == verb => {
                    let reply = reply.clone();
                    if storage && let Some(len) = words.get(4).and_then(|b| b.parse::<usize>().ok())
                    {
                        self.data_block(len.min(MAX_VALUE), shutdown)?;
                    }
                    self.line(&reply)?;
                    return Ok(Next::Continue);
                }
                _ => {}
            }
        }

        if !self.authenticated {
            return self.authenticate(&words, shutdown);
        }
        match verb {
            "get" | "gets" => self.retrieve(&words[1..], verb == "gets")?,
            _ if storage => return self.store(verb, &words, shutdown),
            "delete" => self.delete(&words)?,
            "incr" | "decr" => self.counter(verb, &words)?,
            "touch" => self.touch(&words)?,
            "flush_all" => self.flush_all(&words)?,
            "version" => self.line(&format!("VERSION {MOCK_VERSION}"))?,
            "quit" => return Ok(Next::Close),
            _ => self.line("ERROR")?,
        }
        Ok(Next::Continue)
    }

    fn authenticate(&mut self, words: &[&str], shutdown: &AtomicBool) -> std::io::Result<Next> {
        if words.first() != Some(&"set") {
            self.line("CLIENT_ERROR unauthenticated")?;
            return Ok(Next::Continue);
        }
        let Some(len) = words.get(4).and_then(|b| b.parse::<usize>().ok()) else {
            self.line("CLIENT_ERROR bad command line format")?;
            return Ok(Next::Close);
        };
        let Some(data) = self.data_block(len.min(4096), shutdown)? else {
            self.line("CLIENT_ERROR bad data chunk")?;
            return Ok(Next::Close);
        };
        let text = String::from_utf8_lossy(&data);
        let ok = match (&self.script.credentials, text.split_once(' ')) {
            (Some((user, password)), Some((u, p))) => user == u && password == p,
            _ => false,
        };
        if ok {
            self.authenticated = true;
            self.line("STORED")?;
        } else {
            self.line("CLIENT_ERROR authentication failure")?;
        }
        Ok(Next::Continue)
    }

    fn retrieve(&mut self, keys: &[&str], with_cas: bool) -> std::io::Result<()> {
        let mut out = Vec::new();
        {
            let mut items = lock(&self.shared.items);
            for key in keys {
                if let Some(entry) = self.shared.live(&mut items, key) {
                    let head = if with_cas {
                        format!(
                            "VALUE {key} {} {} {}\r\n",
                            entry.flags,
                            entry.value.len(),
                            entry.cas
                        )
                    } else {
                        format!("VALUE {key} {} {}\r\n", entry.flags, entry.value.len())
                    };
                    out.extend_from_slice(head.as_bytes());
                    out.extend_from_slice(&entry.value);
                    out.extend_from_slice(b"\r\n");
                }
            }
        }
        out.extend_from_slice(b"END\r\n");
        self.send(&out)
    }

    fn store(
        &mut self,
        verb: &str,
        words: &[&str],
        shutdown: &AtomicBool,
    ) -> std::io::Result<Next> {
        let is_cas = verb == "cas";
        let parsed = (|| {
            let key = (*words.get(1)?).to_string();
            let flags = words.get(2)?.parse::<u32>().ok()?;
            let exptime = words.get(3)?.parse::<i64>().ok()?;
            let len = words.get(4)?.parse::<usize>().ok()?;
            let cas = if is_cas {
                Some(words.get(5)?.parse::<u64>().ok()?)
            } else {
                None
            };
            let noreply = words.last() == Some(&"noreply");
            Some((key, flags, exptime, len, cas, noreply))
        })();
        let Some((key, flags, exptime, len, cas, noreply)) = parsed else {
            self.line("CLIENT_ERROR bad command line format")?;
            return Ok(Next::Close);
        };
        if len > MAX_VALUE {
            self.line("SERVER_ERROR object too large for cache")?;
            return Ok(Next::Close);
        }
        let Some(data) = self.data_block(len, shutdown)? else {
            self.line("CLIENT_ERROR bad data chunk")?;
            return Ok(Next::Close);
        };
        if key.len() > 250 {
            self.line("CLIENT_ERROR bad command line format")?;
            return Ok(Next::Continue);
        }
        let reply = {
            let shared = self.shared;
            let mut items = lock(&shared.items);
            let exists = shared.live(&mut items, &key).is_some();
            let expires = shared.expiry(exptime);
            let fresh = |value: Vec<u8>| Entry {
                value,
                flags,
                cas: shared.next_cas(),
                expires: expires.ok().flatten(),
            };
            match verb {
                "set" => {
                    items.insert(key.clone(), fresh(data));
                    "STORED"
                }
                "add" if exists => "NOT_STORED",
                "add" => {
                    items.insert(key.clone(), fresh(data));
                    "STORED"
                }
                "replace" if !exists => "NOT_STORED",
                "replace" => {
                    items.insert(key.clone(), fresh(data));
                    "STORED"
                }
                "append" | "prepend" => match shared.live(&mut items, &key) {
                    None => "NOT_STORED",
                    Some(entry) => {
                        if verb == "append" {
                            entry.value.extend_from_slice(&data);
                        } else {
                            let mut joined = data;
                            joined.extend_from_slice(&entry.value);
                            entry.value = joined;
                        }
                        entry.cas = shared.next_cas();
                        "STORED"
                    }
                },
                _ => match shared.live(&mut items, &key) {
                    None => "NOT_FOUND",
                    Some(entry) if Some(entry.cas) != cas => "EXISTS",
                    Some(_) => {
                        items.insert(key.clone(), fresh(data));
                        "STORED"
                    }
                },
            }
        };
        if expires_immediately(self.shared, exptime) {
            lock(&self.shared.items).remove(&key);
        }
        if !noreply {
            self.line(reply)?;
        }
        Ok(Next::Continue)
    }

    fn delete(&mut self, words: &[&str]) -> std::io::Result<()> {
        let Some(key) = words.get(1) else {
            return self.line("ERROR");
        };
        let removed = {
            let mut items = lock(&self.shared.items);
            self.shared.live(&mut items, key).is_some() && items.remove(*key).is_some()
        };
        self.line(if removed { "DELETED" } else { "NOT_FOUND" })
    }

    fn counter(&mut self, verb: &str, words: &[&str]) -> std::io::Result<()> {
        let (Some(key), Some(delta)) = (words.get(1), words.get(2)) else {
            return self.line("ERROR");
        };
        let Ok(delta) = delta.parse::<u64>() else {
            return self.line("CLIENT_ERROR invalid numeric delta argument");
        };
        let reply = {
            let shared = self.shared;
            let mut items = lock(&shared.items);
            match shared.live(&mut items, key) {
                None => "NOT_FOUND".to_string(),
                Some(entry) => match String::from_utf8_lossy(&entry.value).trim().parse::<u64>() {
                    Err(_) => {
                        "CLIENT_ERROR cannot increment or decrement non-numeric value".to_string()
                    }
                    Ok(current) => {
                        let next = if verb == "incr" {
                            current.wrapping_add(delta)
                        } else {
                            current.saturating_sub(delta)
                        };
                        entry.value = next.to_string().into_bytes();
                        entry.cas = shared.next_cas();
                        next.to_string()
                    }
                },
            }
        };
        self.line(&reply)
    }

    fn touch(&mut self, words: &[&str]) -> std::io::Result<()> {
        let (Some(key), Some(exptime)) = (
            words.get(1),
            words.get(2).and_then(|e| e.parse::<i64>().ok()),
        ) else {
            return self.line("ERROR");
        };
        let touched = {
            let shared = self.shared;
            let mut items = lock(&shared.items);
            match shared.expiry(exptime) {
                Err(()) => items.remove(*key).is_some(),
                Ok(expires) => match shared.live(&mut items, key) {
                    Some(entry) => {
                        entry.expires = expires;
                        true
                    }
                    None => false,
                },
            }
        };
        self.line(if touched { "TOUCHED" } else { "NOT_FOUND" })
    }

    fn flush_all(&mut self, words: &[&str]) -> std::io::Result<()> {
        let delay = words
            .get(1)
            .and_then(|d| d.parse::<u64>().ok())
            .unwrap_or(0);
        {
            let mut items = lock(&self.shared.items);
            if delay == 0 {
                items.clear();
            } else {
                let at = self.shared.now() + Duration::from_secs(delay);
                for entry in items.values_mut() {
                    entry.expires = Some(entry.expires.map_or(at, |e| e.min(at)));
                }
            }
        }
        self.line("OK")
    }
}

fn expires_immediately(shared: &Shared, exptime: i64) -> bool {
    shared.expiry(exptime).is_err()
}
