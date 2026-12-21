//! Which responses get compressed, and with what.

use axum::body::{Body, HttpBody};
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use oxiarc_http::ContentCoding;

use super::body::EncodingStream;
use super::config::CompressionConfig;

/// Codings this server produces, in its order of preference (used only to
/// break ties between equally weighted client choices).
const AVAILABLE: [ContentCoding; 2] = [ContentCoding::Gzip, ContentCoding::Deflate];

/// What the compression decision needs to know about the request, captured
/// before the request is handed on.
#[derive(Debug, Clone)]
pub(crate) struct RequestInfo {
    is_head: bool,
    /// All `Accept-Encoding` field lines joined with `", "` (RFC 9110 §5.3),
    /// or `None` when the header is absent. A value that is not visible
    /// ASCII is treated as an empty header: no coding.
    accept_encoding: Option<String>,
}

impl RequestInfo {
    pub(crate) fn from_request<B>(req: &Request<B>) -> Self {
        Self {
            is_head: req.method() == Method::HEAD,
            accept_encoding: accept_encoding_value(req.headers()),
        }
    }
}

fn accept_encoding_value(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(header::ACCEPT_ENCODING).iter().peekable();
    values.peek()?;
    let mut joined = String::new();
    for value in values {
        let Ok(text) = value.to_str() else {
            return Some(String::new());
        };
        if !joined.is_empty() {
            joined.push_str(", ");
        }
        joined.push_str(text);
    }
    Some(joined)
}

/// Pick the coding for this request: `None` means identity.
fn choose_coding(accept_encoding: Option<&str>) -> Option<ContentCoding> {
    // No header: RFC 9110 would allow any coding, but clients that can
    // decode always say so, so the absence is answered with identity.
    let raw = accept_encoding?;
    // oxiarc-http 0.4.2's `negotiate` has one path that ignores an explicit
    // `q=0`: when identity is refused and no wildcard is present it falls
    // back to the first entry of `available`, even one the client refused
    // (`gzip;q=0, identity;q=0` yields gzip). Codings the client refused
    // are therefore never offered to it in the first place.
    let entries = oxiarc_http::parse_accept_encoding(raw).unwrap_or_default();
    let offered: Vec<ContentCoding> = AVAILABLE
        .iter()
        .filter(|coding| !explicitly_refused(&entries, coding))
        .cloned()
        .collect();
    // `Err(NotAcceptable)` (identity and every offered coding refused) is
    // answered with identity too: RFC 9110 §12.5.3 lets a server disregard
    // the header rather than fail the request.
    oxiarc_http::negotiate(Some(raw), &offered).ok().flatten()
}

/// Whether the client named `coding` and gave it no acceptable weight (with
/// duplicates, the highest weight counts, as in `negotiate`).
fn explicitly_refused(entries: &[oxiarc_http::AcceptEntry], coding: &ContentCoding) -> bool {
    let mut named = false;
    for entry in entries {
        if entry.coding.as_ref() == Some(coding) {
            if entry.qvalue.is_acceptable() {
                return false;
            }
            named = true;
        }
    }
    named
}

/// Whether a response with this status, these headers and this media type
/// could ever be sent compressed (independently of this request).
fn is_candidate(status: StatusCode, headers: &HeaderMap) -> bool {
    if status.is_informational()
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::PARTIAL_CONTENT
    {
        return false;
    }
    if headers.contains_key(header::CONTENT_ENCODING) || headers.contains_key(header::CONTENT_RANGE)
    {
        return false;
    }
    if has_no_transform(headers) {
        return false;
    }
    match headers.get(header::CONTENT_TYPE) {
        None => true,
        Some(value) => match value.to_str() {
            Ok(text) => is_compressible_media_type(text),
            Err(_) => false,
        },
    }
}

fn has_no_transform(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|directive| directive.trim().eq_ignore_ascii_case("no-transform"))
}

/// Media types that are already compressed, binary, or must stay unbuffered.
fn is_compressible_media_type(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if essence == "text/event-stream" || essence.starts_with("application/grpc") {
        return false;
    }
    if essence.starts_with("image/") {
        return essence == "image/svg+xml";
    }
    if essence.starts_with("audio/") || essence.starts_with("video/") {
        return false;
    }
    if essence.ends_with("+zip")
        || essence.starts_with("application/vnd.openxmlformats-officedocument.")
        || essence.starts_with("application/vnd.oasis.opendocument.")
    {
        return false;
    }
    !matches!(
        essence.as_str(),
        "font/woff"
            | "font/woff2"
            | "application/zip"
            | "application/gzip"
            | "application/x-gzip"
            | "application/zstd"
            | "application/x-zstd"
            | "application/x-bzip"
            | "application/x-bzip2"
            | "application/x-xz"
            | "application/x-lzip"
            | "application/x-lzma"
            | "application/x-compress"
            | "application/x-7z-compressed"
            | "application/x-rar-compressed"
            | "application/vnd.rar"
            | "application/java-archive"
            | "application/pdf"
            | "application/octet-stream"
    )
}

