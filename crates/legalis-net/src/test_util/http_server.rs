//! A scripted in-process HTTP/1.1 server (plain or TLS) that records every
//! request.

use std::collections::VecDeque;
use std::fmt;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::io::{Conn, ServerThread, accept_loop, bind_local, sleep_unless_shutdown, wait_until};
use super::pki::TestPki;
use crate::error::NetError;
use crate::http::HttpClientOptions;
use crate::tls::TlsOptions;

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 64 * 1024 * 1024;

/// A request as the mock server received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    method: String,
    path: String,
    query: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    tls: bool,
    key_exchange_group: Option<rustls::NamedGroup>,
    client_certificate: Option<Vec<u8>>,
}

impl RecordedRequest {
    /// The method token.
    pub fn method(&self) -> &str {
        &self.method
    }

    /// The path, without query.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The raw query string (without `?`).
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// All headers in order; names are lower case.
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The first value of `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == lower)
            .map(|(_, v)| v.as_str())
    }

    /// The decoded body (chunked transfer coding removed).
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The body as text (lossy).
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body parsed as JSON.
    ///
    /// # Errors
    ///
    /// [`NetError::Decode`] if it is not valid JSON for `T`.
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, NetError> {
        serde_json::from_slice(&self.body).map_err(|e| NetError::Decode {
            what: "recorded request body".to_string(),
            source: Box::new(e),
        })
    }

    /// Whether the request arrived over TLS.
    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// The key-exchange group of the TLS connection that carried the
    /// request (`None` over plain HTTP).
    pub fn key_exchange_group(&self) -> Option<rustls::NamedGroup> {
        self.key_exchange_group
    }

    /// The verified client certificate (DER) of the TLS connection, when
    /// the server required one and the client presented it.
    pub fn client_certificate(&self) -> Option<&[u8]> {
        self.client_certificate.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Respond,
    Reset,
    Close,
}

/// A scripted answer.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::test_util::MockResponse;
///
/// let busy = MockResponse::new(503).header("Retry-After", "1").body("busy");
/// let slow = MockResponse::ok().delay(Duration::from_millis(50));
/// let json = MockResponse::json(200, &serde_json::json!({ "ok": true }));
/// let broken = MockResponse::reset();
/// # drop((busy, slow, json, broken));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    delay: Duration,
    action: Action,
}

impl MockResponse {
    /// An empty response with `status`.
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            delay: Duration::ZERO,
            action: Action::Respond,
        }
    }

    /// `200 OK` with an empty body.
    pub fn ok() -> Self {
        Self::new(200)
    }

    /// `status` with a `text/plain` body.
    pub fn text(status: u16, body: impl Into<String>) -> Self {
        Self::new(status)
            .header("content-type", "text/plain")
            .body(body.into())
    }

    /// `status` with `value` serialized as an `application/json` body. A
    /// value that cannot be serialized yields a `500` whose body says so, so
    /// the test sees the mistake instead of a fabricated success.
    pub fn json<T: serde::Serialize + ?Sized>(status: u16, value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self::new(status)
                .header("content-type", "application/json")
                .body(body),
            Err(e) => Self::text(
                500,
                format!("legalis-net mock: JSON serialization failed: {e}"),
            ),
        }
    }

    /// Add a header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// Set the body.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    /// Wait this long (after reading the request) before answering.
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Reset the connection (TCP RST) instead of answering.
    pub fn reset() -> Self {
        Self {
            action: Action::Reset,
            ..Self::new(0)
        }
    }

    /// Close the connection (FIN) without answering.
    pub fn close() -> Self {
        Self {
            action: Action::Close,
            ..Self::new(0)
        }
    }
}

type ResponderFn = Arc<dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync>;

enum Responder {
    Queue(VecDeque<MockResponse>),
    Func(ResponderFn),
}

enum PathMatch {
    Exact(String),
    Prefix(String),
}

struct Route {
    method: String,
    path: PathMatch,
    responder: Responder,
}

impl Route {
    fn matches(&self, request: &RecordedRequest) -> bool {
        let method_ok = self.method == "*" || self.method.eq_ignore_ascii_case(&request.method);
        let path_ok = match &self.path {
            PathMatch::Exact(p) => *p == request.path,
            PathMatch::Prefix(p) => request.path.starts_with(p.as_str()),
        };
        method_ok && path_ok
    }

    /// The next scripted response, or `None` for an empty script.
    fn next_response(&mut self, request: &RecordedRequest) -> Option<MockResponse> {
        match &mut self.responder {
            Responder::Queue(queue) => {
                if queue.len() > 1 {
                    queue.pop_front()
                } else {
                    queue.front().cloned()
                }
            }
            Responder::Func(f) => Some(f(request)),
        }
    }
}

#[derive(Default)]
struct State {
    routes: Mutex<Vec<Route>>,
    requests: Mutex<Vec<RecordedRequest>>,
    failures: Mutex<Vec<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Registers the answer of one route; returned by [`MockHttpServer::on`].
#[must_use = "a route is only registered by respond, respond_sequence or respond_with"]
pub struct RouteBuilder<'a> {
    server: &'a MockHttpServer,
    method: String,
    path: PathMatch,
}

impl fmt::Debug for RouteBuilder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RouteBuilder")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

impl RouteBuilder<'_> {
    /// Answer every matching request with `response`.
    pub fn respond(self, response: MockResponse) {
        self.respond_sequence([response]);
    }

    /// Answer matching requests with these responses in order; the last
    /// one repeats once the others are used (script "fail twice, then
    /// succeed" as `[503, 503, 200]`). An empty sequence answers `500` and
    /// records a failure.
    pub fn respond_sequence(self, responses: impl IntoIterator<Item = MockResponse>) {
        let queue: VecDeque<MockResponse> = responses.into_iter().collect();
        self.register(Responder::Queue(queue));
    }

    /// Compute the answer from the recorded request.
    pub fn respond_with(
        self,
        responder: impl Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
    ) {
        self.register(Responder::Func(Arc::new(responder)));
    }

    fn register(self, responder: Responder) {
        lock(&self.server.state.routes).push(Route {
            method: self.method,
            path: self.path,
            responder,
        });
    }
}

/// An HTTP/1.1 server on `127.0.0.1` with scripted routes, for tests.
///
/// Each connection carries one request and is closed after the answer
/// (`Connection: close`), so scripted sequences are not disturbed by
/// connection pooling. Requests that match no route get `404` and are
/// listed by [`Self::failures`]. The server stops when dropped.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), legalis_net::NetError> {
/// use legalis_net::http::HttpClient;
/// use legalis_net::test_util::{MockHttpServer, MockResponse};
///
/// let server = MockHttpServer::start()?;
/// server.on("GET", "/health").respond(MockResponse::text(200, "up"));
/// let client = HttpClient::new(&server.client_options())?;
/// let response = client.send(legalis_net::http::Request::get(&server.url("/health"))?).await?;
/// assert_eq!(response.text()?, "up");
/// assert_eq!(server.requests()[0].path(), "/health");
/// # Ok(())
/// # }
/// ```
pub struct MockHttpServer {
    addr: SocketAddr,
    pki: Option<TestPki>,
    state: Arc<State>,
    _thread: ServerThread,
}

impl fmt::Debug for MockHttpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockHttpServer")
            .field("addr", &self.addr)
            .field("tls", &self.pki.is_some())
            .finish_non_exhaustive()
    }
}

