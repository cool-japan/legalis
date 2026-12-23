//! One connection of the NATS mock: the handshake, authentication, and
//! the client operations.

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use base64::Engine as _;
use legalis_crypto::external::{ExternalKeyPolicy, ExternalPublicKey, ExternalScheme};
use serde_json::{Value, json};

use super::{AuthMode, ConnEntry, IDLE_LIMIT, Shared, SubEntry, jetstream, lock, subject_matches};
use crate::nats::{check_subject, decode_public_key};
use crate::test_util::duplex::{Duplex, Pump};
use crate::test_util::io::Conn;

/// Longest control line accepted.
const MAX_CONTROL_LINE: usize = 4096 * 16;
/// The NKey prefix byte of user keys.
const PREFIX_USER: u8 = 20 << 3;

/// A client operation.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ClientOp {
    Connect(String),
    Pub {
        subject: String,
        reply: Option<String>,
        headers: Option<Vec<u8>>,
        payload: Vec<u8>,
    },
    Sub {
        subject: String,
        queue: Option<String>,
        sid: u64,
    },
    Unsub {
        sid: u64,
        max: Option<u64>,
    },
    Ping,
    Pong,
}

fn number<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Unknown Protocol Operation".into());
    }
    text.parse()
        .map_err(|_| "Unknown Protocol Operation".into())
}

/// Parse one client operation; `Err` carries the `-ERR` text.
pub(super) fn parse_client_op(
    data: &[u8],
    max_payload: usize,
) -> Result<Option<(ClientOp, usize)>, String> {
    let Some(end) = data.windows(2).position(|w| w == b"\r\n") else {
        if data.len() > MAX_CONTROL_LINE {
            return Err("Maximum Control Line Exceeded".into());
        }
        return Ok(None);
    };
    if end > MAX_CONTROL_LINE {
        return Err("Maximum Control Line Exceeded".into());
    }
    let line = std::str::from_utf8(&data[..end]).map_err(|_| "Unknown Protocol Operation")?;
    let after = end + 2;
    let (verb, rest) = match line.find([' ', '\t']) {
        Some(at) => (&line[..at], line[at..].trim_start()),
        None => (line, ""),
    };
    let args: Vec<&str> = rest.split([' ', '\t']).filter(|a| !a.is_empty()).collect();
    let op = match (verb.to_ascii_uppercase().as_str(), args.as_slice()) {
        ("CONNECT", _) => ClientOp::Connect(rest.to_string()),
        ("PING", []) => ClientOp::Ping,
        ("PONG", []) => ClientOp::Pong,
        ("SUB", [subject, sid]) => ClientOp::Sub {
            subject: (*subject).to_string(),
            queue: None,
            sid: number(sid)?,
        },
        ("SUB", [subject, queue, sid]) => ClientOp::Sub {
            subject: (*subject).to_string(),
            queue: Some((*queue).to_string()),
            sid: number(sid)?,
        },
        ("UNSUB", [sid]) => ClientOp::Unsub {
            sid: number(sid)?,
            max: None,
        },
        ("UNSUB", [sid, max]) => ClientOp::Unsub {
            sid: number(sid)?,
            max: Some(number(max)?),
        },
        ("PUB" | "HPUB", _) => {
            let hpub = verb.eq_ignore_ascii_case("HPUB");
            let (subject, reply, header_len, total) = match (hpub, args.as_slice()) {
                (false, [s, n]) => (*s, None, 0, number::<usize>(n)?),
                (false, [s, r, n]) => (*s, Some(*r), 0, number::<usize>(n)?),
                (true, [s, h, n]) => (*s, None, number::<usize>(h)?, number::<usize>(n)?),
                (true, [s, r, h, n]) => (*s, Some(*r), number::<usize>(h)?, number::<usize>(n)?),
                _ => return Err("Unknown Protocol Operation".into()),
            };
            if total > max_payload {
                return Err("Maximum Payload Violation".into());
            }
            if header_len > total {
                return Err("Processing Headers".into());
            }
            let stop = after + total + 2;
            if data.len() < stop {
                return Ok(None);
            }
            if &data[after + total..stop] != b"\r\n" {
                return Err("Unknown Protocol Operation".into());
            }
            let headers = hpub.then(|| data[after..after + header_len].to_vec());
            return Ok(Some((
                ClientOp::Pub {
                    subject: subject.to_string(),
                    reply: reply.map(str::to_string),
                    headers,
                    payload: data[after + header_len..after + total].to_vec(),
                },
                stop,
            )));
        }
        _ => return Err("Unknown Protocol Operation".into()),
    };
    Ok(Some((op, after)))
}

