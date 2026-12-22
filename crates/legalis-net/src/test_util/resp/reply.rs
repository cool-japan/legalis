//! Replies of the mock Redis server, encoded in RESP2 or RESP3.

/// A reply. RESP3-only kinds are rendered the way Redis renders them for a
/// RESP2 connection (maps as flat arrays, push frames as arrays); a
/// missing bulk string is `$-1` in RESP2 and `_` in RESP3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reply {
    Simple(String),
    Error(String),
    Int(i64),
    Bulk(Option<Vec<u8>>),
    Array(Vec<Reply>),
    Map(Vec<(Reply, Reply)>),
    Push(Vec<Reply>),
}

impl Reply {
    pub(super) fn ok() -> Self {
        Self::Simple("OK".into())
    }

    pub(super) fn error(text: impl Into<String>) -> Self {
        Self::Error(text.into())
    }

    pub(super) fn bulk(data: impl Into<Vec<u8>>) -> Self {
        Self::Bulk(Some(data.into()))
    }

    pub(super) fn wrong_arity(command: &str) -> Self {
        Self::Error(format!(
            "ERR wrong number of arguments for '{}' command",
            command.to_ascii_lowercase()
        ))
    }

    pub(super) fn wrong_type() -> Self {
        Self::error("WRONGTYPE Operation against a key holding the wrong kind of value")
    }

    pub(super) fn not_integer() -> Self {
        Self::error("ERR value is not an integer or out of range")
    }

    pub(super) fn syntax() -> Self {
        Self::error("ERR syntax error")
    }

    fn line(out: &mut Vec<u8>, kind: u8, text: &str) {
        out.push(kind);
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(b"\r\n");
    }

    /// Encode for a connection speaking RESP `protocol` (2 or 3).
    pub(super) fn encode(&self, protocol: u8, out: &mut Vec<u8>) {
        let resp3 = protocol >= 3;
        match self {
            Self::Simple(text) => Self::line(out, b'+', text),
            Self::Error(text) => Self::line(out, b'-', text),
            Self::Int(n) => Self::line(out, b':', &n.to_string()),
            Self::Bulk(None) if !resp3 => out.extend_from_slice(b"$-1\r\n"),
            Self::Bulk(None) => out.extend_from_slice(b"_\r\n"),
            Self::Bulk(Some(data)) => {
                Self::line(out, b'$', &data.len().to_string());
                out.extend_from_slice(data);
                out.extend_from_slice(b"\r\n");
            }
            Self::Array(items) => Self::aggregate(out, b'*', items, protocol),
            Self::Push(items) => {
                Self::aggregate(out, if resp3 { b'>' } else { b'*' }, items, protocol)
            }
            Self::Map(pairs) => {
                if resp3 {
                    Self::line(out, b'%', &pairs.len().to_string());
                } else {
                    Self::line(out, b'*', &(pairs.len() * 2).to_string());
                }
                for (k, v) in pairs {
                    k.encode(protocol, out);
                    v.encode(protocol, out);
                }
            }
        }
    }

    fn aggregate(out: &mut Vec<u8>, kind: u8, items: &[Reply], protocol: u8) {
        Self::line(out, kind, &items.len().to_string());
        for item in items {
            item.encode(protocol, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(reply: &Reply, protocol: u8) -> Vec<u8> {
        let mut out = Vec::new();
        reply.encode(protocol, &mut out);
        out
    }

    #[test]
    fn resp2_and_resp3_renderings() {
        let map = Reply::Map(vec![(Reply::bulk("a"), Reply::Int(1))]);
        assert_eq!(encoded(&map, 2), b"*2\r\n$1\r\na\r\n:1\r\n");
        assert_eq!(encoded(&map, 3), b"%1\r\n$1\r\na\r\n:1\r\n");
        assert_eq!(encoded(&Reply::Bulk(None), 2), b"$-1\r\n");
        assert_eq!(encoded(&Reply::Bulk(None), 3), b"_\r\n");
        assert_eq!(
            encoded(&Reply::Push(vec![Reply::bulk("message")]), 3),
            b">1\r\n$7\r\nmessage\r\n"
        );
        let mut out = Vec::new();
        Reply::Array(vec![
            Reply::Int(-2),
            Reply::Bulk(None),
            Reply::bulk("a\r\nb"),
            Reply::Simple("OK".into()),
            Reply::error("ERR x"),
        ])
        .encode(2, &mut out);
        assert_eq!(
            out,
            b"*5\r\n:-2\r\n$-1\r\n$4\r\na\r\nb\r\n+OK\r\n-ERR x\r\n"
        );
    }
}