impl MockHttpServer {
    /// A plain-HTTP server.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the socket or thread cannot be created.
    pub fn start() -> Result<Self, NetError> {
        Self::spawn(None, Vec::new())
    }

    /// An HTTPS server presenting a certificate from a freshly generated
    /// [`TestPki`], offering ALPN `http/1.1`.
    ///
    /// # Errors
    ///
    /// As [`Self::start`], and PKI generation errors.
    pub fn start_tls() -> Result<Self, NetError> {
        Self::start_tls_with(TestPki::generate()?, &[b"http/1.1"])
    }

    /// An HTTPS server using `pki`, offering `alpn`.
    ///
    /// # Errors
    ///
    /// As [`Self::start_tls`].
    pub fn start_tls_with(pki: TestPki, alpn: &[&[u8]]) -> Result<Self, NetError> {
        let alpn = alpn.iter().map(|p| p.to_vec()).collect();
        Self::spawn(Some(pki), alpn)
    }

    fn spawn(pki: Option<TestPki>, alpn: Vec<Vec<u8>>) -> Result<Self, NetError> {
        let config = match &pki {
            Some(pki) => {
                let alpn: Vec<&[u8]> = alpn.iter().map(Vec::as_slice).collect();
                Some(pki.server_config(&alpn)?)
            }
            None => None,
        };
        let (listener, addr) = bind_local()?;
        let state = Arc::new(State::default());
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let state = Arc::clone(&state);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-http", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    serve(tcp, &state, config.clone(), &conn_flag);
                });
            })?
        };
        Ok(Self {
            addr,
            pki,
            state,
            _thread: thread,
        })
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `http://127.0.0.1:<port>` or `https://...`.
    pub fn base_url(&self) -> String {
        let scheme = if self.pki.is_some() { "https" } else { "http" };
        format!("{scheme}://{}", self.addr)
    }

    /// The base URL followed by `path_and_query` (which should start with
    /// `/`).
    pub fn url(&self, path_and_query: &str) -> String {
        format!("{}{path_and_query}", self.base_url())
    }

    /// Script requests with `method` (`"*"` for any) to exactly `path`.
    pub fn on(&self, method: &str, path: &str) -> RouteBuilder<'_> {
        RouteBuilder {
            server: self,
            method: method.to_string(),
            path: PathMatch::Exact(path.to_string()),
        }
    }

    /// Script requests with `method` (`"*"` for any) whose path starts with
    /// `prefix`.
    pub fn on_prefix(&self, method: &str, prefix: &str) -> RouteBuilder<'_> {
        RouteBuilder {
            server: self,
            method: method.to_string(),
            path: PathMatch::Prefix(prefix.to_string()),
        }
    }

    /// Every request received so far, in arrival order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        lock(&self.state.requests).clone()
    }

    /// Number of requests received so far.
    pub fn request_count(&self) -> usize {
        lock(&self.state.requests).len()
    }

    /// Wait until at least `count` requests have arrived.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for_requests(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<Vec<RecordedRequest>, NetError> {
        wait_until("mock HTTP server requests", timeout, || {
            let requests = lock(&self.state.requests);
            (requests.len() >= count).then(|| requests.clone())
        })
    }

    /// Connection-level failures seen by the server (failed TLS
    /// handshakes, malformed requests, requests matching no route).
    pub fn failures(&self) -> Vec<String> {
        lock(&self.state.failures).clone()
    }

    /// Wait until at least `count` failures have been recorded.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope `Wait`) after `timeout`.
    pub fn wait_for_failures(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<Vec<String>, NetError> {
        wait_until("mock HTTP server failures", timeout, || {
            let failures = lock(&self.state.failures);
            (failures.len() >= count).then(|| failures.clone())
        })
    }

    /// The PKI of a TLS server.
    pub fn pki(&self) -> Option<&TestPki> {
        self.pki.as_ref()
    }

    /// Client options for this server: proxies off and, for TLS servers,
    /// only the test CA trusted.
    pub fn client_options(&self) -> HttpClientOptions {
        match &self.pki {
            Some(pki) => pki.http_client_options(),
            None => HttpClientOptions::new().no_proxy(),
        }
    }

    /// Trust settings for a TLS server (`None` for plain HTTP).
    pub fn tls_options(&self) -> Option<TlsOptions> {
        self.pki.as_ref().map(TestPki::tls_options)
    }
}

