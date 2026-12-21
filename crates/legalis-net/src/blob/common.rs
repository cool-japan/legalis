//! Request helpers shared by the backends that this crate's
//! [`HttpClient`](crate::http::HttpClient) talks to directly: key encoding,
//! ranged-read answers, `HEAD` metadata and the mapping of failure answers.

use super::client::ObjectInfo;
use super::error::BlobError;
use crate::error::NetError;
use crate::http::Response;

/// Percent-encode `text` for a URL path or query value: unreserved
/// characters (RFC 3986 section 2.3) stay, and `/` stays when
/// `keep_slash`; every other byte becomes `%XX`.
pub(crate) fn encode(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            b'/' if keep_slash => out.push('/'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Size limit of answers that carry metadata rather than object bytes
/// (listings, `HEAD`, error documents, upload acknowledgements): 8 MiB.
pub(crate) const METADATA_LIMIT: u64 = 8 * 1024 * 1024;

pub(crate) fn invalid(reason: impl Into<String>) -> NetError {
    BlobError::InvalidResponse {
        reason: reason.into(),
    }
    .into()
}

/// The body of a `206 Partial Content` answer to `Range: bytes=start-...`
/// and the object's total size, after checking that `Content-Range`
/// describes exactly the bytes received starting at `start`.
pub(crate) fn partial_content(response: Response, start: u64) -> Result<(Vec<u8>, u64), NetError> {
    let range = response
        .header("content-range")
        .ok_or_else(|| invalid("206 without Content-Range"))?;
    let (span, total) = range
        .strip_prefix("bytes ")
        .and_then(|r| r.split_once('/'))
        .ok_or_else(|| invalid("unparseable Content-Range"))?;
    let (first, last) = span
        .split_once('-')
        .ok_or_else(|| invalid("unparseable Content-Range"))?;
    let parse = |s: &str| s.parse::<u64>().map_err(|_| invalid("bad Content-Range"));
    let (first, last, total) = (parse(first)?, parse(last)?, parse(total)?);
    let body = response.into_body();
    if first != start || last < first || last >= total || body.len() as u64 != last - first + 1 {
        return Err(invalid("the range answered is not the range asked"));
    }
    Ok((body, total))
}

/// Metadata from the headers of a `200` answer to `HEAD` (S3, Azure). A missing or
/// unparseable `Content-Length` is an error, never a size of 0.
#[cfg_attr(
    not(any(feature = "blob-s3", feature = "blob-azure")),
    allow(dead_code)
)]
pub(crate) fn head_info(response: &Response, key: &str) -> Result<ObjectInfo, NetError> {
    let size = response
        .header("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .ok_or_else(|| invalid("HEAD answer without a valid Content-Length"))?;
    Ok(ObjectInfo {
        key: key.to_string(),
        size,
        content_type: response.header("content-type").map(str::to_string),
        etag: response.header("etag").map(str::to_string),
        last_modified: response.header("last-modified").map(str::to_string),
    })
}

/// The error of a non-success answer: `404` is [`BlobError::NotFound`],
/// `401` / `403` [`BlobError::AccessDenied`] (with the store's error code
/// when `code` finds one in the body), anything else the typed status
/// error of the HTTP layer (status and a bounded body excerpt).
pub(crate) fn failure(
    backend: &'static str,
    response: Response,
    key: &str,
    code: impl Fn(&str) -> Option<String>,
) -> NetError {
    let status = response.status();
    match status {
        404 => BlobError::NotFound {
            key: key.to_string(),
        }
        .into(),
        401 | 403 => {
            let code = response
                .text()
                .ok()
                .and_then(|body| code(&body))
                .map(|code| super::error::scrub(&code));
            BlobError::AccessDenied {
                backend,
                reason: code.unwrap_or_else(|| format!("HTTP {status}")),
            }
            .into()
        }
        _ => response
            .error_for_status()
            .err()
            .unwrap_or_else(|| invalid(format!("unexpected HTTP {status}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Headers;

    fn response(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Response {
        let mut map = Headers::new();
        for (name, value) in headers {
            assert!(map.insert(name, value).is_ok());
        }
        Response::new(status, map, body.to_vec(), "http://store.test/k", 1)
    }

    #[test]
    fn encoding_keeps_unreserved_characters_only() {
        assert_eq!(encode("a b/c?d", true), "a%20b/c%3Fd");
        assert_eq!(encode("a b/c", false), "a%20b%2Fc");
        assert_eq!(encode("ü", false), "%C3%BC");
    }

    #[test]
    fn partial_content_must_match_the_request() {
        let ok = response(206, &[("content-range", "bytes 2-4/10")], b"cde");
        assert!(matches!(partial_content(ok, 2), Ok((ref b, 10)) if b == b"cde"));
        for (range, body) in [
            ("bytes 3-5/10", &b"cde"[..]),
            ("bytes 2-4/10", &b"cd"[..]),
            ("bytes 2-10/10", &b"cdefghijk"[..]),
            ("items 2-4/10", &b"cde"[..]),
            ("bytes 2-4/*", &b"cde"[..]),
        ] {
            let answer = response(206, &[("content-range", range)], body);
            assert!(partial_content(answer, 2).is_err(), "{range}");
        }
    }

    #[test]
    fn head_needs_a_content_length() {
        let without = response(200, &[("content-type", "text/plain")], b"");
        assert!(head_info(&without, "k").is_err());
        let with = response(200, &[("content-length", "12"), ("etag", "\"e\"")], b"");
        let info = head_info(&with, "k");
        assert!(matches!(info, Ok(ref i) if i.size() == 12 && i.etag() == Some("\"e\"")));
    }
}