fn redacted(doc: &Value) -> Value {
    let mut copy = doc.clone();
    for key in ["auth_token", "pass", "sig"] {
        if let Some(value) = copy.get_mut(key) {
            *value = json!(crate::redact::REDACTED);
        }
    }
    copy
}

fn verify_signature(public_key: &str, nonce: &str, signature: &str) -> bool {
    let Some((prefix, key)) = decode_public_key(public_key) else {
        return false;
    };
    if prefix != PREFIX_USER {
        return false;
    }
    let Ok(signature) = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(signature.trim_end_matches('='))
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(signature))
    else {
        return false;
    };
    ExternalPublicKey::ed25519(&key)
        .and_then(|k| {
            k.verify(
                &ExternalKeyPolicy::default(),
                &ExternalScheme::ed25519(),
                nonce.as_bytes(),
                &signature,
            )
        })
        .is_ok()
}

fn jwt_subject(jwt: &str) -> Option<String> {
    let claims = jwt.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(claims.trim_end_matches('='))
        .ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.get("sub")?.as_str().map(str::to_string)
}

fn authenticate(shared: &Shared, doc: &Value, nonce: &str) -> bool {
    let text = |key: &str| doc.get(key).and_then(Value::as_str).unwrap_or_default();
    match &shared.auth {
        AuthMode::None => true,
        AuthMode::Token(token) => !token.is_empty() && text("auth_token") == token.as_str(),
        AuthMode::Users(users) => users
            .iter()
            .any(|(name, password)| text("user") == name && text("pass") == password.as_str()),
        AuthMode::Nkeys(keys) => {
            let nkey = text("nkey");
            keys.iter().any(|k| k == nkey) && verify_signature(nkey, nonce, text("sig"))
        }
        AuthMode::Jwt => {
            jwt_subject(text("jwt")).is_some_and(|sub| verify_signature(&sub, nonce, text("sig")))
        }
    }
}

struct Session<'a> {
    shared: &'a Shared,
    id: u64,
    nonce: String,
    connected: bool,
    no_responders: bool,
    out: Sender<Vec<u8>>,
}

enum Next {
    Continue,
    Close,
}

