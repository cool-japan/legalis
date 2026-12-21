//! A stateful mock SMTP server for the tests of SMTP clients.
//!
//! Unlike the scripted [`super::MockLineServer`], it implements the SMTP
//! state machine itself (EHLO / STARTTLS / AUTH / MAIL / RCPT / DATA /
//! RSET / QUIT), so a client can be exercised end to end, and it can inject
//! the failures real servers produce: greylisting, rejected recipients,
//! authentication failure, a refused message, a connection dropped in the
//! middle of `DATA`, a stalled greeting, a malformed greeting and data
//! injected after `STARTTLS`. It is built on the same socket plumbing
//! (accept loop, plain-or-TLS connections, deadlines) as the other mocks.

use std::fmt;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;

use super::io::{
    Conn, IDLE_TIMEOUT, ServerThread, accept_loop, bind_local, sleep_unless_shutdown, wait_until,
};
use super::pki::TestPki;
use crate::error::NetError;
use crate::tls::TlsOptions;

const MAX_LINE: usize = 64 * 1024;
const DOMAIN: &str = "mock-smtp.localhost";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Fault {
    Greylist(String),
    RejectRecipient(String),
    RejectMailFrom(u16, String),
    RejectData(u16, String),
    DropDuringData(usize),
    StallGreeting,
    RawGreeting(String),
    InjectAfterStartTls(String),
}

/// A failure the mock server injects.
///
/// ```
/// use legalis_net::test_util::smtp::{MockSmtpServer, SmtpFault};
///
/// let server = MockSmtpServer::builder()
///     .fault(SmtpFault::greylist("later@example.org"))
///     .fault(SmtpFault::reject_recipient("nobody@example.org"))
///     .start()?;
/// # drop(server);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpFault(Fault);

impl SmtpFault {
    /// Answer `RCPT TO:<address>` with `450 4.2.0` (greylisting).
    pub fn greylist(address: impl Into<String>) -> Self {
        Self(Fault::Greylist(address.into()))
    }

    /// Answer `RCPT TO:<address>` with `550 5.1.1` (no such mailbox).
    pub fn reject_recipient(address: impl Into<String>) -> Self {
        Self(Fault::RejectRecipient(address.into()))
    }

    /// Answer `MAIL FROM` with `code text`.
    pub fn reject_mail_from(code: u16, text: impl Into<String>) -> Self {
        Self(Fault::RejectMailFrom(code, text.into()))
    }

    /// Answer the end of `DATA` with `code text` instead of accepting.
    pub fn reject_data(code: u16, text: impl Into<String>) -> Self {
        Self(Fault::RejectData(code, text.into()))
    }

    /// Reset the connection after receiving `lines` lines of content.
    pub fn drop_during_data(lines: usize) -> Self {
        Self(Fault::DropDuringData(lines))
    }

    /// Never send the greeting (the connection stays open until the client
    /// gives up or the idle timeout passes).
    pub fn stall_greeting() -> Self {
        Self(Fault::StallGreeting)
    }

    /// Send `line` verbatim as the greeting (for malformed-reply tests).
    pub fn raw_greeting(line: impl Into<String>) -> Self {
        Self(Fault::RawGreeting(line.into()))
    }

    /// Send `line` in clear text right after the `220` reply to
    /// `STARTTLS`, in the same packet (the STARTTLS command injection
    /// attack of RFC 3207 §5 / CVE-2011-0411).
    pub fn inject_after_starttls(line: impl Into<String>) -> Self {
        Self(Fault::InjectAfterStartTls(line.into()))
    }
}

/// A message the server accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedMail {
    mail_from: String,
    rcpt_to: Vec<String>,
    data: Vec<u8>,
    tls: bool,
    authenticated_as: Option<String>,
}

impl ReceivedMail {
    /// The reverse path from `MAIL FROM`.
    pub fn mail_from(&self) -> &str {
        &self.mail_from
    }

