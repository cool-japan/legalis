//! A scripted TCP line-protocol server with optional implicit TLS and
//! STARTTLS-style upgrade, for protocols that exchange one line per step
//! (NATS and similar). The stateful SMTP, memcached and RESP mocks share
//! its socket plumbing (`io.rs`) instead.

use std::fmt;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::io::{Conn, ServerThread, accept_loop, bind_local, wait_until};
use super::pki::TestPki;
use crate::error::NetError;
use crate::tls::TlsOptions;

const MAX_LINE: usize = 1024 * 1024;

type Predicate = Arc<dyn Fn(&str) -> bool + Send + Sync>;
type Replier = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// A pattern for one received line (without its line ending).
///
/// ```
/// use legalis_net::test_util::LineMatch;
///
/// assert!(LineMatch::prefix_ignore_case("ehlo").matches("EHLO client.example"));
/// assert!(LineMatch::exact("QUIT").matches("QUIT"));
/// assert!(!LineMatch::exact("QUIT").matches("QUIT now"));
/// assert!(LineMatch::when(|l| l.len() == 3).matches("abc"));
/// ```
#[derive(Clone)]
pub struct LineMatch {
    description: String,
    predicate: Predicate,
}

impl fmt::Debug for LineMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.description)
    }
}

impl LineMatch {
    /// The line equals `text`.
    pub fn exact(text: &str) -> Self {
        let expected = text.to_string();
        Self {
            description: format!("exactly {text:?}"),
            predicate: Arc::new(move |line| line == expected),
        }
    }

    /// The line starts with `prefix`.
    pub fn prefix(prefix: &str) -> Self {
        let expected = prefix.to_string();
        Self {
            description: format!("starting with {prefix:?}"),
            predicate: Arc::new(move |line| line.starts_with(expected.as_str())),
        }
    }

    /// The line starts with `prefix`, ignoring ASCII case.
    pub fn prefix_ignore_case(prefix: &str) -> Self {
        let expected = prefix.to_ascii_lowercase();
        Self {
            description: format!("starting with {prefix:?} (any case)"),
            predicate: Arc::new(move |line| {
                line.len() >= expected.len()
                    && line.is_char_boundary(expected.len())
                    && line[..expected.len()].eq_ignore_ascii_case(&expected)
            }),
        }
    }

    /// The line contains `needle`.
    pub fn contains(needle: &str) -> Self {
        let expected = needle.to_string();
        Self {
            description: format!("containing {needle:?}"),
            predicate: Arc::new(move |line| line.contains(expected.as_str())),
        }
    }

    /// Any line.
    pub fn any() -> Self {
        Self {
            description: "any line".to_string(),
            predicate: Arc::new(|_| true),
        }
    }

    /// The line satisfies `predicate`.
    pub fn when(predicate: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        Self {
            description: "a custom predicate".to_string(),
            predicate: Arc::new(predicate),
        }
    }

    /// Whether `line` matches.
    pub fn matches(&self, line: &str) -> bool {
        (self.predicate)(line)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    Continue,
    UpgradeTls,
    Close,
}

#[derive(Clone)]
struct Step {
    matcher: LineMatch,
    /// Collect lines until one matches this terminator, then reply.
    until: Option<LineMatch>,
    reply: Replier,
    after: After,
}

/// What one connection did, recorded when it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Transcript {
    received: Vec<String>,
    sent: Vec<String>,
    script_completed: bool,
    tls: bool,
    error: Option<String>,
}

impl Transcript {
    /// Lines received, in order (without line endings).
    pub fn received(&self) -> &[String] {
        &self.received
    }

    /// Lines sent, in order (without line endings).
    pub fn sent(&self) -> &[String] {
        &self.sent
    }

    /// Whether every scripted step was performed.
    pub fn script_completed(&self) -> bool {
        self.script_completed
    }

    /// Whether the connection used TLS (implicit or upgraded).
    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// Why the connection ended abnormally (unexpected line, handshake
    /// failure, idle timeout, ...).
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// Builder for [`MockLineServer`].
///
/// Every connection runs the same script: the greeting, then the
/// [`Self::expect`] steps in order. A line that is not the next step's
/// match is checked against the [`Self::on`] rules; a line matching
/// neither ends the connection (after sending the [`Self::on_mismatch`]
/// line, if set) and is recorded as an error.
#[derive(Clone, Default)]
pub struct MockLineServerBuilder {
    greeting: Vec<String>,
    steps: Vec<Step>,
    rules: Vec<(LineMatch, Replier)>,
    mismatch_reply: Option<String>,
    pki: Option<TestPki>,
    implicit_tls: bool,
}

impl fmt::Debug for MockLineServerBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockLineServerBuilder")
            .field("greeting", &self.greeting)
            .field("steps", &self.steps.len())
            .field("rules", &self.rules.len())
            .field("implicit_tls", &self.implicit_tls)
            .finish_non_exhaustive()
    }
}

fn fixed(lines: impl IntoIterator<Item = impl Into<String>>) -> Replier {
    let lines: Vec<String> = lines.into_iter().map(Into::into).collect();
    Arc::new(move |_| lines.clone())
}

