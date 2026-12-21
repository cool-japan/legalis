//! `application/x-www-form-urlencoded` (WHATWG URL Standard §5), used for
//! token requests, authorization URLs and `client_secret_basic`
//! (RFC 6749 §2.3.1 form-encodes the client id and secret before Base64).

/// Encode one component: ASCII alphanumerics and `*-._` stay, space
/// becomes `+`, every other byte is `%XX`.
pub(crate) fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Encode name/value pairs as `a=b&c=d`.
pub(crate) fn encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", encode_component(name), encode_component(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Decode one component (`+` is space, `%XX` a byte; invalid escapes are
/// kept literally; invalid UTF-8 is replaced).
pub(crate) fn decode_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                    (Some(high), Some(low)) => {
                        out.push(high << 4 | low);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decode `a=b&c=d` into pairs (empty segments are skipped).
pub(crate) fn decode(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter(|segment| !segment.is_empty())
        .map(|segment| match segment.split_once('=') {
            Some((name, value)) => (decode_component(name), decode_component(value)),
            None => (decode_component(segment), String::new()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_matches_whatwg() {
        assert_eq!(encode_component("a b+c:d/é~"), "a+b%2Bc%3Ad%2F%C3%A9%7E");
        assert_eq!(decode_component("a+b%2Bc%3Ad%2F%C3%A9%7E"), "a b+c:d/é~");
        assert_eq!(decode_component("100%"), "100%");
        assert_eq!(decode_component("%zz"), "%zz");
        let pairs = decode(&encode(&[("x", "1 2"), ("y", "&=")]));
        assert_eq!(
            pairs,
            vec![
                ("x".to_string(), "1 2".to_string()),
                ("y".to_string(), "&=".to_string())
            ]
        );
    }
}