    /// The accepted recipients, in order.
    pub fn rcpt_to(&self) -> &[String] {
        &self.rcpt_to
    }

    /// The content, dot-stuffing removed, CRLF line endings.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The content as text (lossy).
    pub fn data_text(&self) -> String {
        String::from_utf8_lossy(&self.data).into_owned()
    }

    /// Whether the session used TLS.
    pub fn tls(&self) -> bool {
        self.tls
    }

    /// The authenticated username, if the client authenticated.
    pub fn authenticated_as(&self) -> Option<&str> {
        self.authenticated_as.as_deref()
    }
}

/// What one connection did, recorded when it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpSession {
    received: Vec<String>,
    sent: Vec<String>,
    tls: bool,
    error: Option<String>,
}

impl SmtpSession {
    /// Lines received from the client (commands and content), in order.
    pub fn received(&self) -> &[String] {
        &self.received
    }

    /// Lines sent to the client, in order.
    pub fn sent(&self) -> &[String] {
        &self.sent
    }

    /// Whether the session ended on TLS.
    pub fn tls(&self) -> bool {
        self.tls
    }

    /// Why the session ended abnormally, if it did.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// Builder for [`MockSmtpServer`].
#[derive(Debug, Clone)]
pub struct MockSmtpServerBuilder {
    starttls: bool,
    implicit_tls: bool,
    pki: Option<TestPki>,
    credentials: Option<(String, String)>,
    mechanisms: Vec<String>,
    size_limit: Option<u64>,
    faults: Vec<Fault>,
}

impl Default for MockSmtpServerBuilder {
    fn default() -> Self {
        Self {
            starttls: false,
            implicit_tls: false,
            pki: None,
            credentials: None,
            mechanisms: vec!["PLAIN".into(), "LOGIN".into()],
            size_limit: None,
            faults: Vec::new(),
        }
    }
}

impl MockSmtpServerBuilder {
    /// Offer `STARTTLS` (a test PKI is generated unless [`Self::pki`] is
    /// given).
    pub fn starttls(mut self) -> Self {
        self.starttls = true;
        self
    }

    /// Use TLS from the first byte (like port 465).
    pub fn implicit_tls(mut self) -> Self {
        self.implicit_tls = true;
        self
    }

    /// Use `pki` for TLS.
    pub fn pki(mut self, pki: TestPki) -> Self {
        self.pki = Some(pki);
        self
    }

    /// Require authentication with these credentials before `MAIL FROM`.
    pub fn credentials(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.credentials = Some((username.into(), password.into()));
        self
    }

    /// The SASL mechanisms advertised (default `PLAIN` and `LOGIN`).
    pub fn auth_mechanisms(mut self, mechanisms: &[&str]) -> Self {
        self.mechanisms = mechanisms.iter().map(|m| m.to_ascii_uppercase()).collect();
        self
    }

    /// Advertise `SIZE limit` and refuse larger messages.
    pub fn size_limit(mut self, limit: u64) -> Self {
        self.size_limit = Some(limit);
        self
    }

    /// Inject a failure.
    pub fn fault(mut self, fault: SmtpFault) -> Self {
        self.faults.push(fault.0);
        self
    }

    /// Start the server on `127.0.0.1`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created; PKI
    /// errors when TLS is needed.
    pub fn start(mut self) -> Result<MockSmtpServer, NetError> {
        if (self.starttls || self.implicit_tls) && self.pki.is_none() {
            self.pki = Some(TestPki::generate()?);
        }
        let tls_config = match &self.pki {
            Some(pki) => Some(pki.server_config(&[])?),
            None => None,
        };
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(Shared::default());
        let shutdown = Arc::new(AtomicBool::new(false));
        let pki = self.pki.clone();
        let script = Arc::new(self);
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-smtp", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    let session = serve(tcp, &script, tls_config.clone(), &shared, &conn_flag);
                    lock(&shared.sessions).push(session);
                });
            })?
        };
        Ok(MockSmtpServer {
            addr,
            pki,
            shared,
            _thread: thread,
        })
    }
}