impl MockLineServerBuilder {
    /// Lines sent as soon as a client connects (after the TLS handshake for
    /// implicit TLS).
    pub fn greeting(mut self, lines: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.greeting = lines.into_iter().map(Into::into).collect();
        self
    }

    /// Next step: expect a line matching `matcher`, answer with `replies`.
    pub fn expect(
        mut self,
        matcher: LineMatch,
        replies: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.steps.push(Step {
            matcher,
            until: None,
            reply: fixed(replies),
            after: After::Continue,
        });
        self
    }

    /// Next step: expect a line matching `matcher`, answer with what
    /// `reply` computes from it.
    pub fn expect_with(
        mut self,
        matcher: LineMatch,
        reply: impl Fn(&str) -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        self.steps.push(Step {
            matcher,
            until: None,
            reply: Arc::new(reply),
            after: After::Continue,
        });
        self
    }

    /// Next step: receive lines until one matches `terminator` (for
    /// example SMTP's `.` after `DATA`), then answer with `replies`.
    pub fn expect_block(
        mut self,
        terminator: LineMatch,
        replies: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.steps.push(Step {
            matcher: LineMatch::any(),
            until: Some(terminator),
            reply: fixed(replies),
            after: After::Continue,
        });
        self
    }

    /// After the previous step's replies, upgrade the connection to TLS
    /// (STARTTLS). Requires [`Self::tls`] (a PKI is generated if none was
    /// given).
    pub fn then_upgrade_tls(mut self) -> Self {
        if let Some(step) = self.steps.last_mut() {
            step.after = After::UpgradeTls;
        }
        self
    }

    /// After the previous step's replies, close the connection.
    pub fn then_close(mut self) -> Self {
        if let Some(step) = self.steps.last_mut() {
            step.after = After::Close;
        }
        self
    }

    /// A rule usable at any point: a line matching `matcher` (and not the
    /// next step) is answered with `replies`.
    pub fn on(
        mut self,
        matcher: LineMatch,
        replies: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.rules.push((matcher, fixed(replies)));
        self
    }

    /// Like [`Self::on`], computing the answer from the line.
    pub fn on_with(
        mut self,
        matcher: LineMatch,
        reply: impl Fn(&str) -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        self.rules.push((matcher, Arc::new(reply)));
        self
    }

    /// Line sent before closing on an unexpected line (for example
    /// `"500 unexpected command"`).
    pub fn on_mismatch(mut self, line: impl Into<String>) -> Self {
        self.mismatch_reply = Some(line.into());
        self
    }

    /// Use `pki` for implicit TLS or STARTTLS.
    pub fn tls(mut self, pki: TestPki) -> Self {
        self.pki = Some(pki);
        self
    }

    /// Start TLS immediately on connect (like SMTPS on port 465).
    pub fn implicit_tls(mut self) -> Self {
        self.implicit_tls = true;
        self
    }

    /// Start the server.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created; PKI
    /// errors when TLS is needed.
    pub fn start(mut self) -> Result<MockLineServer, NetError> {
        let needs_tls =
            self.implicit_tls || self.steps.iter().any(|s| s.after == After::UpgradeTls);
        if needs_tls && self.pki.is_none() {
            self.pki = Some(TestPki::generate()?);
        }
        let config = match &self.pki {
            Some(pki) => Some(pki.server_config(&[])?),
            None => None,
        };
        let (listener, addr) = bind_local()?;
        let transcripts: Arc<Mutex<Vec<Transcript>>> = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let pki = self.pki.clone();
        let script = Arc::new(self);
        let thread = {
            let transcripts = Arc::clone(&transcripts);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-line", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    let transcript = run_script(tcp, &script, config.clone(), &conn_flag);
                    lock(&transcripts).push(transcript);
                });
            })?
        };
        Ok(MockLineServer {
            addr,
            pki,
            transcripts,
            _thread: thread,
        })
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A running scripted line server; stops when dropped.
///
/// ```
/// use std::io::{BufRead, BufReader, Write};
/// use std::time::Duration;
/// use legalis_net::test_util::{LineMatch, MockLineServer};
///
/// let server = MockLineServer::builder()
///     .greeting(["+OK ready"])
///     .expect(LineMatch::exact("PING"), ["+PONG"])
///     .start()?;
/// let mut tcp = std::net::TcpStream::connect(server.addr())?;
/// tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
/// let mut reader = BufReader::new(tcp.try_clone()?);
/// let mut line = String::new();
/// reader.read_line(&mut line)?;
/// assert_eq!(line, "+OK ready\r\n");
/// tcp.write_all(b"PING\r\n")?;
/// line.clear();
/// reader.read_line(&mut line)?;
/// assert_eq!(line, "+PONG\r\n");
/// drop((reader, tcp));
/// let transcripts = server.wait_for_transcripts(1, Duration::from_secs(5))?;
/// assert!(transcripts[0].script_completed());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct MockLineServer {
    addr: SocketAddr,
    pki: Option<TestPki>,
    transcripts: Arc<Mutex<Vec<Transcript>>>,
    _thread: ServerThread,
}

