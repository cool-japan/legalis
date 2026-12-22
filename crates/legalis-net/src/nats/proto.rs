//! The NATS client protocol: server operations (`INFO`, `MSG`, `HMSG`,
//! `PING`, `PONG`, `+OK`, `-ERR`), client operations, subject validation
//! and the server's `INFO` document.

use serde::Deserialize;

use super::headers::Headers;
use super::message::Message;

/// Longest control line accepted from the server (`INFO` documents with
/// many cluster URLs are the longest).
pub(crate) const MAX_CONTROL_LINE: usize = 64 * 1024;
/// Longest subject accepted from the caller.
pub(crate) const MAX_SUBJECT: usize = 1024;

/// The server's `INFO` document (the fields the client uses).
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ServerInfo {
    /// Unique server id.
    pub(crate) server_id: String,
    /// Server name.
    pub(crate) server_name: String,
    /// Server version.
    pub(crate) version: String,
    /// Largest message (headers and payload) the server accepts.
    pub(crate) max_payload: u64,
    /// Protocol version.
    pub(crate) proto: i32,
    /// Whether the server supports headers.
    pub(crate) headers: bool,
    /// Whether the server requires authentication.
    pub(crate) auth_required: bool,
    /// Whether the server requires TLS.
    pub(crate) tls_required: bool,
    /// Whether the server accepts TLS without requiring it.
    pub(crate) tls_available: bool,
    /// The nonce to sign for NKey / JWT authentication.
    pub(crate) nonce: Option<String>,
    /// Whether JetStream is enabled.
    pub(crate) jetstream: bool,
    /// Lame-duck mode: the server is about to shut down.
    pub(crate) ldm: bool,
    /// The client id the server assigned.
    pub(crate) client_id: u64,
}

impl ServerInfo {
    /// The server's unique id.
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// The server's name.
    pub fn server_name(&self) -> &str {
        &self.server_name
    }

    /// The server version (`2.10.22`, ...).
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The largest message the server accepts.
    pub fn max_payload(&self) -> u64 {
        self.max_payload
    }

    /// Whether the server supports message headers.
    pub fn supports_headers(&self) -> bool {
        self.headers
    }

    /// Whether JetStream is enabled on the server.
    pub fn jetstream(&self) -> bool {
        self.jetstream
    }

    /// Whether the server announced lame-duck mode.
    pub fn lame_duck(&self) -> bool {
        self.ldm
    }
}

/// An operation received from the server.
#[derive(Debug)]
pub(crate) enum ServerOp {
    Info(Box<ServerInfo>),
    Msg { sid: u64, message: Message },
    Ping,
    Pong,
    Ok,
    Err(String),
}

/// A read buffer with a moving start.
#[derive(Debug, Default)]
pub(crate) struct InBuf {
    data: Vec<u8>,
    start: usize,
}

impl InBuf {
    pub(crate) fn chunk(&self) -> &[u8] {
        self.data.get(self.start..).unwrap_or_default()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.chunk().is_empty()
    }

    pub(crate) fn consume(&mut self, n: usize) {
        self.start = (self.start + n).min(self.data.len());
        if self.start == self.data.len() {
            self.data.clear();
            self.start = 0;
        }
    }

    pub(crate) fn extend(&mut self, bytes: &[u8]) {
        if self.start > 0 && self.start >= self.data.len() / 2 {
            self.data.drain(..self.start);
            self.start = 0;
        }
        self.data.extend_from_slice(bytes);
    }
}

fn find_crlf(data: &[u8]) -> Option<usize> {
    data.windows(2).position(|w| w == b"\r\n")
}

fn number<T: std::str::FromStr>(text: &str, what: &str) -> Result<T, String> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("malformed {what}"));
    }
    text.parse().map_err(|_| format!("malformed {what}"))
}