#[derive(Debug, Default)]
struct Shared {
    messages: Mutex<Vec<ReceivedMail>>,
    sessions: Mutex<Vec<SmtpSession>>,
    queue_ids: AtomicUsize,
}

/// A running mock SMTP server; stops when dropped.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::time::Duration;
/// use legalis_net::smtp::{Mailbox, Message, SmtpClient};
/// use legalis_net::test_util::smtp::MockSmtpServer;
///
/// let server = MockSmtpServer::builder().starttls().start()?;
/// let client = SmtpClient::builder("localhost", server.port())
///     .tls_options(server.tls_options().ok_or("TLS")?)
///     .build()?;
/// let message = Message::builder()
///     .from(Mailbox::new("a@example.com")?)
///     .to(Mailbox::new("b@example.org")?)
///     .text("hi")
///     .build()?;
/// client.send(&message).await?;
/// let received = server.wait_for_messages(1, Duration::from_secs(5))?;
/// assert_eq!(received[0].rcpt_to(), ["b@example.org"]);
/// assert!(received[0].tls());
/// # Ok(())
/// # }
/// ```
pub struct MockSmtpServer {
    addr: SocketAddr,
    pki: Option<TestPki>,
    shared: Arc<Shared>,
    _thread: ServerThread,
}

impl fmt::Debug for MockSmtpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockSmtpServer")
            .field("addr", &self.addr)
            .field("tls", &self.pki.is_some())
            .finish_non_exhaustive()
    }
}

impl MockSmtpServer {
    /// Start describing a server.
    pub fn builder() -> MockSmtpServerBuilder {
        MockSmtpServerBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The listening port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The PKI used for TLS, if any.
    pub fn pki(&self) -> Option<&TestPki> {
        self.pki.as_ref()
    }

    /// Client trust settings for the server certificate, if TLS is on.
    pub fn tls_options(&self) -> Option<TlsOptions> {
        self.pki.as_ref().map(TestPki::tls_options)
    }

    /// Messages accepted so far.
    pub fn messages(&self) -> Vec<ReceivedMail> {
        lock(&self.shared.messages).clone()
    }

    /// Wait until at least `count` messages have been accepted.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for_messages(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<Vec<ReceivedMail>, NetError> {
        wait_until("mock SMTP messages", timeout, || {
            let m = lock(&self.shared.messages);
            (m.len() >= count).then(|| m.clone())
        })
    }

    /// Sessions (connections) that have ended.
    pub fn sessions(&self) -> Vec<SmtpSession> {
        lock(&self.shared.sessions).clone()
    }

    /// Wait until at least `count` sessions have ended.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for_sessions(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<Vec<SmtpSession>, NetError> {
        wait_until("mock SMTP sessions", timeout, || {
            let s = lock(&self.shared.sessions);
            (s.len() >= count).then(|| s.clone())
        })
    }
}

/// Per-connection state.
struct State<'a> {
    conn: Conn,
    script: &'a MockSmtpServerBuilder,
    log: SmtpSession,
    greeted: bool,
    user: Option<String>,
    mail_from: Option<String>,
    rcpt_to: Vec<String>,
}

enum Next {
    Continue,
    Quit,
    Upgrade,
    Reset,
}

fn b64_decode(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .ok()
}

/// The address inside `<...>` after `prefix` (case-insensitive), and the
/// parameters after it.
fn path_argument<'l>(line: &'l str, prefix: &str) -> Option<(&'l str, &'l str)> {
    let head = line.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = line.get(prefix.len()..)?.trim_start();
    let inner = rest.strip_prefix('<')?;
    let end = inner.find('>')?;
    Some((&inner[..end], inner[end + 1..].trim()))
}