fn serve(
    tcp: TcpStream,
    state: &State,
    config: Option<Arc<rustls::ServerConfig>>,
    shutdown: &AtomicBool,
) {
    let mut conn = match Conn::new(tcp) {
        Ok(conn) => conn,
        Err(e) => return lock(&state.failures).push(format!("socket setup: {e}")),
    };
    if let Some(config) = config {
        conn = match conn.into_tls(config) {
            Ok(conn) => conn,
            Err(e) => return lock(&state.failures).push(format!("TLS setup: {e}")),
        };
        if let Err(e) = conn.complete_handshake(shutdown) {
            return lock(&state.failures).push(format!("TLS handshake: {e}"));
        }
    }
    let request = match read_request(&mut conn, shutdown) {
        Ok(Some(request)) => request,
        Ok(None) => return,
        Err(e) => return lock(&state.failures).push(format!("reading request: {e}")),
    };
    lock(&state.requests).push(request.clone());
    let response = {
        let mut routes = lock(&state.routes);
        match routes.iter_mut().find(|r| r.matches(&request)) {
            Some(route) => match route.next_response(&request) {
                Some(response) => response,
                None => {
                    let message = format!(
                        "empty response script for {} {}",
                        request.method, request.path
                    );
                    lock(&state.failures).push(message.clone());
                    MockResponse::text(500, format!("legalis-net mock: {message}"))
                }
            },
            None => {
                let message = format!("no route for {} {}", request.method, request.path);
                lock(&state.failures).push(message.clone());
                MockResponse::text(404, format!("legalis-net mock: {message}"))
            }
        }
    };
    sleep_unless_shutdown(response.delay, shutdown);
    match response.action {
        Action::Reset => conn.reset(),
        Action::Close => conn.finish(),
        Action::Respond => {
            let head_only = request.method.eq_ignore_ascii_case("HEAD");
            if write_response(&mut conn, &response, head_only).is_ok() {
                conn.finish();
            }
        }
    }
}

