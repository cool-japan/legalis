//! Text-protocol framing: key validation, command lines and replies.

use tokio::io::{AsyncBufRead, AsyncReadExt};

use super::error::MemcachedError;
use super::types::Item;
use crate::error::{NetError, TransportKind};
use crate::stream::{read_line, transport};

/// Longest key the protocol allows.
pub const MAX_KEY_LENGTH: usize = 250;
/// Longest reply line accepted (a `VALUE` line is at most ~320 bytes).
const MAX_REPLY_LINE: usize = 8192;
/// Most bytes reserved for a value before its bytes arrive.
const PREALLOCATE: usize = 64 * 1024;

/// Check a key: 1 to 250 bytes, no whitespace or control characters, so
/// it can never end the command line or add arguments.
pub(crate) fn validate_key(key: &str) -> Result<(), NetError> {
    let reason = if key.is_empty() {
        Some("the key is empty".to_string())
    } else if key.len() > MAX_KEY_LENGTH {
        Some(format!("the key is longer than {MAX_KEY_LENGTH} bytes"))
    } else if key.bytes().any(|b| b <= b' ' || b == 0x7f) {
        Some("the key contains whitespace or a control character".to_string())
    } else if key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        Some("the key contains Unicode whitespace or a control character".to_string())
    } else {
        None
    };
    match reason {
        Some(reason) => Err(MemcachedError::InvalidKey { reason }.into()),
        None => Ok(()),
    }
}

/// The error a reply line reports, if it is one of the protocol's error
/// lines.
pub(crate) fn error_line(line: &str) -> Option<NetError> {
    if line == "ERROR" {
        return Some(MemcachedError::UnknownCommand.into());
    }
    if let Some(message) = line.strip_prefix("CLIENT_ERROR") {
        let message = message.trim().to_string();
        if message == "unauthenticated" {
            return Some(MemcachedError::AuthenticationRequired.into());
        }
        return Some(MemcachedError::ClientError { message }.into());
    }
    if let Some(message) = line.strip_prefix("SERVER_ERROR") {
        return Some(
            MemcachedError::ServerError {
                message: message.trim().to_string(),
            }
            .into(),
        );
    }
    None
}

/// A short, printable excerpt of a reply line for error messages.
pub(crate) fn excerpt(line: &str) -> String {
    line.chars()
        .take(80)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// Read one reply line.
pub(crate) async fn reply_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    target: &str,
) -> Result<String, NetError> {
    let line = read_line(reader, MAX_REPLY_LINE)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::InvalidData => NetError::protocol(format!(
                "memcached reply line longer than {MAX_REPLY_LINE} bytes"
            )),
            _ => transport(target, TransportKind::Io, e),
        })?
        .ok_or_else(|| {
            transport(
                target,
                TransportKind::Io,
                std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the memcached server closed the connection",
                ),
            )
        })?;
    String::from_utf8(line).map_err(|_| NetError::protocol("memcached reply line is not UTF-8"))
}