impl Session<'_> {
    fn send(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.out.send(bytes.into());
    }

    fn error(&self, message: &str) {
        self.send(format!("-ERR '{message}'\r\n"));
    }

    fn handle(&mut self, op: ClientOp) -> Next {
        if !self.connected && !matches!(op, ClientOp::Connect(_)) {
            self.error("Authorization Violation");
            lock(&self.shared.failures).push("operation before CONNECT".into());
            return Next::Close;
        }
        match op {
            ClientOp::Connect(text) => {
                let Ok(doc) = serde_json::from_str::<Value>(&text) else {
                    self.error("Unknown Protocol Operation");
                    return Next::Close;
                };
                lock(&self.shared.connects).push(redacted(&doc));
                if !authenticate(self.shared, &doc, &self.nonce) {
                    lock(&self.shared.failures).push("authentication refused".into());
                    self.error("Authorization Violation");
                    return Next::Close;
                }
                let flag = |key: &str, default: bool| {
                    doc.get(key).and_then(Value::as_bool).unwrap_or(default)
                };
                let headers = flag("headers", false) && self.shared.headers;
                self.no_responders = flag("no_responders", false) && headers;
                lock(&self.shared.conns).insert(
                    self.id,
                    ConnEntry {
                        outbox: self.out.clone(),
                        headers,
                        echo: flag("echo", true),
                        subs: BTreeMap::new(),
                    },
                );
                self.connected = true;
                if flag("verbose", false) {
                    self.send("+OK\r\n");
                }
            }
            ClientOp::Ping => {
                if !self.shared.ignore_pings.load(Ordering::SeqCst) {
                    self.send("PONG\r\n");
                }
            }
            ClientOp::Pong => {}
            ClientOp::Sub {
                subject,
                queue,
                sid,
            } => {
                if check_subject(&subject, true).is_err() {
                    self.error(&format!("Invalid Subject: {subject}"));
                    return Next::Continue;
                }
                if let Some(conn) = lock(&self.shared.conns).get_mut(&self.id) {
                    conn.subs.insert(
                        sid,
                        SubEntry {
                            subject,
                            queue,
                            remaining: None,
                        },
                    );
                }
            }
            ClientOp::Unsub { sid, max } => {
                if let Some(conn) = lock(&self.shared.conns).get_mut(&self.id) {
                    match max {
                        Some(n) if n > 0 => {
                            if let Some(sub) = conn.subs.get_mut(&sid) {
                                sub.remaining = Some(n);
                            }
                        }
                        _ => {
                            conn.subs.remove(&sid);
                        }
                    }
                }
            }
            ClientOp::Pub {
                subject,
                reply,
                headers,
                payload,
            } => self.publish(&subject, reply.as_deref(), headers.as_deref(), &payload),
        }
        Next::Continue
    }

    fn publish(&self, subject: &str, reply: Option<&str>, headers: Option<&[u8]>, payload: &[u8]) {
        if check_subject(subject, false).is_err() {
            self.error(&format!("Invalid Publish Subject: {subject}"));
            return;
        }
        if self
            .shared
            .deny_publish
            .iter()
            .any(|p| subject_matches(p, subject))
        {
            self.error(&format!(
                "Permissions Violation for Publish to \"{subject}\""
            ));
            return;
        }
        if headers.is_some() && !self.shared.headers {
            self.error("Headers Not Supported");
            return;
        }
        if self.shared.jetstream && subject.starts_with("$JS.") {
            jetstream::handle_api(self.shared, subject, reply, headers, payload);
            return;
        }
        lock(&self.shared.published).push((subject.to_string(), payload.to_vec()));
        let delivered = self
            .shared
            .route(Some(self.id), subject, reply, headers, payload);
        let stored = self.shared.jetstream
            && jetstream::capture(self.shared, subject, reply, headers, payload);
        if delivered == 0
            && !stored
            && self.no_responders
            && let Some(reply) = reply
        {
            self.shared.status(reply, 503, "");
        }
    }
}

/// Start TLS on `conn` and record the key-exchange group.
fn upgrade(conn: Conn, shared: &Shared, shutdown: &AtomicBool) -> Option<Conn> {
    let tls = shared.tls.clone()?;
    let mut conn = conn.into_tls(tls).ok()?;
    if conn.complete_handshake(shutdown).is_err() {
        lock(&shared.failures).push("TLS handshake failed".into());
        return None;
    }
    if let Some(group) = conn.key_exchange_group() {
        lock(&shared.tls_groups).push(format!("{group:?}"));
    }
    Some(conn)
}

/// Whether the client's first byte is a TLS handshake record.
fn client_starts_tls(conn: &Conn, shutdown: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut byte = [0_u8; 1];
    while Instant::now() < deadline && !shutdown.load(Ordering::SeqCst) {
        match conn.tcp().peek(&mut byte) {
            Ok(1) => return byte[0] == 0x16,
            Ok(_) => return false,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return false,
        }
    }
    false
}

