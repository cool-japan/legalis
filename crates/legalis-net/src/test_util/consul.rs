//! A Consul agent mock with blocking queries (feature `test-util` with
//! `consul`).

use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use super::io::{Conn, ServerThread, accept_loop, bind_local};
use super::pki::TestPki;
use crate::error::NetError;
use crate::http::HttpClientOptions;

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const NODE: &str = "mock-node";
const DATACENTER: &str = "dc1";

struct Service {
    id: String,
    name: String,
    tags: Vec<String>,
    address: String,
    port: u16,
    meta: BTreeMap<String, String>,
}

struct Check {
    id: String,
    name: String,
    service_id: String,
    status: String,
    output: String,
    ttl: bool,
}

struct Entry {
    value: Option<Vec<u8>>,
    flags: u64,
    create_index: u64,
    modify_index: u64,
}

#[derive(Default)]
struct Data {
    index: u64,
    services: BTreeMap<String, Service>,
    checks: BTreeMap<String, Check>,
    kv: BTreeMap<String, Entry>,
    failing: VecDeque<u16>,
    requests: Vec<String>,
}

struct Shared {
    data: Mutex<Data>,
    changed: Condvar,
    token: Option<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Options of a [`MockConsul`].
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct MockConsulOptions {
    token: Option<String>,
    pki: Option<TestPki>,
}

impl MockConsulOptions {
    /// Plain HTTP without ACLs.
    pub fn new() -> Self {
        Self::default()
    }

    /// Require this ACL token (`X-Consul-Token`) on every request
    /// (403 `ACL not found` otherwise).
    pub fn acl_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// Serve HTTPS with this PKI (which may require client certificates).
    pub fn tls(mut self, pki: TestPki) -> Self {
        self.pki = Some(pki);
        self
    }
}

/// A running Consul agent mock; stops when dropped.
///
/// One node (`mock-node`, `127.0.0.1`, datacenter `dc1`) with the agent
/// endpoints for service registration, deregistration and TTL check
/// updates, the health and catalog service endpoints, and the KV store
/// (`recurse`, `keys`, `separator`, `cas`, `flags`). Reads honour blocking
/// queries: with `index` and `wait`, the answer waits until the mock's
/// index passes `index` or `wait` runs out. Every write raises the index.
/// It runs on its own server (not [`super::MockHttpServer`]) so that a
/// blocked query does not hold up other requests.
///
/// ```
/// # fn main() -> Result<(), legalis_net::NetError> {
/// use legalis_net::test_util::consul::MockConsul;
///
/// let agent = MockConsul::start()?;
/// assert!(agent.address().starts_with("http://127.0.0.1:"));
/// # Ok(())
/// # }
/// ```
pub struct MockConsul {
    addr: SocketAddr,
    pki: Option<TestPki>,
    shared: Arc<Shared>,
    _thread: ServerThread,
}

impl std::fmt::Debug for MockConsul {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockConsul")
            .field("addr", &self.addr)
            .field("tls", &self.pki.is_some())
            .finish_non_exhaustive()
    }
}

impl MockConsul {
    /// A plain-HTTP agent without ACLs.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails.
    pub fn start() -> Result<Self, NetError> {
        Self::start_with(MockConsulOptions::new())
    }