/// Read the reply to `get` / `gets`: `VALUE` blocks until `END`. Each
/// requested key may appear at most once, so the reply holds at most
/// `requested.len()` values of at most `max_value` bytes.
pub(crate) async fn read_values<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    target: &str,
    requested: &[&str],
    max_value: usize,
    with_cas: bool,
) -> Result<Vec<(String, Item)>, NetError> {
    let mut items = Vec::new();
    let mut returned: std::collections::HashSet<String> = std::collections::HashSet::new();
    loop {
        let line = reply_line(reader, target).await?;
        if line == "END" {
            return Ok(items);
        }
        if let Some(err) = error_line(&line) {
            return Err(err);
        }
        let malformed =
            || NetError::protocol(format!("malformed memcached reply {:?}", excerpt(&line)));
        let mut parts = line.split(' ');
        if parts.next() != Some("VALUE") {
            return Err(malformed());
        }
        let key = parts.next().ok_or_else(malformed)?;
        if !requested.contains(&key) {
            return Err(NetError::protocol(
                "the memcached server returned a key that was not requested",
            ));
        }
        if !returned.insert(key.to_string()) {
            return Err(NetError::protocol(
                "the memcached server returned the same key more than once",
            ));
        }
        let flags: u32 = parts
            .next()
            .and_then(|f| f.parse().ok())
            .ok_or_else(malformed)?;
        let len: usize = parts
            .next()
            .and_then(|b| b.parse().ok())
            .ok_or_else(malformed)?;
        let cas = match parts.next() {
            Some(token) => Some(token.parse::<u64>().map_err(|_| malformed())?),
            None => None,
        };
        if parts.next().is_some() || (with_cas && cas.is_none()) {
            return Err(malformed());
        }
        if len > max_value {
            return Err(NetError::protocol(format!(
                "the memcached server announced a value of {len} bytes, above the limit of \
                 {max_value} bytes"
            )));
        }
        let block = len.checked_add(2).ok_or_else(|| {
            NetError::protocol("the memcached server announced a value length that overflows")
        })?;
        // Grow with the bytes that arrive rather than allocating what the
        // server announced up front.
        let mut data = Vec::with_capacity(block.min(PREALLOCATE));
        let wanted = u64::try_from(block).unwrap_or(u64::MAX);
        (&mut *reader)
            .take(wanted)
            .read_to_end(&mut data)
            .await
            .map_err(|e| transport(target, TransportKind::Io, e))?;
        if data.len() < block {
            return Err(transport(
                target,
                TransportKind::Io,
                std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the memcached server closed the connection inside a value",
                ),
            ));
        }
        if !data.ends_with(b"\r\n") {
            return Err(NetError::protocol(
                "memcached data block is not terminated by CRLF",
            ));
        }
        data.truncate(len);
        items.push((
            key.to_string(),
            Item {
                value: data,
                flags,
                cas,
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_rules() {
        assert!(validate_key("user:42:profile").is_ok());
        assert!(validate_key("ключ").is_ok());
        for bad in [
            "",
            "a b",
            "a\r\nb",
            "a\tb",
            "\u{7f}",
            "a\u{a0}b",
            "a\u{2028}b",
        ] {
            assert!(validate_key(bad).is_err(), "{bad:?}");
        }
        assert!(validate_key(&"k".repeat(250)).is_ok());
        assert!(validate_key(&"k".repeat(251)).is_err());
    }

    #[test]
    fn error_lines() {
        assert!(matches!(error_line("ERROR"), Some(NetError::Memcached(_))));
        assert!(error_line("STORED").is_none());
        let Some(NetError::Memcached(err)) = error_line("CLIENT_ERROR unauthenticated") else {
            panic!("expected an error");
        };
        assert!(err.is_auth_failure());
    }

    /// With no value limit (`max_value_size(usize::MAX)`), a server that
    /// announces a value of `usize::MAX` bytes must get a typed error, not
    /// an arithmetic overflow while sizing the data block.
    #[tokio::test]
    async fn regression_an_announced_length_near_usize_max_is_refused() {
        let line = format!("VALUE k 0 {}\r\nx\r\nEND\r\n", usize::MAX);
        let joined = tokio::spawn(async move {
            let mut input = line.as_bytes();
            read_values(&mut input, "t", &["k"], usize::MAX, false)
                .await
                .map(|_| ())
        })
        .await;
        assert!(
            matches!(joined, Ok(Err(NetError::Protocol { .. }))),
            "{joined:?}"
        );
    }

    #[tokio::test]
    async fn values_are_binary_safe_and_bounded() {
        let mut input: &[u8] = b"VALUE k 3 5 9\r\na\r\nb\0\r\nEND\r\n";
        let items = read_values(&mut input, "t", &["k"], 16, true).await;
        assert!(items.is_ok_and(|v| v[0].1.value == b"a\r\nb\0" && v[0].1.cas == Some(9)));

        let mut big: &[u8] = b"VALUE k 0 999\r\n";
        assert!(matches!(
            read_values(&mut big, "t", &["k"], 16, false).await,
            Err(NetError::Protocol { .. })
        ));
        let mut unasked: &[u8] = b"VALUE other 0 1\r\nx\r\nEND\r\n";
        assert!(
            read_values(&mut unasked, "t", &["k"], 16, false)
                .await
                .is_err()
        );
        let mut bad_end: &[u8] = b"VALUE k 0 1\r\nxyz\r\nEND\r\n";
        assert!(
            read_values(&mut bad_end, "t", &["k"], 16, false)
                .await
                .is_err()
        );
        let mut no_cas: &[u8] = b"VALUE k 0 1\r\nx\r\nEND\r\n";
        assert!(
            read_values(&mut no_cas, "t", &["k"], 16, true)
                .await
                .is_err()
        );
    }
}