impl State<'_> {
    /// Send `lines` in a single write (so injected lines arrive in the
    /// same packet as the reply before them).
    fn send(&mut self, lines: &[String]) -> std::io::Result<()> {
        let mut buffer = Vec::new();
        for line in lines {
            buffer.extend_from_slice(line.as_bytes());
            buffer.extend_from_slice(b"\r\n");
            self.log.sent.push(line.clone());
        }
        self.conn.write_all(&buffer)?;
        self.conn.flush()
    }

    fn reply(&mut self, line: impl Into<String>) -> std::io::Result<()> {
        self.send(&[line.into()])
    }

    fn read(&mut self, shutdown: &AtomicBool) -> Result<Option<String>, String> {
        let line = self
            .conn
            .read_line(shutdown, MAX_LINE)
            .map_err(|e| format!("read: {e}"))?;
        Ok(line.map(|l| {
            let text = String::from_utf8_lossy(&l).into_owned();
            self.log.received.push(text.clone());
            text
        }))
    }

    fn fault(&self, pick: impl Fn(&Fault) -> bool) -> Option<&Fault> {
        self.script.faults.iter().find(|f| pick(f))
    }

    fn reset_transaction(&mut self) {
        self.mail_from = None;
        self.rcpt_to.clear();
    }

    fn ehlo_lines(&self, argument: &str) -> Vec<String> {
        let mut extensions = Vec::new();
        if self.script.starttls && !self.conn.is_tls() {
            extensions.push("STARTTLS".to_string());
        }
        if self.script.credentials.is_some() && !self.script.mechanisms.is_empty() {
            extensions.push(format!("AUTH {}", self.script.mechanisms.join(" ")));
        }
        if let Some(limit) = self.script.size_limit {
            extensions.push(format!("SIZE {limit}"));
        }
        extensions.extend(
            ["8BITMIME", "SMTPUTF8", "ENHANCEDSTATUSCODES"]
                .iter()
                .map(|e| (*e).to_string()),
        );
        let mut lines = vec![format!("{DOMAIN} greets {argument}")];
        lines.extend(extensions);
        let last = lines.len() - 1;
        lines
            .into_iter()
            .enumerate()
            .map(|(i, text)| format!("250{}{text}", if i == last { ' ' } else { '-' }))
            .collect()
    }

    fn check_credentials(&self, user: &str, password: &str) -> bool {
        self.script
            .credentials
            .as_ref()
            .is_some_and(|(u, p)| u == user && p == password)
    }

    fn auth(&mut self, line: &str, shutdown: &AtomicBool) -> Result<(), String> {
        let io = |e: std::io::Error| format!("write: {e}");
        let mut words = line.split_whitespace().skip(1);
        let mechanism = words.next().unwrap_or_default().to_ascii_uppercase();
        let initial = words.next().map(str::to_string);
        if self.script.credentials.is_none() || !self.script.mechanisms.contains(&mechanism) {
            return self.reply("504 5.5.4 mechanism not supported").map_err(io);
        }
        if self.user.is_some() {
            return self.reply("503 5.5.1 already authenticated").map_err(io);
        }
        let ok = match mechanism.as_str() {
            "PLAIN" => {
                let token = match initial {
                    Some(token) => token,
                    None => {
                        self.reply("334 ").map_err(io)?;
                        self.read(shutdown)?.ok_or("closed during AUTH")?
                    }
                };
                let decoded = b64_decode(&token).unwrap_or_default();
                let parts: Vec<&[u8]> = decoded.split(|b| *b == 0).collect();
                match parts.as_slice() {
                    [_, user, password] => {
                        let user = String::from_utf8_lossy(user).into_owned();
                        let password = String::from_utf8_lossy(password).into_owned();
                        self.check_credentials(&user, &password).then_some(user)
                    }
                    _ => None,
                }
            }
            "LOGIN" => {
                self.reply("334 VXNlcm5hbWU6").map_err(io)?;
                let user = self.read(shutdown)?.ok_or("closed during AUTH")?;
                self.reply("334 UGFzc3dvcmQ6").map_err(io)?;
                let password = self.read(shutdown)?.ok_or("closed during AUTH")?;
                let user =
                    String::from_utf8_lossy(&b64_decode(&user).unwrap_or_default()).into_owned();
                let password = String::from_utf8_lossy(&b64_decode(&password).unwrap_or_default())
                    .into_owned();
                self.check_credentials(&user, &password).then_some(user)
            }
            _ => None,
        };
        match ok {
            Some(user) => {
                self.user = Some(user);
                self.reply("235 2.7.0 Authentication successful")
                    .map_err(io)
            }
            None => self
                .reply("535 5.7.8 Authentication credentials invalid")
                .map_err(io),
        }
    }

    /// Receive the content after `354`; `Ok(None)` when the connection was
    /// reset on purpose.
    fn receive_data(&mut self, shutdown: &AtomicBool) -> Result<Option<Vec<u8>>, String> {
        let drop_after = self.script.faults.iter().find_map(|f| match f {
            Fault::DropDuringData(n) => Some(*n),
            _ => None,
        });
        let mut data = Vec::new();
        let mut count = 0_usize;
        loop {
            let line = self
                .conn
                .read_line(shutdown, MAX_LINE)
                .map_err(|e| format!("read: {e}"))?
                .ok_or("connection closed inside DATA")?;
            let text = String::from_utf8_lossy(&line).into_owned();
            self.log.received.push(text);
            if line == b"." {
                return Ok(Some(data));
            }
            count += 1;
            if drop_after.is_some_and(|n| count >= n) {
                return Ok(None);
            }
            let content = line.strip_prefix(b".").unwrap_or(&line);
            data.extend_from_slice(content);
            data.extend_from_slice(b"\r\n");
        }
    }

    fn handle(
        &mut self,
        line: &str,
        shared: &Shared,
        shutdown: &AtomicBool,
    ) -> Result<Next, String> {
        let io = |e: std::io::Error| format!("write: {e}");
        let verb = line
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        match verb.as_str() {
            "EHLO" => {
                let argument = line.get(5..).unwrap_or("").trim().to_string();
                self.greeted = true;
                self.reset_transaction();
                let lines = self.ehlo_lines(&argument);
                self.send(&lines).map_err(io)?;
            }
            "HELO" => {
                self.greeted = true;
                self.reset_transaction();
                self.reply(format!("250 {DOMAIN}")).map_err(io)?;
            }
            "STARTTLS" => {
                if !self.script.starttls || self.conn.is_tls() {
                    self.reply("502 5.5.1 STARTTLS not available").map_err(io)?;
                } else {
                    let mut lines = vec!["220 2.0.0 Ready to start TLS".to_string()];
                    if let Some(Fault::InjectAfterStartTls(extra)) =
                        self.fault(|f| matches!(f, Fault::InjectAfterStartTls(_)))
                    {
                        lines.push(extra.clone());
                    }
                    self.send(&lines).map_err(io)?;
                    return Ok(Next::Upgrade);
                }
            }
            "AUTH" => self.auth(line, shutdown)?,
            "MAIL" => {
                if !self.greeted {
                    self.reply("503 5.5.1 say EHLO first").map_err(io)?;
                } else if self.script.credentials.is_some() && self.user.is_none() {
                    self.reply("530 5.7.0 Authentication required")
                        .map_err(io)?;
                } else if let Some((address, params)) = path_argument(line, "MAIL FROM:") {
                    let size = params.split_whitespace().find_map(|p| {
                        p.get(..5)
                            .filter(|h| h.eq_ignore_ascii_case("SIZE="))
                            .and_then(|_| p[5..].parse::<u64>().ok())
                    });
                    let rejection = self.fault(|f| matches!(f, Fault::RejectMailFrom(..)));
                    if let Some(Fault::RejectMailFrom(code, text)) = rejection {
                        let reply = format!("{code} {text}");
                        self.reply(reply).map_err(io)?;
                    } else if size.zip(self.script.size_limit).is_some_and(|(s, l)| s > l) {
                        self.reply("552 5.3.4 message size exceeds fixed limit")
                            .map_err(io)?;
                    } else {
                        self.mail_from = Some(address.to_string());
                        self.rcpt_to.clear();
                        self.reply("250 2.1.0 Ok").map_err(io)?;
                    }
                } else {
                    self.reply("501 5.5.4 syntax: MAIL FROM:<address>")
                        .map_err(io)?;
                }
            }
            "RCPT" => {
                if self.mail_from.is_none() {
                    self.reply("503 5.5.1 need MAIL FROM first").map_err(io)?;
                } else if let Some((address, _)) = path_argument(line, "RCPT TO:") {
                    let address = address.to_string();
                    let greylisted = self
                        .fault(|f| matches!(f, Fault::Greylist(a) if *a == address))
                        .is_some();
                    let rejected = self
                        .fault(|f| matches!(f, Fault::RejectRecipient(a) if *a == address))
                        .is_some();
                    if greylisted {
                        self.reply(format!(
                            "450 4.2.0 <{address}>: Recipient address rejected: greylisted, try again later"
                        ))
                        .map_err(io)?;
                    } else if rejected {
                        self.reply(format!(
                            "550 5.1.1 <{address}>: Recipient address rejected: user unknown"
                        ))
                        .map_err(io)?;
                    } else {
                        self.rcpt_to.push(address);
                        self.reply("250 2.1.5 Ok").map_err(io)?;
                    }
                } else {
                    self.reply("501 5.5.4 syntax: RCPT TO:<address>")
                        .map_err(io)?;
                }
            }
            "DATA" => {
                if self.rcpt_to.is_empty() {
                    self.reply("554 5.5.1 no valid recipients").map_err(io)?;
                } else {
                    self.reply("354 End data with <CR><LF>.<CR><LF>")
                        .map_err(io)?;
                    let Some(data) = self.receive_data(shutdown)? else {
                        return Ok(Next::Reset);
                    };
                    let too_large = self
                        .script
                        .size_limit
                        .is_some_and(|l| u64::try_from(data.len()).unwrap_or(u64::MAX) > l);
                    let rejection = self.fault(|f| matches!(f, Fault::RejectData(..)));
                    if let Some(Fault::RejectData(code, text)) = rejection {
                        let reply = format!("{code} {text}");
                        self.reply(reply).map_err(io)?;
                    } else if too_large {
                        self.reply("552 5.3.4 message size exceeds fixed limit")
                            .map_err(io)?;
                    } else {
                        let id = shared.queue_ids.fetch_add(1, Ordering::SeqCst) + 1;
                        lock(&shared.messages).push(ReceivedMail {
                            mail_from: self.mail_from.clone().unwrap_or_default(),
                            rcpt_to: self.rcpt_to.clone(),
                            data,
                            tls: self.conn.is_tls(),
                            authenticated_as: self.user.clone(),
                        });
                        self.reply(format!("250 2.0.0 Ok: queued as MOCK{id:04}"))
                            .map_err(io)?;
                    }
                    self.reset_transaction();
                }
            }
            "RSET" => {
                self.reset_transaction();
                self.reply("250 2.0.0 Ok").map_err(io)?;
            }
            "NOOP" => self.reply("250 2.0.0 Ok").map_err(io)?,
            "QUIT" => {
                self.reply("221 2.0.0 Bye").map_err(io)?;
                return Ok(Next::Quit);
            }
            _ => self.reply("500 5.5.2 command not recognised").map_err(io)?,
        }
        Ok(Next::Continue)
    }
}