impl fmt::Debug for MockLineServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockLineServer")
            .field("addr", &self.addr)
            .field("tls", &self.pki.is_some())
            .finish_non_exhaustive()
    }
}

impl MockLineServer {
    /// Start describing a server.
    pub fn builder() -> MockLineServerBuilder {
        MockLineServerBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The PKI used for TLS, if any.
    pub fn pki(&self) -> Option<&TestPki> {
        self.pki.as_ref()
    }

    /// Client trust settings for the server's TLS certificate.
    pub fn tls_options(&self) -> Option<TlsOptions> {
        self.pki.as_ref().map(TestPki::tls_options)
    }

    /// Transcripts of the connections that have ended.
    pub fn transcripts(&self) -> Vec<Transcript> {
        lock(&self.transcripts).clone()
    }

    /// Wait until at least `count` connections have ended.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for_transcripts(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<Vec<Transcript>, NetError> {
        wait_until("mock line server connections", timeout, || {
            let t = lock(&self.transcripts);
            (t.len() >= count).then(|| t.clone())
        })
    }
}

fn send_lines(
    conn: &mut Conn,
    lines: &[String],
    transcript: &mut Transcript,
) -> std::io::Result<()> {
    for line in lines {
        conn.write_all(line.as_bytes())?;
        conn.write_all(b"\r\n")?;
        transcript.sent.push(line.clone());
    }
    conn.flush()
}

fn run_script(
    tcp: TcpStream,
    script: &MockLineServerBuilder,
    config: Option<Arc<rustls::ServerConfig>>,
    shutdown: &AtomicBool,
) -> Transcript {
    let mut transcript = Transcript {
        received: Vec::new(),
        sent: Vec::new(),
        script_completed: script.steps.is_empty(),
        tls: false,
        error: None,
    };
    let result = drive(tcp, script, config, shutdown, &mut transcript);
    if let Err(e) = result {
        transcript.error = Some(e);
    }
    transcript
}

fn drive(
    tcp: TcpStream,
    script: &MockLineServerBuilder,
    config: Option<Arc<rustls::ServerConfig>>,
    shutdown: &AtomicBool,
    transcript: &mut Transcript,
) -> Result<(), String> {
    let mut conn = Conn::new(tcp).map_err(|e| format!("socket setup: {e}"))?;
    if script.implicit_tls {
        let config = config.clone().ok_or("implicit TLS without a PKI")?;
        conn = conn
            .into_tls(config)
            .map_err(|e| format!("TLS setup: {e}"))?;
        conn.complete_handshake(shutdown)
            .map_err(|e| format!("TLS handshake: {e}"))?;
        transcript.tls = true;
    }
    send_lines(&mut conn, &script.greeting, transcript).map_err(|e| format!("write: {e}"))?;
    let mut next_step = 0_usize;
    loop {
        let Some(line) = conn
            .read_line(shutdown, MAX_LINE)
            .map_err(|e| format!("read: {e}"))?
        else {
            conn.finish();
            return Ok(());
        };
        let line = String::from_utf8_lossy(&line).into_owned();
        transcript.received.push(line.clone());

        if let Some(step) = script
            .steps
            .get(next_step)
            .filter(|s| s.matcher.matches(&line))
        {
            let replies = match &step.until {
                None => (step.reply)(&line),
                Some(terminator) => {
                    let mut block = line.clone();
                    let mut current = line;
                    while !terminator.matches(&current) {
                        let more = conn
                            .read_line(shutdown, MAX_LINE)
                            .map_err(|e| format!("read: {e}"))?
                            .ok_or("connection closed inside a block")?;
                        current = String::from_utf8_lossy(&more).into_owned();
                        transcript.received.push(current.clone());
                        block.push('\n');
                        block.push_str(&current);
                    }
                    (step.reply)(&block)
                }
            };
            send_lines(&mut conn, &replies, transcript).map_err(|e| format!("write: {e}"))?;
            next_step += 1;
            transcript.script_completed = next_step == script.steps.len();
            match step.after {
                After::Continue => {}
                After::Close => {
                    conn.finish();
                    return Ok(());
                }
                After::UpgradeTls => {
                    let config = config.clone().ok_or("STARTTLS without a PKI")?;
                    conn = conn
                        .into_tls(config)
                        .map_err(|e| format!("TLS setup: {e}"))?;
                    conn.complete_handshake(shutdown)
                        .map_err(|e| format!("TLS handshake after upgrade: {e}"))?;
                    transcript.tls = true;
                }
            }
            continue;
        }
        if let Some((_, reply)) = script.rules.iter().find(|(m, _)| m.matches(&line)) {
            let replies = reply(&line);
            send_lines(&mut conn, &replies, transcript).map_err(|e| format!("write: {e}"))?;
            continue;
        }
        if let Some(reply) = &script.mismatch_reply {
            let _ = send_lines(&mut conn, std::slice::from_ref(reply), transcript);
        }
        let expected = script
            .steps
            .get(next_step)
            .map(|s| format!("{:?}", s.matcher))
            .unwrap_or_else(|| "no further line".to_string());
        conn.finish();
        return Err(format!("unexpected line {line:?}; expected {expected}"));
    }
}
