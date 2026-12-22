//! Message headers (`NATS/1.0` blocks) and the status codes the server
//! sends in them.

/// Headers of a message: an ordered multimap of names to values, plus the
/// status line the server uses for no-responders, JetStream flow control
/// and pull-request results.
///
/// Names are matched case-insensitively by [`Headers::get`]. Names may not
/// contain whitespace, control characters or `:`, and values may not
/// contain CR or LF: both are refused when the message is sent, so a
/// header cannot inject another header or end the block early.
///
/// ```
/// use legalis_net::nats::Headers;
///
/// let mut h = Headers::new();
/// h.insert("Nats-Msg-Id", "order-42");
/// h.append("X-Tag", "a");
/// h.append("X-Tag", "b");
/// assert_eq!(h.get("nats-msg-id"), Some("order-42"));
/// assert_eq!(h.get_all("X-Tag").collect::<Vec<_>>(), ["a", "b"]);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headers {
    entries: Vec<(String, String)>,
    status: Option<u16>,
    description: Option<String>,
}

impl Headers {
    /// No headers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace every value of `name` with `value`.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        self.entries.retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
        self.entries.push((name, value.into()));
    }

    /// Add a value of `name`.
    pub fn append(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.entries.push((name.into(), value.into()));
    }

    /// The first value of `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Every value of `name`, in order.
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.entries
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Remove every value of `name`.
    pub fn remove(&mut self, name: &str) {
        self.entries.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
    }

    /// Every entry, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there is no entry and no status.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.status.is_none()
    }

    /// The status code of the `NATS/1.0` line (`503` no responders, `404`
    /// no messages, `408` request timeout, `409` conflict, `100` idle
    /// heartbeat / flow control).
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// The description after the status code.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// Check names and values for the wire.
    pub(crate) fn validate(&self) -> Result<(), String> {
        for (name, value) in &self.entries {
            if name.is_empty() || name.bytes().any(|b| b <= b' ' || b == b':' || b == 0x7f) {
                return Err(format!("invalid header name {name:?}"));
            }
            if value.bytes().any(|b| b == b'\r' || b == b'\n') {
                return Err(format!("the value of header {name:?} contains CR or LF"));
            }
        }
        Ok(())
    }

    /// The header block, `NATS/1.0` line to the empty line.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = b"NATS/1.0".to_vec();
        if let Some(status) = self.status {
            out.extend_from_slice(format!(" {status}").as_bytes());
            if let Some(description) = &self.description {
                out.push(b' ');
                out.extend_from_slice(description.as_bytes());
            }
        }
        out.extend_from_slice(b"\r\n");
        for (name, value) in &self.entries {
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        out
    }

    /// Parse a header block strictly.
    pub(crate) fn parse(block: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(block).map_err(|_| "headers are not UTF-8".to_string())?;
        let body = text
            .strip_suffix("\r\n\r\n")
            .ok_or_else(|| "header block not terminated by an empty line".to_string())?;
        let mut lines = body.split("\r\n");
        let first = lines.next().unwrap_or_default();
        let rest = first
            .strip_prefix("NATS/1.0")
            .ok_or_else(|| "header block does not start with NATS/1.0".to_string())?;
        let mut headers = Self::new();
        let rest = rest.trim_start_matches([' ', '\t']);
        if !rest.is_empty() {
            let (code, description) = match rest.split_once([' ', '\t']) {
                Some((c, d)) => (c, Some(d.trim())),
                None => (rest, None),
            };
            if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
                return Err("malformed status code".into());
            }
            headers.status = code.parse().ok();
            headers.description = description.filter(|d| !d.is_empty()).map(str::to_string);
        }
        for line in lines {
            if line.is_empty() {
                return Err("empty line inside a header block".into());
            }
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| "header line without ':'".to_string())?;
            if name.is_empty() || name.bytes().any(|b| b <= b' ' || b == 0x7f) {
                return Err("invalid header name".into());
            }
            headers.append(name, value.trim());
        }
        Ok(headers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn roundtrip_and_status() {
        let mut h = Headers::new();
        h.insert("Nats-Msg-Id", "1");
        h.append("A", "x y");
        let parsed = Headers::parse(&h.encode());
        assert_eq!(parsed, Ok(h));
        let s = Headers::parse(b"NATS/1.0 503\r\n\r\n");
        assert_eq!(s.map(|h| h.status()), Ok(Some(503)));
        let s = Headers::parse(b"NATS/1.0 408 Request Timeout\r\nNats-Pending-Messages: 1\r\n\r\n");
        let s = s.ok();
        assert_eq!(
            s.as_ref().and_then(Headers::description),
            Some("Request Timeout")
        );
        assert_eq!(
            s.as_ref().and_then(|h| h.get("nats-pending-messages")),
            Some("1")
        );
        assert!(Headers::parse(b"HTTP/1.1 200\r\n\r\n").is_err());
        assert!(Headers::parse(b"NATS/1.0\r\nnocolon\r\n\r\n").is_err());
        assert!(Headers::parse(b"NATS/1.0 5x3\r\n\r\n").is_err());
    }

    #[test]
    fn injection_is_refused() {
        let mut h = Headers::new();
        h.insert("A", "x\r\nB: y");
        assert!(h.validate().is_err());
        let mut h = Headers::new();
        h.insert("A: b", "x");
        assert!(h.validate().is_err());
    }

    proptest! {
        #[test]
        fn arbitrary_blocks_never_panic(data in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = Headers::parse(&data);
        }
    }
}
