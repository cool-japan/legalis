//! Canonicalization rules of AWS Signature Version 4: URI encoding,
//! canonical path, query string and headers, and the UTC timestamp format.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::NetError;

/// RFC 3986 percent-encoding as SigV4 requires: every byte except
/// `A-Z a-z 0-9 - _ . ~` becomes `%XX` (upper-case hex); `/` is kept when
/// `keep_slash` is set.
pub(crate) fn uri_encode(input: &[u8], keep_slash: bool) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for &byte in input {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved || (keep_slash && byte == b'/') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    char::from(if nibble < 10 {
        b'0' + nibble
    } else {
        b'A' + nibble - 10
    })
}

/// Decode `%XX` escapes; other bytes (including `+`) are kept as they are.
pub(crate) fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (
                bytes.get(i + 1).copied().and_then(hex_value),
                bytes.get(i + 2).copied().and_then(hex_value),
            )
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// RFC 3986 dot-segment removal plus collapsing of empty segments
/// (`//a//` becomes `/a/`), keeping a trailing slash. This is the path
/// normalization SigV4 applies for every service except S3.
pub(crate) fn normalize_path(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    let trailing = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut out = String::with_capacity(path.len());
    for segment in &segments {
        out.push('/');
        out.push_str(segment);
    }
    if out.is_empty() || trailing {
        out.push('/');
    }
    out
}

/// The canonical URI of `wire_path` (the path as sent, already
/// percent-encoded). With `double_encode` (every service except S3) the
/// path is normalized ([`normalize_path`]) and encoded once more;
/// otherwise (S3) it is not normalized and each segment is decoded and
/// encoded exactly once.
pub(crate) fn canonical_uri(wire_path: &str, double_encode: bool) -> String {
    if wire_path.is_empty() {
        return "/".to_string();
    }
    if double_encode {
        uri_encode(normalize_path(wire_path).as_bytes(), true)
    } else {
        wire_path
            .split('/')
            .map(|segment| uri_encode(&percent_decode(segment), false))
            .collect::<Vec<_>>()
            .join("/")
    }
}

/// Decoded `(name, value)` pairs of a raw query string.
pub(crate) fn query_pairs(raw_query: Option<&str>) -> Vec<(Vec<u8>, Vec<u8>)> {
    raw_query
        .unwrap_or("")
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) => (percent_decode(name), percent_decode(value)),
            None => (percent_decode(pair), Vec::new()),
        })
        .collect()
}

/// The canonical query string: names and values URI-encoded, sorted by
/// encoded name then value, empty values written as `name=`.
pub(crate) fn canonical_query(pairs: &[(Vec<u8>, Vec<u8>)]) -> String {
    let mut encoded: Vec<(String, String)> = pairs
        .iter()
        .map(|(n, v)| (uri_encode(n, false), uri_encode(v, false)))
        .collect();
    encoded.sort();
    encoded
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// A header value as SigV4 canonicalizes it: trimmed, runs of spaces
/// collapsed to one.
pub(crate) fn canonical_header_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `(YYYYMMDD, YYYYMMDD'T'HHMMSS'Z')` for `time` in UTC.
///
/// # Errors
///
/// [`NetError::InvalidRequest`] for times before 1970.
pub(crate) fn amz_date(time: SystemTime) -> Result<(String, String), NetError> {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| NetError::invalid_request("SigV4 signing time is before 1970"))?
        .as_secs();
    let days = i64::try_from(secs / 86_400)
        .map_err(|_| NetError::invalid_request("SigV4 signing time is out of range"))?;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let date = format!("{year:04}{month:02}{day:02}");
    let stamp = format!(
        "{date}T{:02}{:02}{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    );
    Ok((date, stamp))
}

/// Proleptic Gregorian date of a day count since 1970-01-01 (Howard
/// Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn encoding_rules() {
        assert_eq!(uri_encode(b"a b/c~d*e+f", true), "a%20b/c~d%2Ae%2Bf");
        assert_eq!(uri_encode(b"a/b", false), "a%2Fb");
        assert_eq!(uri_encode("ሴ".as_bytes(), false), "%E1%88%B4");
    }

    #[test]
    fn canonical_paths() {
        assert_eq!(canonical_uri("", true), "/");
        assert_eq!(canonical_uri("/", true), "/");
        assert_eq!(canonical_uri("/%E1%88%B4", false), "/%E1%88%B4");
        assert_eq!(canonical_uri("/%E1%88%B4", true), "/%25E1%2588%25B4");
        assert_eq!(canonical_uri("/a%20b/c", false), "/a%20b/c");
        assert_eq!(canonical_uri("//a//", false), "//a//");
        assert_eq!(canonical_uri("//a//", true), "/a/");
    }

    #[test]
    fn path_normalization() {
        for (input, expected) in [
            ("/", "/"),
            ("//", "/"),
            ("//example//", "/example/"),
            ("/./example", "/example"),
            ("/example/..", "/"),
            ("/a/b/../c", "/a/c"),
            ("/a/./", "/a/"),
            ("/a/.", "/a/"),
            ("/../..", "/"),
            ("/a", "/a"),
        ] {
            assert_eq!(normalize_path(input), expected, "{input}");
        }
    }

    #[test]
    fn query_sorting_and_empty_values() {
        let pairs = query_pairs(Some("b=2&a=&c&A=x%2Fy"));
        assert_eq!(canonical_query(&pairs), "A=x%2Fy&a=&b=2&c=");
    }

    #[test]
    fn header_value_trimming() {
        assert_eq!(canonical_header_value("  \"a   b   c\" "), "\"a b c\"");
    }

    #[test]
    fn dates() -> Result<(), NetError> {
        let t = UNIX_EPOCH + Duration::from_secs(1_440_938_160);
        assert_eq!(
            amz_date(t)?,
            ("20150830".to_string(), "20150830T123600Z".to_string())
        );
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(amz_date(leap)?.0, "20000229");
        Ok(())
    }
}