/// Append `Accept-Encoding` to `Vary` unless it (or `*`) is already there.
fn add_vary(headers: &mut HeaderMap) {
    let present = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|t| t == "*" || t.eq_ignore_ascii_case("accept-encoding"));
    if !present {
        headers.append(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
}

/// The body size, when it is known exactly.
fn known_size(headers: &HeaderMap, body: &Body) -> Option<u64> {
    announced_size(headers).or_else(|| body.size_hint().exact())
}

/// The size a `Content-Length` header announces (for HEAD and 304, whose
/// own body is empty and says nothing about the representation).
fn announced_size(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
}

/// An empty body whose size hint is not exact, so that no layer or server
/// derives a `Content-Length` from it.
fn empty_unsized_body() -> Body {
    Body::from_stream(futures::stream::empty::<
        Result<axum::body::Bytes, std::convert::Infallible>,
    >())
}

/// A strong validator names the identity bytes; the encoded bytes need a
/// weak one (RFC 9110 §8.8.1).
fn weaken_etag(headers: &mut HeaderMap) {
    let Some(value) = headers.get(header::ETAG) else {
        return;
    };
    let Ok(text) = value.to_str() else {
        headers.remove(header::ETAG);
        return;
    };
    if text.starts_with("W/") {
        return;
    }
    match HeaderValue::from_str(&format!("W/{text}")) {
        Ok(weak) => {
            headers.insert(header::ETAG, weak);
        }
        Err(_) => {
            headers.remove(header::ETAG);
        }
    }
}

/// Apply the compression policy to `response`.
pub(crate) fn compress_response(
    config: &CompressionConfig,
    info: &RequestInfo,
    response: Response<Body>,
) -> Response<Body> {
    if !config.enabled || !is_candidate(response.status(), response.headers()) {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    add_vary(&mut parts.headers);

    // HEAD and 304 send no body, but their headers must be the ones the
    // GET / 200 would carry (RFC 9110 §9.3.2, §8.6, §15.4.5), so the same
    // decision is made. A HEAD response still holds the handler's body
    // when this layer runs inside the router (axum strips it later), or
    // the `Content-Length` axum derived from it when the layer wraps the
    // whole router; `known_size` reads either. A 304 never has the 200's
    // body, so only a `Content-Length` it announces counts.
    let headers_only = info.is_head || parts.status == StatusCode::NOT_MODIFIED;
    let size = if parts.status == StatusCode::NOT_MODIFIED {
        announced_size(&parts.headers)
    } else {
        known_size(&parts.headers, &body)
    };
    if let Some(size) = size
        && (size == 0 || size < config.min_size)
    {
        return Response::from_parts(parts, body);
    }
    let Some(coding) = choose_coding(info.accept_encoding.as_deref()) else {
        return Response::from_parts(parts, body);
    };
    if parts.status == StatusCode::NOT_MODIFIED {
        // Only the validator the 200 would carry. `Content-Encoding` is
        // representation metadata a 304 should not generate (RFC 9110
        // §15.4.5); a cache applying it to a stored identity body would
        // mislabel that body (RFC 9111 §3.2).
        // A 304 has no body; an unsized empty one keeps axum from adding a
        // `Content-Length: 0` that would contradict the 200's length.
        weaken_etag(&mut parts.headers);
        parts.headers.remove(header::CONTENT_LENGTH);
        return Response::from_parts(parts, empty_unsized_body());
    }
    if headers_only {
        return match HeaderValue::from_str(coding.as_str()) {
            Ok(value) => {
                parts.headers.insert(header::CONTENT_ENCODING, value);
                parts.headers.remove(header::CONTENT_LENGTH);
                parts.headers.remove(header::ACCEPT_RANGES);
                weaken_etag(&mut parts.headers);
                // An empty body without an exact size: an exact `0` would
                // make axum re-add `Content-Length: 0` after this layer.
                Response::from_parts(parts, empty_unsized_body())
            }
            Err(_) => Response::from_parts(parts, body),
        };
    }
    let stream = match EncodingStream::new(body.into_data_stream(), &coding, config.level) {
        Ok(stream) => stream,
        Err(e) => {
            // Only reachable if the codec set of oxiarc-http changes; the
            // body has been consumed, so answer with a server error rather
            // than a body that does not match its headers.
            tracing::error!(error = %e, coding = %coding, "response encoder could not be built");
            let mut failed = Response::new(Body::empty());
            *failed.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            return failed;
        }
    };
    match HeaderValue::from_str(coding.as_str()) {
        Ok(value) => {
            parts.headers.insert(header::CONTENT_ENCODING, value);
        }
        Err(_) => {
            let mut failed = Response::new(Body::empty());
            *failed.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            return failed;
        }
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::ACCEPT_RANGES);
    weaken_etag(&mut parts.headers);
    Response::from_parts(parts, Body::from_stream(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_types() {
        for ok in [
            "application/json",
            "application/json; charset=utf-8",
            "text/html",
            "TEXT/PLAIN",
            "image/svg+xml",
            "application/x-ndjson",
            "application/xml",
        ] {
            assert!(is_compressible_media_type(ok), "{ok}");
        }
        for no in [
            "text/event-stream",
            "text/event-stream; charset=utf-8",
            "image/png",
            "IMAGE/JPEG",
            "video/mp4",
            "audio/ogg",
            "application/zip",
            "application/gzip",
            "application/epub+zip",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/pdf",
            "application/grpc+proto",
            "font/woff2",
            "application/octet-stream",
        ] {
            assert!(!is_compressible_media_type(no), "{no}");
        }
    }

    #[test]
    fn statuses() {
        let headers = HeaderMap::new();
        assert!(is_candidate(StatusCode::OK, &headers));
        assert!(is_candidate(StatusCode::NOT_FOUND, &headers));
        assert!(is_candidate(StatusCode::NOT_MODIFIED, &headers));
        assert!(!is_candidate(StatusCode::SWITCHING_PROTOCOLS, &headers));
        assert!(!is_candidate(StatusCode::NO_CONTENT, &headers));
        assert!(!is_candidate(StatusCode::PARTIAL_CONTENT, &headers));
    }

    #[test]
    fn no_transform_and_existing_encoding_are_respected() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, No-Transform"),
        );
        assert!(!is_candidate(StatusCode::OK, &headers));
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert!(!is_candidate(StatusCode::OK, &headers));
    }

    #[test]
    fn accept_encoding_lines_are_joined() {
        let mut headers = HeaderMap::new();
        assert_eq!(accept_encoding_value(&headers), None);
        headers.append(header::ACCEPT_ENCODING, HeaderValue::from_static("br"));
        headers.append(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("deflate;q=0.5"),
        );
        let joined = accept_encoding_value(&headers);
        assert_eq!(joined.as_deref(), Some("br, deflate;q=0.5"));
        assert_eq!(
            choose_coding(joined.as_deref()),
            Some(ContentCoding::Deflate)
        );
        assert_eq!(choose_coding(None), None);
    }

    #[test]
    fn refused_codings_are_never_chosen() {
        for (accept, expected) in [
            ("gzip;q=0, identity;q=0", Some(ContentCoding::Deflate)),
            ("deflate;q=0, identity;q=0", Some(ContentCoding::Gzip)),
            ("gzip;q=0, deflate;q=0, identity;q=0", None),
            ("gzip;q=0, gzip;q=0.5", Some(ContentCoding::Gzip)),
            ("br, identity;q=0", Some(ContentCoding::Gzip)),
        ] {
            assert_eq!(choose_coding(Some(accept)), expected, "{accept}");
        }
    }

    #[test]
    fn vary_is_appended_once() {
        let mut headers = HeaderMap::new();
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
        add_vary(&mut headers);
        add_vary(&mut headers);
        let all: Vec<_> = headers.get_all(header::VARY).iter().collect();
        assert_eq!(all.len(), 2);
        let mut star = HeaderMap::new();
        star.insert(header::VARY, HeaderValue::from_static("*"));
        add_vary(&mut star);
        assert_eq!(star.get_all(header::VARY).iter().count(), 1);
    }

    #[test]
    fn etags() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ETAG, HeaderValue::from_static("\"abc\""));
        weaken_etag(&mut headers);
        assert_eq!(
            headers.get(header::ETAG),
            Some(&HeaderValue::from_static("W/\"abc\""))
        );
        weaken_etag(&mut headers);
        assert_eq!(
            headers.get(header::ETAG),
            Some(&HeaderValue::from_static("W/\"abc\""))
        );
    }
}