fn serve(
    tcp: TcpStream,
    script: &MockSmtpServerBuilder,
    tls_config: Option<Arc<rustls::ServerConfig>>,
    shared: &Shared,
    shutdown: &AtomicBool,
) -> SmtpSession {
    let conn = match Conn::new(tcp) {
        Ok(conn) => conn,
        Err(e) => {
            return SmtpSession {
                received: Vec::new(),
                sent: Vec::new(),
                tls: false,
                error: Some(format!("socket setup: {e}")),
            };
        }
    };
    let mut state = State {
        conn,
        script,
        log: SmtpSession {
            received: Vec::new(),
            sent: Vec::new(),
            tls: false,
            error: None,
        },
        greeted: false,
        user: None,
        mail_from: None,
        rcpt_to: Vec::new(),
    };
    let outcome = run(&mut state, tls_config, shared, shutdown);
    let State { conn, mut log, .. } = state;
    log.tls = conn.is_tls();
    match outcome {
        Ok(Next::Reset) => {
            log.error = Some("connection reset during DATA (injected fault)".into());
            conn.reset();
        }
        Ok(_) => conn.finish(),
        Err(e) => {
            log.error = Some(e);
            conn.finish();
        }
    }
    log
}

fn upgrade(
    state: &mut State<'_>,
    config: Arc<rustls::ServerConfig>,
    shutdown: &AtomicBool,
) -> Result<(), String> {
    // Swap the connection for its TLS form; a placeholder is not needed
    // because `into_tls` consumes and returns the connection.
    let tcp = state
        .conn
        .tcp()
        .try_clone()
        .map_err(|e| format!("socket clone: {e}"))?;
    let plain = std::mem::replace(&mut state.conn, Conn::Plain(tcp));
    state.conn = plain
        .into_tls(config)
        .map_err(|e| format!("TLS setup: {e}"))?;
    state
        .conn
        .complete_handshake(shutdown)
        .map_err(|e| format!("TLS handshake after STARTTLS: {e}"))
}

