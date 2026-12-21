//! HEAD and 304 responses carry the same representation headers as the GET
//! they stand for (RFC 9110 §9.3.2, §8.6 and §15.4.5): when the GET would be
//! compressed, `Content-Encoding` is set, `Content-Length` and
//! `Accept-Ranges` are absent and a strong `ETag` is weakened, with no body.
//! Checked in-process and on the wire through a real `axum::serve`.

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, header};
use axum::routing::get;
use legalis_api::compression::{CompressionConfig, ResponseCompressionLayer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const DEADLINE: Duration = Duration::from_secs(10);

fn big_body() -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0u32;
    while out.len() < 20_000 {
        out.extend_from_slice(format!("{{\"id\":{i},\"ok\":true}}\n").as_bytes());
        i += 1;
    }
    out.truncate(20_000);
    out
}

fn router() -> Router {
    Router::new()
        .route(
            "/big",
            get(|| async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ETAG, "\"v1\"")
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from(big_body()))
                    .unwrap_or_default()
            }),
        )
        .route(
            "/small",
            get(|| async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "text/plain")
                    .header(header::ETAG, "\"s1\"")
                    .body(Body::from("ok"))
                    .unwrap_or_default()
            }),
        )
        .route(
            "/png",
            get(|| async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "image/png")
                    .body(Body::from(big_body()))
                    .unwrap_or_default()
            }),
        )
        .route(
            "/not-modified",
            get(|| async {
                Response::builder()
                    .status(StatusCode::NOT_MODIFIED)
                    .header(header::ETAG, "\"v1\"")
                    .body(Body::empty())
                    .unwrap_or_default()
            }),
        )
        .route(
            "/not-modified-small",
            get(|| async {
                Response::builder()
                    .status(StatusCode::NOT_MODIFIED)
                    .header(header::ETAG, "\"s1\"")
                    .header(header::CONTENT_LENGTH, "2")
                    .body(Body::empty())
                    .unwrap_or_default()
            }),
        )
        .layer(ResponseCompressionLayer::new(CompressionConfig::default()))
}

async fn send(method: Method, uri: &str, accept_encoding: Option<&str>) -> (HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(ae) = accept_encoding {
        builder = builder.header(header::ACCEPT_ENCODING, ae);
    }
    let req = builder.body(Body::empty()).unwrap_or_default();
    let res = match tokio::time::timeout(DEADLINE, router().oneshot(req)).await {
        Ok(Ok(res)) => res,
        Ok(Err(never)) => match never {},
        Err(_) => panic!("request to {uri} timed out"),
    };
    let headers = res.headers().clone();
    let body =
        match tokio::time::timeout(DEADLINE, axum::body::to_bytes(res.into_body(), usize::MAX))
            .await
        {
            Ok(Ok(bytes)) => bytes.to_vec(),
            Ok(Err(e)) => panic!("body error: {e}"),
            Err(_) => panic!("body timed out"),
        };
    (headers, body)
}

fn value<'a>(headers: &'a HeaderMap, name: &header::HeaderName) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The headers a HEAD must agree with its GET on.
const REPRESENTATION: [header::HeaderName; 5] = [
    header::CONTENT_ENCODING,
    header::CONTENT_TYPE,
    header::ETAG,
    header::ACCEPT_RANGES,
    header::VARY,
];

#[tokio::test]
async fn head_matches_get_in_process() {
    for (uri, accept) in [
        ("/big", Some("gzip")),
        ("/big", Some("deflate")),
        ("/big", None),
        ("/big", Some("identity")),
        ("/small", Some("gzip")),
        ("/png", Some("gzip")),
    ] {
        let (get_headers, _) = send(Method::GET, uri, accept).await;
        let (head_headers, head_body) = send(Method::HEAD, uri, accept).await;
        assert!(head_body.is_empty(), "{uri} {accept:?}");
        for name in &REPRESENTATION {
            assert_eq!(
                value(&head_headers, name),
                value(&get_headers, name),
                "{uri} {accept:?}: {name}"
            );
        }
        // A Content-Length on HEAD must be what GET sends.
        if let Some(length) = value(&head_headers, &header::CONTENT_LENGTH) {
            assert_eq!(
                Some(length),
                value(&get_headers, &header::CONTENT_LENGTH),
                "{uri} {accept:?}"
            );
        }
    }
    let (head, _) = send(Method::HEAD, "/big", Some("gzip")).await;
    assert_eq!(value(&head, &header::CONTENT_ENCODING), Some("gzip"));
    assert_eq!(value(&head, &header::ETAG), Some("W/\"v1\""));
    assert!(head.get(header::CONTENT_LENGTH).is_none());
    assert!(head.get(header::ACCEPT_RANGES).is_none());
    let (head, _) = send(Method::HEAD, "/small", Some("gzip")).await;
    assert!(head.get(header::CONTENT_ENCODING).is_none());
    assert_eq!(value(&head, &header::CONTENT_LENGTH), Some("2"));
    assert_eq!(value(&head, &header::ETAG), Some("\"s1\""));
}