    /// An agent with these options.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails; TLS configuration errors.
    pub fn start_with(options: MockConsulOptions) -> Result<Self, NetError> {
        let config = match &options.pki {
            Some(pki) => Some(pki.server_config(&[b"http/1.1"])?),
            None => None,
        };
        let (listener, addr) = bind_local()?;
        let shared = Arc::new(Shared {
            data: Mutex::new(Data {
                index: 1,
                ..Data::default()
            }),
            changed: Condvar::new(),
            token: options.token,
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn(
                "legalis-net-mock-consul",
                Arc::clone(&shutdown),
                move || {
                    let conn_flag = Arc::clone(&flag);
                    accept_loop(&listener, &flag, move |tcp| {
                        serve(tcp, &shared, config.clone(), &conn_flag);
                    });
                },
            )?
        };
        Ok(Self {
            addr,
            pki: options.pki,
            shared,
            _thread: thread,
        })
    }

    /// `http://127.0.0.1:<port>` or `https://...`.
    pub fn address(&self) -> String {
        let scheme = if self.pki.is_some() { "https" } else { "http" };
        format!("{scheme}://{}", self.addr)
    }

    /// Client options: proxies off and, with TLS, only the test CA trusted.
    pub fn client_options(&self) -> HttpClientOptions {
        match &self.pki {
            Some(pki) => pki.http_client_options(),
            None => HttpClientOptions::new().no_proxy(),
        }
    }

    /// The current index.
    pub fn index(&self) -> u64 {
        lock(&self.shared.data).index
    }

    /// Set the index (lower values simulate a server whose index went
    /// backwards, as after a snapshot restore) and wake blocked queries.
    pub fn set_index(&self, index: u64) {
        lock(&self.shared.data).index = index;
        self.shared.changed.notify_all();
    }

    /// Set a check's status (as the agent would after running an HTTP or
    /// TCP check). Returns `false` for an unknown check.
    pub fn set_check_status(&self, check_id: &str, status: &str) -> bool {
        let mut data = lock(&self.shared.data);
        let Some(check) = data.checks.get_mut(check_id) else {
            return false;
        };
        check.status = status.to_string();
        data.index += 1;
        drop(data);
        self.shared.changed.notify_all();
        true
    }

    /// Answer the next `times` requests with `status`.
    pub fn fail_requests(&self, status: u16, times: usize) {
        let mut data = lock(&self.shared.data);
        for _ in 0..times {
            data.failing.push_back(status);
        }
    }

    /// The requests received (`METHOD path?query`), in order.
    pub fn requests(&self) -> Vec<String> {
        lock(&self.shared.data).requests.clone()
    }

    /// The registered service ids.
    pub fn service_ids(&self) -> Vec<String> {
        lock(&self.shared.data).services.keys().cloned().collect()
    }
}

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn has(&self, name: &str) -> bool {
        self.query.iter().any(|(n, _)| n == name)
    }
}

struct Reply {
    status: u16,
    body: Vec<u8>,
    index: Option<u64>,
}

fn reply(status: u16, body: impl Into<Vec<u8>>) -> Reply {
    Reply {
        status,
        body: body.into(),
        index: None,
    }
}

fn json(value: &serde_json::Value, index: Option<u64>) -> Reply {
    Reply {
        status: 200,
        body: value.to_string().into_bytes(),
        index,
    }
}

fn serve(
    tcp: TcpStream,
    shared: &Shared,
    config: Option<Arc<rustls::ServerConfig>>,
    shutdown: &AtomicBool,
) {
    let Ok(mut conn) = Conn::new(tcp) else { return };
    if let Some(config) = config {
        conn = match conn.into_tls(config) {
            Ok(conn) => conn,
            Err(_) => return,
        };
        if conn.complete_handshake(shutdown).is_err() {
            return;
        }
    }
    // One request per connection (Connection: close).
    let request = match read_request(&mut conn, shutdown) {
        Ok(Some(request)) => request,
        _ => return,
    };
    let reply = handle(shared, &request, shutdown);
    if write_reply(&mut conn, &reply).is_ok() {
        conn.finish();
    }
}