fn run(
    state: &mut State<'_>,
    tls_config: Option<Arc<rustls::ServerConfig>>,
    shared: &Shared,
    shutdown: &AtomicBool,
) -> Result<Next, String> {
    if state.script.implicit_tls {
        let config = tls_config.clone().ok_or("implicit TLS without a PKI")?;
        upgrade(state, config, shutdown)?;
    }
    if state.fault(|f| matches!(f, Fault::StallGreeting)).is_some() {
        sleep_unless_shutdown(IDLE_TIMEOUT, shutdown);
        return Ok(Next::Quit);
    }
    let greeting = match state.fault(|f| matches!(f, Fault::RawGreeting(_))) {
        Some(Fault::RawGreeting(line)) => line.clone(),
        _ => format!("220 {DOMAIN} ESMTP legalis-net mock"),
    };
    state.reply(greeting).map_err(|e| format!("write: {e}"))?;
    loop {
        let Some(line) = state.read(shutdown)? else {
            return Ok(Next::Quit);
        };
        match state.handle(&line, shared, shutdown)? {
            Next::Continue => {}
            Next::Quit => return Ok(Next::Quit),
            Next::Reset => return Ok(Next::Reset),
            Next::Upgrade => {
                let config = tls_config.clone().ok_or("STARTTLS without a PKI")?;
                upgrade(state, config, shutdown)?;
                state.greeted = false;
                state.user = None;
                state.reset_transaction();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_arguments() {
        assert_eq!(
            path_argument("MAIL FROM:<a@b> SIZE=10", "MAIL FROM:"),
            Some(("a@b", "SIZE=10"))
        );
        assert_eq!(
            path_argument("rcpt to: <x@y>", "RCPT TO:"),
            Some(("x@y", ""))
        );
        assert_eq!(path_argument("RCPT TO:x@y", "RCPT TO:"), None);
    }
}