/// Parse one server operation from the start of `data`: the operation and
/// the bytes it used, `Ok(None)` if incomplete. `max_payload` bounds
/// message sizes.
pub(crate) fn parse_op(
    data: &[u8],
    max_payload: usize,
) -> Result<Option<(ServerOp, usize)>, String> {
    let Some(end) = find_crlf(data) else {
        if data.len() > MAX_CONTROL_LINE {
            return Err(format!("control line longer than {MAX_CONTROL_LINE} bytes"));
        }
        return Ok(None);
    };
    if end > MAX_CONTROL_LINE {
        return Err(format!("control line longer than {MAX_CONTROL_LINE} bytes"));
    }
    let line = std::str::from_utf8(&data[..end]).map_err(|_| "control line is not UTF-8")?;
    let after = end + 2;
    let (verb, rest) = match line.find([' ', '\t']) {
        Some(at) => (&line[..at], line[at..].trim_start_matches([' ', '\t'])),
        None => (line, ""),
    };
    let op = match verb.to_ascii_uppercase().as_str() {
        "PING" if rest.is_empty() => ServerOp::Ping,
        "PONG" if rest.is_empty() => ServerOp::Pong,
        "+OK" if rest.is_empty() => ServerOp::Ok,
        "-ERR" => ServerOp::Err(rest.trim().trim_matches('\'').to_string()),
        "INFO" => {
            let info: ServerInfo =
                serde_json::from_str(rest).map_err(|e| format!("malformed INFO: {e}"))?;
            ServerOp::Info(Box::new(info))
        }
        "MSG" | "HMSG" => {
            let headers = verb.eq_ignore_ascii_case("HMSG");
            let args: Vec<&str> = rest.split([' ', '\t']).filter(|a| !a.is_empty()).collect();
            let (subject, sid, reply, header_len, total) = match (headers, args.as_slice()) {
                (false, [s, sid, n]) => (*s, *sid, None, 0, *n),
                (false, [s, sid, r, n]) => (*s, *sid, Some(*r), 0, *n),
                (true, [s, sid, h, n]) => (*s, *sid, None, number(h, "header size")?, *n),
                (true, [s, sid, r, h, n]) => (*s, *sid, Some(*r), number(h, "header size")?, *n),
                _ => return Err(format!("malformed {verb} arguments")),
            };
            let total: usize = number(total, "message size")?;
            if header_len > total {
                return Err("header size larger than the message".into());
            }
            if total > max_payload {
                return Err(format!(
                    "message of {total} bytes exceeds the limit of {max_payload}"
                ));
            }
            let sid: u64 = number(sid, "subscription id")?;
            let Some(stop) = after.checked_add(total).and_then(|n| n.checked_add(2)) else {
                return Err("message size overflows".into());
            };
            if data.len() < stop {
                return Ok(None);
            }
            if &data[after + total..stop] != b"\r\n" {
                return Err("message not terminated by CRLF".into());
            }
            let parsed_headers = if headers {
                Some(Headers::parse(&data[after..after + header_len])?)
            } else {
                None
            };
            let payload = data[after + header_len..after + total].to_vec();
            let message = Message::new(
                subject.to_string(),
                reply.map(str::to_string),
                parsed_headers,
                payload,
            );
            return Ok(Some((ServerOp::Msg { sid, message }, stop)));
        }
        _ => return Err(format!("unknown operation {:?}", truncate(line))),
    };
    Ok(Some((op, after)))
}

fn truncate(line: &str) -> String {
    line.chars().take(32).collect()
}

/// Check a subject for publishing (`wildcards` false) or subscribing.
pub(crate) fn check_subject(subject: &str, wildcards: bool) -> Result<(), String> {
    if subject.is_empty() || subject.len() > MAX_SUBJECT {
        return Err(format!("a subject must be 1 to {MAX_SUBJECT} bytes"));
    }
    if subject.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("a subject may not contain whitespace or control characters".into());
    }
    let tokens: Vec<&str> = subject.split('.').collect();
    for (i, token) in tokens.iter().enumerate() {
        if token.is_empty() {
            return Err(format!("empty token in subject {subject:?}"));
        }
        let wildcard = *token == "*" || *token == ">";
        if wildcard && !wildcards {
            return Err(format!("wildcards are not allowed in {subject:?}"));
        }
        if *token == ">" && i + 1 != tokens.len() {
            return Err(format!("'>' must be the last token in {subject:?}"));
        }
    }
    Ok(())
}

/// Check a queue group name.
pub(crate) fn check_queue(queue: &str) -> Result<(), String> {
    if queue.is_empty()
        || queue.len() > MAX_SUBJECT
        || queue.bytes().any(|b| b <= b' ' || b == 0x7f)
    {
        return Err("a queue group must be 1 to 1024 bytes without whitespace".into());
    }
    Ok(())
}