fn read_request(conn: &mut Conn, shutdown: &AtomicBool) -> std::io::Result<Option<Request>> {
    let invalid = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
    let Some(line) = conn.read_line(shutdown, MAX_HEAD)? else {
        return Ok(None);
    };
    let line = String::from_utf8_lossy(&line).into_owned();
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(_)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(invalid("malformed request line"));
    };
    let (raw_path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let path = crate::oidc::form::decode_component(&raw_path.replace('+', "%2B"));
    let query = crate::oidc::form::decode(raw_query);
    let mut headers = Vec::new();
    let mut total = line.len();
    loop {
        let line = conn
            .read_line(shutdown, MAX_HEAD)?
            .ok_or_else(|| invalid("closed inside the head"))?;
        if line.is_empty() {
            break;
        }
        total += line.len();
        if total > MAX_HEAD {
            return Err(invalid("head too large"));
        }
        let line = String::from_utf8_lossy(&line).into_owned();
        let (name, value) = line.split_once(':').ok_or_else(|| invalid("bad header"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let length = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .map(|(_, v)| v.parse::<usize>())
        .transpose()
        .map_err(|_| invalid("bad content-length"))?
        .unwrap_or(0);
    if length > MAX_BODY {
        return Err(invalid("body too large"));
    }
    let body = conn.read_exact_patient(length, shutdown)?;
    Ok(Some(Request {
        method: method.to_string(),
        path,
        query,
        headers,
        body,
    }))
}

fn write_reply(conn: &mut Conn, reply: &Reply) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    if let Some(index) = reply.index {
        head.push_str(&format!(
            "X-Consul-Index: {index}\r\nX-Consul-KnownLeader: true\r\nX-Consul-LastContact: 0\r\n"
        ));
    }
    head.push_str("\r\n");
    conn.write_all(head.as_bytes())?;
    conn.write_all(&reply.body)?;
    conn.flush()
}

fn handle(shared: &Shared, request: &Request, shutdown: &AtomicBool) -> Reply {
    {
        let mut data = lock(&shared.data);
        let query = request
            .query
            .iter()
            .map(|(k, v)| {
                if v.is_empty() {
                    k.clone()
                } else {
                    format!("{k}={v}")
                }
            })
            .collect::<Vec<_>>()
            .join("&");
        data.requests
            .push(format!("{} {}?{query}", request.method, request.path));
        if let Some(expected) = &shared.token
            && request.header("x-consul-token") != Some(expected.as_str())
        {
            return reply(403, "ACL not found");
        }
        if let Some(status) = data.failing.pop_front() {
            return reply(status, "injected failure");
        }
    }
    let path = request.path.as_str();
    match request.method.as_str() {
        "GET" => {
            if let Some(name) = path.strip_prefix("/v1/health/service/") {
                return blocking_read(shared, request, shutdown, |data| {
                    health(data, name, request)
                });
            }
            if path == "/v1/catalog/services" {
                return blocking_read(shared, request, shutdown, |data| {
                    let mut services: BTreeMap<String, Vec<String>> = BTreeMap::new();
                    services.insert("consul".into(), Vec::new());
                    for s in data.services.values() {
                        let tags = services.entry(s.name.clone()).or_default();
                        for t in &s.tags {
                            if !tags.contains(t) {
                                tags.push(t.clone());
                            }
                        }
                    }
                    Ok(serde_json::json!(services))
                });
            }
            if let Some(name) = path.strip_prefix("/v1/catalog/service/") {
                return blocking_read(shared, request, shutdown, |data| {
                    Ok(serde_json::Value::Array(
                        data.services
                            .values()
                            .filter(|s| s.name == name)
                            .map(|s| {
                                serde_json::json!({
                                    "Node": NODE, "Address": "127.0.0.1", "Datacenter": DATACENTER,
                                    "ServiceID": s.id, "ServiceName": s.name, "ServiceTags": s.tags,
                                    "ServiceAddress": s.address, "ServicePort": s.port, "ServiceMeta": s.meta,
                                    "NodeMeta": {},
                                })
                            })
                            .collect(),
                    ))
                });
            }
            if let Some(key) = path.strip_prefix("/v1/kv/") {
                return blocking_read(shared, request, shutdown, |data| {
                    kv_read(data, key, request)
                });
            }
            reply(404, "unknown endpoint")
        }
        "PUT" => {
            let mut data = lock(&shared.data);
            let result = put(&mut data, path, request);
            drop(data);
            shared.changed.notify_all();
            result
        }
        "DELETE" => {
            let Some(key) = path.strip_prefix("/v1/kv/") else {
                return reply(405, "method not allowed");
            };
            let mut data = lock(&shared.data);
            let result = kv_delete(&mut data, key, request);
            drop(data);
            shared.changed.notify_all();
            result
        }
        _ => reply(405, "method not allowed"),
    }
}

/// Runs `read` once the index passes the requested one (or the wait runs
/// out). `Err(reply)` short-circuits (404 and the like).
fn blocking_read(
    shared: &Shared,
    request: &Request,
    shutdown: &AtomicBool,
    read: impl Fn(&Data) -> Result<serde_json::Value, Reply>,
) -> Reply {
    let index: u64 = request
        .param("index")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let wait = request
        .param("wait")
        .and_then(parse_wait)
        .unwrap_or(Duration::from_secs(300))
        .min(Duration::from_secs(600));
    let deadline = Instant::now() + wait;
    let mut data = lock(&shared.data);
    while index > 0 && data.index <= index && !shutdown.load(Ordering::SeqCst) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let slice = (deadline - now).min(Duration::from_millis(50));
        data = shared
            .changed
            .wait_timeout(data, slice)
            .map(|(guard, _)| guard)
            .unwrap_or_else(|e| e.into_inner().0);
    }
    let current = data.index;
    match read(&data) {
        Ok(value) => json(&value, Some(current)),
        Err(mut reply) => {
            reply.index = Some(current);
            reply
        }
    }
}

fn parse_wait(text: &str) -> Option<Duration> {
    if let Some(ms) = text.strip_suffix("ms") {
        return ms.parse().ok().map(Duration::from_millis);
    }
    if let Some(s) = text.strip_suffix('s') {
        return s.parse().ok().map(Duration::from_secs);
    }
    if let Some(m) = text.strip_suffix('m') {
        return m.parse::<u64>().ok().map(|m| Duration::from_secs(m * 60));
    }
    None
}

fn health(data: &Data, name: &str, request: &Request) -> Result<serde_json::Value, Reply> {
    let passing = request.has("passing");
    let tags: Vec<&str> = request
        .query
        .iter()
        .filter(|(k, _)| k == "tag")
        .map(|(_, v)| v.as_str())
        .collect();
    let node_check = serde_json::json!({
        "Node": NODE, "CheckID": "serfHealth", "Name": "Serf Health Status",
        "Status": "passing", "Output": "Agent alive and reachable", "ServiceID": "",
    });
    let entries: Vec<serde_json::Value> = data
        .services
        .values()
        .filter(|s| s.name == name && tags.iter().all(|t| s.tags.iter().any(|st| st == t)))
        .filter_map(|s| {
            let checks: Vec<&Check> = data.checks.values().filter(|c| c.service_id == s.id).collect();
            if passing && checks.iter().any(|c| c.status != "passing") {
                return None;
            }
            let mut list = vec![node_check.clone()];
            list.extend(checks.iter().map(|c| {
                serde_json::json!({
                    "Node": NODE, "CheckID": c.id, "Name": c.name, "Status": c.status,
                    "Output": c.output, "ServiceID": c.service_id,
                })
            }));
            Some(serde_json::json!({
                "Node": { "ID": "00000000-0000-0000-0000-000000000001", "Node": NODE, "Address": "127.0.0.1", "Datacenter": DATACENTER, "Meta": {} },
                "Service": { "ID": s.id, "Service": s.name, "Tags": s.tags, "Address": s.address, "Port": s.port, "Meta": s.meta },
                "Checks": list,
            }))
        })
        .collect();
    Ok(serde_json::Value::Array(entries))
}

fn kv_json(key: &str, e: &Entry) -> serde_json::Value {
    serde_json::json!({
        "LockIndex": 0,
        "Key": key,
        "Flags": e.flags,
        "Value": e.value.as_ref().map(|v| B64.encode(v)),
        "CreateIndex": e.create_index,
        "ModifyIndex": e.modify_index,
    })
}

fn kv_read(data: &Data, key: &str, request: &Request) -> Result<serde_json::Value, Reply> {
    if request.has("keys") {
        let separator = request.param("separator").filter(|s| !s.is_empty());
        let mut keys: Vec<String> = Vec::new();
        for k in data.kv.keys().filter(|k| k.starts_with(key)) {
            let shown = match separator.and_then(|sep| k[key.len()..].find(sep).map(|i| (i, sep))) {
                Some((i, sep)) => k[..key.len() + i + sep.len()].to_string(),
                None => k.clone(),
            };
            if !keys.contains(&shown) {
                keys.push(shown);
            }
        }
        if keys.is_empty() {
            return Err(reply(404, ""));
        }
        return Ok(serde_json::json!(keys));
    }
    if request.has("recurse") {
        let list: Vec<serde_json::Value> = data
            .kv
            .iter()
            .filter(|(k, _)| k.starts_with(key))
            .map(|(k, e)| kv_json(k, e))
            .collect();
        if list.is_empty() {
            return Err(reply(404, ""));
        }
        return Ok(serde_json::Value::Array(list));
    }
    match data.kv.get(key) {
        Some(e) => Ok(serde_json::json!([kv_json(key, e)])),
        None => Err(reply(404, "")),
    }
}

fn kv_delete(data: &mut Data, key: &str, request: &Request) -> Reply {
    if request.has("recurse") {
        data.kv.retain(|k, _| !k.starts_with(key));
        data.index += 1;
        return reply(200, "true");
    }
    if let Some(cas) = request.param("cas").and_then(|c| c.parse::<u64>().ok()) {
        let current = data.kv.get(key).map(|e| e.modify_index).unwrap_or(0);
        if current != cas {
            return reply(200, "false");
        }
    }
    data.kv.remove(key);
    data.index += 1;
    reply(200, "true")
}

fn put(data: &mut Data, path: &str, request: &Request) -> Reply {
    if let Some(key) = path.strip_prefix("/v1/kv/") {
        let flags = request
            .param("flags")
            .and_then(|f| f.parse().ok())
            .unwrap_or(0);
        let current = data.kv.get(key).map(|e| (e.create_index, e.modify_index));
        if let Some(cas) = request.param("cas").and_then(|c| c.parse::<u64>().ok()) {
            let ok = match current {
                None => cas == 0,
                Some((_, modify)) => modify == cas,
            };
            if !ok {
                return reply(200, "false");
            }
        }
        data.index += 1;
        let index = data.index;
        data.kv.insert(
            key.to_string(),
            Entry {
                value: Some(request.body.clone()),
                flags,
                create_index: current.map(|(c, _)| c).unwrap_or(index),
                modify_index: index,
            },
        );
        return reply(200, "true");
    }
    if path == "/v1/agent/service/register" {
        return register(data, request);
    }
    if let Some(id) = path.strip_prefix("/v1/agent/service/deregister/") {
        if data.services.remove(id).is_none() {
            return reply(
                404,
                format!(
                    "Unknown service ID {id:?}. Ensure that the service ID is passed, not the service name."
                ),
            );
        }
        data.checks.retain(|_, c| c.service_id != id);
        data.index += 1;
        return reply(200, "");
    }
    if let Some(id) = path.strip_prefix("/v1/agent/check/update/") {
        let Ok(body) = serde_json::from_slice::<serde_json::Value>(&request.body) else {
            return reply(400, "Request decode failed");
        };
        let status = body
            .get("Status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if !matches!(status, "passing" | "warning" | "critical") {
            return reply(400, "Invalid check status");
        }
        let Some(check) = data.checks.get_mut(id) else {
            return reply(404, format!("Unknown check ID {id:?}"));
        };
        if !check.ttl {
            return reply(500, format!("CheckID {id:?} does not have associated TTL"));
        }
        check.status = status.to_string();
        check.output = body
            .get("Output")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        data.index += 1;
        return reply(200, "");
    }
    reply(404, "unknown endpoint")
}

fn register(data: &mut Data, request: &Request) -> Reply {
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&request.body) else {
        return reply(400, "Request decode failed");
    };
    let text = |v: Option<&serde_json::Value>| {
        v.and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let name = text(body.get("Name"));
    if name.is_empty() {
        return reply(400, "Missing service name");
    }
    let id = body
        .get("ID")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| name.clone());
    let service = Service {
        id: id.clone(),
        name,
        tags: body
            .get("Tags")
            .and_then(serde_json::Value::as_array)
            .map(|t| {
                t.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        address: text(body.get("Address")),
        port: body
            .get("Port")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or(0),
        meta: body
            .get("Meta")
            .and_then(serde_json::Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                    .collect()
            })
            .unwrap_or_default(),
    };
    let checks = body
        .get("Checks")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    data.checks.retain(|_, c| c.service_id != id);
    let several = checks.len() > 1;
    for (i, check) in checks.iter().enumerate() {
        let check_id = check
            .get("CheckID")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| {
                if several {
                    format!("service:{id}:{}", i + 1)
                } else {
                    format!("service:{id}")
                }
            });
        let ttl = check.get("TTL").is_some();
        if !ttl && check.get("HTTP").is_none() && check.get("TCP").is_none() {
            return reply(400, "Invalid check: TTL, HTTP or TCP must be set");
        }
        if !ttl && check.get("Interval").is_none() {
            return reply(400, "Invalid check: Interval must be > 0");
        }
        data.checks.insert(
            check_id.clone(),
            Check {
                id: check_id,
                name: text(check.get("Name")),
                service_id: id.clone(),
                status: check
                    .get("Status")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("critical")
                    .to_string(),
                output: String::new(),
                ttl,
            },
        );
    }
    data.services.insert(id, service);
    data.index += 1;
    reply(200, "")
}