/// A 304 carries the ETag of the 200 it validates: weak when the 200 would
/// be compressed. It gets no `Content-Encoding`: that is representation
/// metadata a 304 should not generate (RFC 9110 §15.4.5), and a cache that
/// applied it to a stored identity body would mislabel it (RFC 9111 §3.2).
#[tokio::test]
async fn not_modified_carries_the_compressed_etag() {
    let (headers, body) = send(Method::GET, "/not-modified", Some("gzip")).await;
    assert!(body.is_empty());
    assert_eq!(value(&headers, &header::ETAG), Some("W/\"v1\""));
    assert!(headers.get(header::CONTENT_ENCODING).is_none());
    assert!(headers.get(header::CONTENT_LENGTH).is_none());
    assert!(headers.get_all(header::VARY).iter().any(|v| {
        v.to_str()
            .is_ok_and(|v| v.eq_ignore_ascii_case("accept-encoding"))
    }));

    // A 304 announcing a size below `min_size`: the 200 is not compressed,
    // so the strong ETag stays.
    let (headers, _) = send(Method::GET, "/not-modified-small", Some("gzip")).await;
    assert_eq!(value(&headers, &header::ETAG), Some("\"s1\""));
    assert!(headers.get(header::CONTENT_ENCODING).is_none());

    let (headers, _) = send(Method::GET, "/not-modified", None).await;
    assert_eq!(value(&headers, &header::ETAG), Some("\"v1\""));
    assert!(headers.get(header::CONTENT_ENCODING).is_none());
}

/// Raw HTTP/1.1 exchange with a deadline; returns the lower-cased response
/// header lines.
async fn raw_exchange(addr: std::net::SocketAddr, method: &str, path: &str) -> Vec<String> {
    let exchange = async {
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        Ok::<_, std::io::Error>(raw)
    };
    let raw = match tokio::time::timeout(DEADLINE, exchange).await {
        Ok(Ok(raw)) => raw,
        Ok(Err(e)) => panic!("{method} {path}: {e}"),
        Err(_) => panic!("{method} {path} timed out"),
    };
    let text = String::from_utf8_lossy(&raw).into_owned();
    let head = text
        .split("\r\n\r\n")
        .next()
        .unwrap_or_default()
        .to_string();
    head.lines()
        .skip(1)
        .map(|line| line.to_ascii_lowercase())
        .collect()
}

fn header_line<'a>(lines: &'a [String], name: &str) -> Option<&'a str> {
    let prefix = format!("{name}:");
    lines
        .iter()
        .find(|line| line.starts_with(&prefix))
        .map(|line| line[prefix.len()..].trim())
}

#[tokio::test]
async fn head_matches_get_on_the_wire() {
    let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
        Ok(listener) => listener,
        Err(e) => panic!("bind: {e}"),
    };
    let addr = match listener.local_addr() {
        Ok(addr) => addr,
        Err(e) => panic!("local_addr: {e}"),
    };
    let server = tokio::spawn(async move { axum::serve(listener, router()).await });

    let get = raw_exchange(addr, "GET", "/big").await;
    let head = raw_exchange(addr, "HEAD", "/big").await;
    let not_modified = raw_exchange(addr, "GET", "/not-modified").await;
    server.abort();

    // The 304 has the weak ETag, no coding, and no body framing.
    assert_eq!(header_line(&not_modified, "etag"), Some("w/\"v1\""));
    assert_eq!(header_line(&not_modified, "content-encoding"), None);
    assert_eq!(header_line(&not_modified, "content-length"), None);
    assert_eq!(
        header_line(&not_modified, "transfer-encoding"),
        None,
        "{not_modified:?}"
    );

    assert_eq!(
        header_line(&get, "content-encoding"),
        Some("gzip"),
        "{get:?}"
    );
    assert_eq!(
        header_line(&head, "content-encoding"),
        Some("gzip"),
        "{head:?}"
    );
    assert_eq!(header_line(&head, "etag"), header_line(&get, "etag"));
    assert_eq!(header_line(&head, "etag"), Some("w/\"v1\""));
    // GET is chunked; HEAD must not announce the identity length.
    assert_eq!(header_line(&get, "content-length"), None, "{get:?}");
    assert_eq!(header_line(&head, "content-length"), None, "{head:?}");
}