pub(super) fn serve(tcp: TcpStream, shared: &Shared, shutdown: &AtomicBool) {
    let Ok(mut conn) = Conn::new(tcp) else {
        return;
    };
    let id = shared.next_id.fetch_add(1, Ordering::SeqCst);
    let epoch = shared.kill_epoch.load(Ordering::SeqCst);
    let tls_configured = shared.tls.is_some();
    if tls_configured && shared.tls_first {
        match upgrade(conn, shared, shutdown) {
            Some(upgraded) => conn = upgraded,
            None => return,
        }
    }
    let nonce = format!("mock-nonce-{id:016x}");
    let mut info = json!({
        "server_id": "NMOCKLEGALISNET",
        "server_name": "legalis-net-mock",
        "version": "2.10.0-mock",
        "proto": 1,
        "go": "none",
        "host": "127.0.0.1",
        "port": 0,
        "headers": shared.headers,
        "max_payload": shared.max_payload,
        "client_id": id,
        "jetstream": shared.jetstream,
    });
    if !matches!(shared.auth, AuthMode::None) {
        info["auth_required"] = json!(true);
    }
    if matches!(shared.auth, AuthMode::Nkeys(_) | AuthMode::Jwt) {
        info["nonce"] = json!(nonce);
    }
    if tls_configured {
        info["tls_available"] = json!(true);
        if !shared.tls_optional {
            info["tls_required"] = json!(true);
        }
    }
    if std::io::Write::write_all(&mut conn, format!("INFO {info}\r\n").as_bytes()).is_err() {
        return;
    }
    let _ = std::io::Write::flush(&mut conn);
    if tls_configured
        && !shared.tls_first
        && !conn.is_tls()
        && (!shared.tls_optional || client_starts_tls(&conn, shutdown))
    {
        match upgrade(conn, shared, shutdown) {
            Some(upgraded) => conn = upgraded,
            None => return,
        }
    }
    let (sender, receiver) = mpsc::channel();
    let Ok(mut duplex) = Duplex::new(conn, receiver, IDLE_LIMIT) else {
        return;
    };
    let mut session = Session {
        shared,
        id,
        nonce,
        connected: false,
        no_responders: false,
        out: sender,
    };
    let mut reset = false;
    'conn: loop {
        if shared.kill_epoch.load(Ordering::SeqCst) != epoch {
            reset = true;
            break;
        }
        loop {
            let (op, used) = match parse_client_op(duplex.input(), shared.max_payload) {
                Ok(Some(found)) => found,
                Ok(None) => break,
                Err(reason) => {
                    lock(&shared.failures).push(format!("protocol error: {reason}"));
                    session.error(&reason);
                    let _ = duplex.pump(shutdown);
                    break 'conn;
                }
            };
            duplex.consume(used);
            if matches!(session.handle(op), Next::Close) {
                let _ = duplex.pump(shutdown);
                break 'conn;
            }
        }
        if shared.jetstream {
            jetstream::tick(shared);
        }
        if duplex.pump(shutdown) == Pump::Closed {
            break;
        }
    }
    lock(&shared.conns).remove(&id);
    let conn = duplex.into_conn();
    if reset {
        conn.reset();
    } else {
        conn.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn client_operations() {
        let op = |d: &[u8]| parse_client_op(d, 1024);
        assert_eq!(op(b"PING\r\n"), Ok(Some((ClientOp::Ping, 6))));
        assert!(matches!(
            op(b"SUB a.* q 4\r\n"),
            Ok(Some((ClientOp::Sub { sid: 4, .. }, _)))
        ));
        assert!(matches!(
            op(b"UNSUB 4 1\r\n"),
            Ok(Some((
                ClientOp::Unsub {
                    sid: 4,
                    max: Some(1)
                },
                _
            )))
        ));
        match op(b"HPUB a r 12 14\r\nNATS/1.0\r\n\r\nxy\r\n") {
            Ok(Some((
                ClientOp::Pub {
                    reply,
                    headers,
                    payload,
                    ..
                },
                32,
            ))) => {
                assert_eq!(reply.as_deref(), Some("r"));
                assert_eq!(headers.as_deref(), Some(&b"NATS/1.0\r\n\r\n"[..]));
                assert_eq!(payload, b"xy");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            op(b"PUB a 2000\r\n"),
            Err("Maximum Payload Violation".into())
        );
        assert!(matches!(op(b"PUB a 3\r\nab"), Ok(None)));
        assert!(op(b"BOGUS\r\n").is_err());
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..200)) {
            let _ = parse_client_op(&data, 64);
        }
    }
}