fn read_request(
    conn: &mut Conn,
    shutdown: &AtomicBool,
) -> std::io::Result<Option<RecordedRequest>> {
    let invalid = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
    let Some(request_line) = conn.read_line(shutdown, MAX_HEAD)? else {
        return Ok(None);
    };
    let request_line = String::from_utf8_lossy(&request_line).into_owned();
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(_version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid("malformed request line"));
    };
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (target.to_string(), None),
    };
    let mut headers = Vec::new();
    let mut head_len = request_line.len();
    loop {
        let line = conn
            .read_line(shutdown, MAX_HEAD)?
            .ok_or_else(|| invalid("connection closed inside the head"))?;
        if line.is_empty() {
            break;
        }
        head_len += line.len();
        if head_len > MAX_HEAD {
            return Err(invalid("request head too large"));
        }
        let line = String::from_utf8_lossy(&line).into_owned();
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("malformed header line"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    };
    let body = if header("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        read_chunked(conn, shutdown)?
    } else if let Some(len) = header("content-length") {
        let len: usize = len.parse().map_err(|_| invalid("bad content-length"))?;
        if len > MAX_BODY {
            return Err(invalid("request body too large"));
        }
        conn.read_exact_patient(len, shutdown)?
    } else {
        Vec::new()
    };
    Ok(Some(RecordedRequest {
        method: method.to_string(),
        path,
        query,
        headers,
        body,
        tls: conn.is_tls(),
        key_exchange_group: conn.key_exchange_group(),
        client_certificate: conn.client_certificate(),
    }))
}

fn read_chunked(conn: &mut Conn, shutdown: &AtomicBool) -> std::io::Result<Vec<u8>> {
    let invalid = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
    let mut body = Vec::new();
    loop {
        let line = conn
            .read_line(shutdown, 1024)?
            .ok_or_else(|| invalid("connection closed inside a chunked body"))?;
        let line = String::from_utf8_lossy(&line).into_owned();
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| invalid("bad chunk size"))?;
        if size == 0 {
            // Trailers until the empty line.
            while conn
                .read_line(shutdown, MAX_HEAD)?
                .is_some_and(|l| !l.is_empty())
            {}
            return Ok(body);
        }
        if body.len() + size > MAX_BODY {
            return Err(invalid("request body too large"));
        }
        body.extend(conn.read_exact_patient(size, shutdown)?);
        conn.read_line(shutdown, 2)?;
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Mock",
    }
}

fn write_response(
    conn: &mut Conn,
    response: &MockResponse,
    head_only: bool,
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        response.status,
        reason(response.status)
    );
    let has = |name: &str| {
        response
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case(name))
    };
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !has("content-length") && !has("transfer-encoding") {
        head.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    }
    if !has("connection") {
        head.push_str("Connection: close\r\n");
    }
    head.push_str("\r\n");
    conn.write_all(head.as_bytes())?;
    if !head_only {
        conn.write_all(&response.body)?;
    }
    conn.flush()
}