/// Encode `PUB` or `HPUB`.
pub(crate) fn encode_pub(
    subject: &str,
    reply: Option<&str>,
    headers: Option<&[u8]>,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(subject.len() + payload.len() + 64);
    let reply = reply.map(|r| format!(" {r}")).unwrap_or_default();
    match headers {
        Some(block) => {
            out.extend_from_slice(
                format!(
                    "HPUB {subject}{reply} {} {}\r\n",
                    block.len(),
                    block.len() + payload.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(block);
        }
        None => {
            out.extend_from_slice(format!("PUB {subject}{reply} {}\r\n", payload.len()).as_bytes());
        }
    }
    out.extend_from_slice(payload);
    out.extend_from_slice(b"\r\n");
    out
}

/// Encode `SUB`.
pub(crate) fn encode_sub(subject: &str, queue: Option<&str>, sid: u64) -> Vec<u8> {
    match queue {
        Some(q) => format!("SUB {subject} {q} {sid}\r\n").into_bytes(),
        None => format!("SUB {subject} {sid}\r\n").into_bytes(),
    }
}

/// Encode `UNSUB`.
pub(crate) fn encode_unsub(sid: u64, max: Option<u64>) -> Vec<u8> {
    match max {
        Some(n) => format!("UNSUB {sid} {n}\r\n").into_bytes(),
        None => format!("UNSUB {sid}\r\n").into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn op(data: &[u8]) -> Result<Option<(ServerOp, usize)>, String> {
        parse_op(data, 1 << 20)
    }

    #[test]
    fn server_operations() {
        assert!(matches!(op(b"PING\r\n"), Ok(Some((ServerOp::Ping, 6)))));
        assert!(matches!(op(b"pong\r\n"), Ok(Some((ServerOp::Pong, 6)))));
        assert!(matches!(op(b"+OK\r\n"), Ok(Some((ServerOp::Ok, 5)))));
        match op(b"-ERR 'Authorization Violation'\r\n") {
            Ok(Some((ServerOp::Err(m), _))) => assert_eq!(m, "Authorization Violation"),
            other => panic!("{other:?}"),
        }
        match op(b"INFO {\"server_id\":\"x\",\"max_payload\":1048576,\"headers\":true,\"nonce\":\"n\",\"unknown\":[1]}\r\n") {
            Ok(Some((ServerOp::Info(info), _))) => {
                assert_eq!(info.max_payload(), 1_048_576);
                assert!(info.supports_headers());
                assert_eq!(info.nonce.as_deref(), Some("n"));
            }
            other => panic!("{other:?}"),
        }
        match op(b"MSG a.b 7 _INBOX.1 5\r\nhello\r\nPING\r\n") {
            Ok(Some((ServerOp::Msg { sid, message }, used))) => {
                assert_eq!((sid, used), (7, 29));
                assert_eq!(message.subject(), "a.b");
                assert_eq!(message.reply(), Some("_INBOX.1"));
                assert_eq!(message.payload(), b"hello");
            }
            other => panic!("{other:?}"),
        }
        let hmsg = b"HMSG a 1 18 20\r\nNATS/1.0\r\nK: v\r\n\r\nhi\r\n";
        match op(hmsg) {
            Ok(Some((ServerOp::Msg { message, .. }, used))) => {
                assert_eq!(used, hmsg.len());
                assert_eq!(message.headers().and_then(|h| h.get("k")), Some("v"));
                assert_eq!(message.payload(), b"hi");
            }
            other => panic!("{other:?}"),
        }
        match op(b"HMSG _INBOX.x 2 16 16\r\nNATS/1.0 503\r\n\r\n\r\n") {
            Ok(Some((ServerOp::Msg { message, .. }, _))) => {
                assert_eq!(message.status(), Some(503));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(op(b"MSG a 1 5\r\nhel"), Ok(None)));
        assert!(op(b"MSG a 1 5\r\nhelloXX").is_err());
        assert!(op(b"MSG a 1 99999999999\r\n").is_err());
        assert!(op(b"MSG a x 1\r\na\r\n").is_err());
        assert!(op(b"HMSG a 1 9 5\r\n").is_err());
        assert!(op(b"WHAT\r\n").is_err());
        assert!(op(b"PING extra\r\n").is_err());
    }

    #[test]
    fn subjects() {
        assert!(check_subject("a.b.c", false).is_ok());
        assert!(check_subject("a.*.c", true).is_ok());
        assert!(check_subject("a.>", true).is_ok());
        assert!(check_subject("a.*", false).is_err());
        assert!(check_subject("a.>.b", true).is_err());
        assert!(check_subject("a..b", true).is_err());
        assert!(check_subject("a b", true).is_err());
        assert!(check_subject("a\r\nPUB x 1", false).is_err());
        assert!(check_subject("", true).is_err());
        assert!(check_queue("workers").is_ok());
        assert!(check_queue("a b").is_err());
    }

    #[test]
    fn client_operations() {
        assert_eq!(encode_pub("a", None, None, b"x"), b"PUB a 1\r\nx\r\n");
        assert_eq!(
            encode_pub("a", Some("r"), Some(b"NATS/1.0\r\n\r\n"), b"xy"),
            b"HPUB a r 12 14\r\nNATS/1.0\r\n\r\nxy\r\n"
        );
        assert_eq!(encode_sub("a.*", Some("q"), 3), b"SUB a.* q 3\r\n");
        assert_eq!(encode_unsub(3, Some(1)), b"UNSUB 3 1\r\n");
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
            let _ = parse_op(&data, 1024);
        }

        #[test]
        fn arbitrary_control_lines_never_panic(line in "(MSG|HMSG|INFO|-ERR|PING) [ -~]{0,60}\r\n[ -~]{0,40}") {
            let _ = parse_op(line.as_bytes(), 1024);
        }
    }
}
